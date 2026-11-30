//! `AsyncGeneratorFunction`, `%AsyncGeneratorFunction.prototype%` and
//! `%AsyncGeneratorPrototype%` (ECMA-262 27.4 and 27.6), and the request
//! queue of async generator objects (27.6.3).
//!
//! An async generator object is a `Kind::Generator` record whose saved
//! frame is marked `async_gen`; slot 1 holds its request queue (an internal
//! list of `kind, value, promise` triples, oldest first) and slot 2 its
//! `[[AsyncGeneratorState]]` (`AGEN_*`). The body is compiled code:
//! `op::GeneratorStart` with B = 1, `op::Await`, `op::AsyncGenYield`,
//! `op::AsyncGenYieldRaw`, `op::AsyncYieldStar` and `op::AsyncGenReturn`
//! in `vm/interp.rs`, which call back into the functions here.

use super::{define_tag, iter_result};
use crate::heap::shape::ATTR_CONFIGURABLE;
use crate::heap::{
    AGEN_COMPLETED, AGEN_DRAINING, AGEN_EXECUTING, AGEN_NEXT, AGEN_RETURN, AGEN_SUSPENDED_START,
    AGEN_SUSPENDED_YIELD, AGEN_THROW, PropKey, ResumeKind, SuspendKind,
};
use crate::value::{ObjRef, Value};
use crate::vm::native::{Args, NativeSpec};
use crate::vm::{Cx, ErrorKind, Intrinsic, JsResult, Thrown};

static CONSTRUCTOR: NativeSpec = NativeSpec::constructor("AsyncGeneratorFunction", 1, construct);

static PROTOTYPE: &[NativeSpec] = &[
    NativeSpec::function("next", 1, next),
    NativeSpec::function("return", 1, return_),
    NativeSpec::function("throw", 1, throw),
];

static AWAIT_RETURN_FULFILLED: NativeSpec = NativeSpec::function("", 1, await_return_fulfilled);
static AWAIT_RETURN_REJECTED: NativeSpec = NativeSpec::function("", 1, await_return_rejected);

pub(super) fn create(cx: &mut Cx<'_>) {
    let function_ctor = cx.intrinsic(Intrinsic::Function);
    let function_proto = cx.intrinsic(Intrinsic::FunctionPrototype);
    let async_iterator_proto = cx.intrinsic(Intrinsic::AsyncIteratorPrototype);

    // 27.6.1 %AsyncGeneratorPrototype%.
    let gen_proto = cx.new_object_with_proto(Value::object(async_iterator_proto));
    cx.set_intrinsic(Intrinsic::AsyncGeneratorPrototype, gen_proto);

    // 27.4.3 %AsyncGeneratorFunction.prototype%.
    let gen_fn_proto = cx.new_object_with_proto(Value::object(function_proto));
    cx.set_intrinsic(Intrinsic::AsyncGeneratorFunctionPrototype, gen_fn_proto);

    // 27.4.1 %AsyncGeneratorFunction%.
    let gen_fn = cx.native_function(&CONSTRUCTOR);
    let heap = &mut cx.agent.heap;
    let i = heap.idx(gen_fn);
    heap.set_prototype(i, Value::object(function_ctor));
    cx.set_intrinsic(Intrinsic::AsyncGeneratorFunction, gen_fn);

    let proto_key = PropKey::Key(cx.agent.names.prototype);
    let ctor_key = PropKey::Key(cx.agent.names.constructor);
    cx.define_direct(gen_fn, proto_key, Value::object(gen_fn_proto), 0);
    cx.define_direct(
        gen_fn_proto,
        ctor_key,
        Value::object(gen_fn),
        ATTR_CONFIGURABLE,
    );
    cx.define_direct(
        gen_fn_proto,
        proto_key,
        Value::object(gen_proto),
        ATTR_CONFIGURABLE,
    );
    define_tag(cx, gen_fn_proto, "AsyncGeneratorFunction");

    cx.define_direct(
        gen_proto,
        ctor_key,
        Value::object(gen_fn_proto),
        ATTR_CONFIGURABLE,
    );
    cx.define_functions(gen_proto, PROTOTYPE);
    define_tag(cx, gen_proto, "AsyncGenerator");
}

/// 27.4.1.1 AsyncGeneratorFunction ( ...parameterArgs, bodyArg ).
fn construct(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    super::function::create_dynamic_function(
        cx,
        args,
        crate::DynamicFunctionKind::AsyncGenerator,
        Intrinsic::AsyncGeneratorFunctionPrototype,
    )
}

/// 27.6.3.2 AsyncGeneratorValidate: the async generator `this` is.
fn validate(cx: &Cx<'_>, this: Value) -> Option<ObjRef> {
    let object = this.as_object()?;
    let id = cx.agent.heap.generator_id(object)?;
    cx.agent
        .heap
        .generator(id)
        .is_some_and(|g| g.async_gen)
        .then_some(object)
}

/// The three methods of `%AsyncGeneratorPrototype%` (27.6.1.2 to 27.6.1.4).
fn request(cx: &mut Cx<'_>, this: Value, args: Args, kind: i32) -> JsResult<Value> {
    let realm = cx.agent.realm;
    let promise = cx.new_promise_in(realm);
    cx.root(Value::object(promise));
    let value = args.get(cx, 0);
    let Some(generator) = validate(cx, this) else {
        let error = cx.new_error(
            ErrorKind::TypeError,
            "AsyncGenerator method called on an incompatible receiver",
        );
        cx.reject_promise(promise, Value::object(error))?;
        return Ok(Value::object(promise));
    };
    let mut state = cx.agen_state(generator);
    match kind {
        AGEN_NEXT => {
            if state == AGEN_COMPLETED {
                let result = iter_result(cx, Value::UNDEFINED, true);
                cx.resolve_promise(promise, result)?;
                return Ok(Value::object(promise));
            }
            cx.agen_enqueue(generator, kind, value, promise)?;
            if state == AGEN_SUSPENDED_START || state == AGEN_SUSPENDED_YIELD {
                cx.async_gen_resume(generator, ResumeKind::Next, value)?;
            }
        }
        AGEN_RETURN => {
            cx.agen_enqueue(generator, kind, value, promise)?;
            if state == AGEN_SUSPENDED_START || state == AGEN_COMPLETED {
                if state == AGEN_SUSPENDED_START {
                    cx.agent.heap.complete_generator(generator);
                }
                cx.agen_set_state(generator, AGEN_DRAINING);
                if cx.agen_await_return(generator)? {
                    cx.agen_drain(generator)?;
                }
            } else if state == AGEN_SUSPENDED_YIELD {
                cx.async_gen_resume(generator, ResumeKind::Return, value)?;
            }
        }
        _ => {
            if state == AGEN_SUSPENDED_START {
                cx.agent.heap.complete_generator(generator);
                cx.agen_set_state(generator, AGEN_COMPLETED);
                state = AGEN_COMPLETED;
            }
            if state == AGEN_COMPLETED {
                cx.reject_promise(promise, value)?;
                return Ok(Value::object(promise));
            }
            cx.agen_enqueue(generator, kind, value, promise)?;
            if state == AGEN_SUSPENDED_YIELD {
                cx.async_gen_resume(generator, ResumeKind::Throw, value)?;
            }
        }
    }
    Ok(Value::object(promise))
}

fn next(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    request(cx, this, args, AGEN_NEXT)
}

fn return_(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    request(cx, this, args, AGEN_RETURN)
}

fn throw(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    request(cx, this, args, AGEN_THROW)
}

/// The fulfilled closure of 27.6.3.9 AsyncGeneratorAwaitReturn.
fn await_return_fulfilled(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let generator = args.captured(cx, 0);
    let value = args.get(cx, 0);
    if let Some(g) = generator.as_object() {
        cx.agen_complete_step(g, false, value, true)?;
        cx.agen_drain(g)?;
    }
    Ok(Value::UNDEFINED)
}

/// The rejected closure of 27.6.3.9 AsyncGeneratorAwaitReturn.
fn await_return_rejected(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let generator = args.captured(cx, 0);
    let reason = args.get(cx, 0);
    if let Some(g) = generator.as_object() {
        cx.agen_complete_step(g, true, reason, true)?;
        cx.agen_drain(g)?;
    }
    Ok(Value::UNDEFINED)
}

impl Cx<'_> {
    fn agen_state(&self, generator: ObjRef) -> i32 {
        self.agent
            .heap
            .slot(generator, 2)
            .as_int()
            .unwrap_or(AGEN_COMPLETED)
    }

    fn agen_set_state(&mut self, generator: ObjRef, state: i32) {
        self.agent.heap.set_slot(generator, 2, Value::int(state));
    }

    /// 27.6.3.3 AsyncGeneratorEnqueue.
    fn agen_enqueue(
        &mut self,
        generator: ObjRef,
        kind: i32,
        value: Value,
        promise: ObjRef,
    ) -> JsResult<()> {
        let queue = self.agent.heap.slot(generator, 1);
        self.list_push_value(queue, Value::int(kind))?;
        self.list_push_value(queue, value)?;
        self.list_push_value(queue, Value::object(promise))
    }

    /// The oldest request: its kind, value and promise.
    fn agen_peek(&self, generator: ObjRef) -> Option<(i32, Value, Value)> {
        let heap = &self.agent.heap;
        let queue = heap.slot(generator, 1).as_object()?;
        let items = heap.dense(heap.idx(queue));
        match items {
            [kind, value, promise, ..] => Some((kind.as_int().unwrap_or(AGEN_NEXT), *value, *promise)),
            _ => None,
        }
    }

    /// Removes the oldest request.
    fn agen_shift(&mut self, generator: ObjRef) -> Option<(i32, Value, Value)> {
        let first = self.agen_peek(generator)?;
        let heap = &mut self.agent.heap;
        let queue = heap.slot(generator, 1).as_object()?;
        let i = heap.idx(queue);
        let len = heap.dense_len(i);
        heap.dense_mut(i).copy_within(3.., 0);
        heap.dense_set_len(i, len.saturating_sub(3));
        Some(first)
    }

    /// 27.6.3.4 AsyncGeneratorCompleteStep: settles the oldest request
    /// with a throw (`throw`) or the iterator result `{ value, done }`.
    pub(crate) fn agen_complete_step(
        &mut self,
        generator: ObjRef,
        throw: bool,
        value: Value,
        done: bool,
    ) -> JsResult<()> {
        let Some((_, _, promise)) = self.agen_shift(generator) else {
            return Ok(());
        };
        let Some(p) = self.as_promise(promise) else {
            return Ok(());
        };
        let mark = self.roots_mark();
        self.root(promise);
        self.root(value);
        let result = if throw {
            self.reject_promise(p, value)
        } else {
            let result = iter_result(self, value, done);
            self.resolve_promise(p, result)
        };
        self.reset_roots(mark);
        result
    }

    /// 27.6.3.10 AsyncGeneratorDrainQueue.
    pub(crate) fn agen_drain(&mut self, generator: ObjRef) -> JsResult<()> {
        loop {
            let Some((kind, value, _)) = self.agen_peek(generator) else {
                self.agen_set_state(generator, AGEN_COMPLETED);
                return Ok(());
            };
            if kind == AGEN_RETURN {
                if self.agen_await_return(generator)? {
                    continue;
                }
                return Ok(());
            }
            if kind == AGEN_THROW {
                self.agen_complete_step(generator, true, value, true)?;
            } else {
                self.agen_complete_step(generator, false, Value::UNDEFINED, true)?;
            }
        }
    }

    /// 27.6.3.9 AsyncGeneratorAwaitReturn. True: the request was settled
    /// at once (its value could not be made a promise), and the queue
    /// must be drained further.
    fn agen_await_return(&mut self, generator: ObjRef) -> JsResult<bool> {
        let Some((_, value, _)) = self.agen_peek(generator) else {
            return Ok(false);
        };
        let mark = self.roots_mark();
        self.root(Value::object(generator));
        let constructor = Value::object(self.intrinsic(Intrinsic::Promise));
        let result = match self.promise_resolve(constructor, value) {
            Ok(promise) => {
                self.root(promise);
                let g = Value::object(generator);
                let on_fulfilled = self.native_function_with(&AWAIT_RETURN_FULFILLED, "", &[g]);
                self.root(Value::object(on_fulfilled));
                let on_rejected = self.native_function_with(&AWAIT_RETURN_REJECTED, "", &[g]);
                self.root(Value::object(on_rejected));
                match self.as_promise(promise) {
                    Some(p) => self
                        .perform_promise_then(
                            p,
                            Value::object(on_fulfilled),
                            Value::object(on_rejected),
                            None,
                        )
                        .map(|()| false),
                    None => Err(self.internal("PromiseResolve gave no promise")),
                }
            }
            Err(Thrown::Exception) => {
                let error = self.take_exception();
                self.root(error);
                self.agen_complete_step(generator, true, error, true)
                    .map(|()| true)
            }
            Err(Thrown::Terminate) => Err(Thrown::Terminate),
        };
        self.reset_roots(mark);
        result
    }

    /// 27.6.3.6 AsyncGeneratorResume, with the await of a `return` request
    /// at a `yield` (27.6.3.7 AsyncGeneratorUnwrapYieldResumption).
    fn async_gen_resume(
        &mut self,
        generator: ObjRef,
        kind: ResumeKind,
        value: Value,
    ) -> JsResult<()> {
        self.agen_set_state(generator, AGEN_EXECUTING);
        if kind == ResumeKind::Return {
            let Some(id) = self.agent.heap.generator_id(generator) else {
                return Err(self.internal("async generator without a frame"));
            };
            let waiting = match self.agent.heap.generator(id).map(|g| g.suspend) {
                Some(SuspendKind::Yield { dst, return_pc }) => {
                    SuspendKind::AwaitReturn { dst, return_pc }
                }
                Some(SuspendKind::YieldRaw { val_reg, kind_reg }) => {
                    SuspendKind::AwaitReturnRaw { val_reg, kind_reg }
                }
                _ => return Err(self.internal("async generator not at a yield")),
            };
            return match self.await_value(value, Value::object(generator)) {
                Ok(()) => {
                    if let Some(g) = self.agent.heap.generator_mut(id) {
                        g.suspend = waiting;
                    }
                    Ok(())
                }
                Err(Thrown::Exception) => {
                    let error = self.take_exception();
                    self.root(error);
                    self.resume_async_frame(generator, ResumeKind::Throw, error)
                }
                Err(Thrown::Terminate) => Err(Thrown::Terminate),
            };
        }
        self.resume_async_frame(generator, kind, value)
    }

    /// `op::AsyncGenYield`: 27.6.3.8 AsyncGeneratorYield up to the
    /// suspension. Settles the oldest request with `{ value, done: false }`;
    /// returns the request to go on with when another one waits, else
    /// marks the generator suspended at a yield and returns `None`.
    pub(crate) fn async_gen_yield(
        &mut self,
        record: Value,
        value: Value,
    ) -> JsResult<Option<(i32, Value)>> {
        let Some(generator) = record.as_object() else {
            return Err(self.internal("async generator record expected"));
        };
        self.agen_complete_step(generator, false, value, false)?;
        match self.agen_peek(generator) {
            Some((kind, value, _)) => Ok(Some((kind, value))),
            None => {
                self.agen_set_state(generator, AGEN_SUSPENDED_YIELD);
                Ok(None)
            }
        }
    }

    /// `op::AsyncGenReturn`: the body of the async generator `record` has
    /// ended (27.6.3.2 AsyncGeneratorStart step 4): normally with `value`,
    /// or by throwing it.
    pub(crate) fn async_gen_complete(
        &mut self,
        record: Value,
        value: Value,
        throw: bool,
    ) -> JsResult<()> {
        let Some(generator) = record.as_object() else {
            return Err(self.internal("async generator record expected"));
        };
        self.agent.heap.complete_generator(generator);
        self.agen_set_state(generator, AGEN_DRAINING);
        let mark = self.roots_mark();
        self.root(record);
        self.root(value);
        let result = self
            .agen_complete_step(generator, throw, value, true)
            .and_then(|()| self.agen_drain(generator));
        self.reset_roots(mark);
        result
    }
}
