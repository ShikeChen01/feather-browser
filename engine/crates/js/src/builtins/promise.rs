//! `Promise` (ECMA-262 27.2) and the promise abstract operations the rest
//! of the engine uses: `await`, the async functions, the job queue
//! (`vm::jobs`), `Array.fromAsync`.
//!
//! A promise is a `Kind::Promise` record with five internal slots: its
//! state, its result, the list of its pending reactions (freed when it
//! settles), [[PromiseIsHandled]], and the already-resolved flag of the
//! capability the engine makes for itself (below). A reaction is five
//! values in that list: the capability (promise, resolve, reject) and the
//! two handlers. The handler of the reactions `await` registers is the
//! suspended frame of the async function (a `Kind::Generator` record),
//! which the job resumes; no closure is made for it.
//!
//! `NewPromiseCapability(%Promise%)` is not observable, so for the current
//! realm's `%Promise%` the engine makes the promise directly and leaves
//! the resolving functions out: such a [`Capability`] has `resolve` and
//! `reject` undefined, and resolving it uses the promise's own
//! already-resolved flag. When the functions must exist after all (they
//! are handed to script by `race`, `withResolvers`, the combinators), they
//! are made sharing that flag ([`Cx::capability_functions`]).

use super::{define_tag, species_constructor};
use crate::heap::shape::ATTR_DEFAULT;
use crate::heap::{Kind, PropKey, WellKnown};
use crate::value::{ObjRef, Value};
use crate::vm::jobs::JobKind;
use crate::vm::native::{Args, NativeSpec};
use crate::vm::{Cx, ErrorKind, Intrinsic, JsResult, Thrown};

const STATE: usize = 0;
const RESULT: usize = 1;
const REACTIONS: usize = 2;
const HANDLED: usize = 3;
const CAP_RESOLVED: usize = 4;
const PROMISE_SLOTS: usize = 5;

pub(crate) const PENDING: i32 = 0;
pub(crate) const FULFILLED: i32 = 1;
pub(crate) const REJECTED: i32 = 2;

/// Values per reaction in a promise's reaction list.
const REACTION_FIELDS: usize = 5;

/// 27.2.1.1 PromiseCapability Record. `resolve` and `reject` undefined:
/// the engine's own capability of `promise` (see the module comment).
#[derive(Clone, Copy)]
pub(crate) struct Capability {
    pub promise: Value,
    pub resolve: Value,
    pub reject: Value,
}

static CONSTRUCTOR: NativeSpec = NativeSpec::constructor("Promise", 1, construct);

static PROTOTYPE: &[NativeSpec] = &[
    NativeSpec::function("then", 2, then),
    NativeSpec::function("catch", 1, catch),
    NativeSpec::function("finally", 1, finally),
];

static STATICS: &[NativeSpec] = &[
    NativeSpec::function("all", 1, all),
    NativeSpec::function("allSettled", 1, all_settled),
    NativeSpec::function("any", 1, any),
    NativeSpec::function("race", 1, race),
    NativeSpec::function("reject", 1, reject),
    NativeSpec::function("resolve", 1, resolve),
    NativeSpec::function("try", 1, try_),
    NativeSpec::function("withResolvers", 0, with_resolvers),
];

static SPECIES: NativeSpec = NativeSpec::function("[Symbol.species]", 0, species);
static RESOLVE_FUNCTION: NativeSpec = NativeSpec::function("", 1, resolve_function);
static REJECT_FUNCTION: NativeSpec = NativeSpec::function("", 1, reject_function);
static CAPABILITY_EXECUTOR: NativeSpec = NativeSpec::function("", 2, capability_executor);
static ALL_RESOLVE_ELEMENT: NativeSpec = NativeSpec::function("", 1, all_resolve_element);
static ALL_SETTLED_RESOLVE_ELEMENT: NativeSpec =
    NativeSpec::function("", 1, all_settled_resolve_element);
static ALL_SETTLED_REJECT_ELEMENT: NativeSpec =
    NativeSpec::function("", 1, all_settled_reject_element);
static ANY_REJECT_ELEMENT: NativeSpec = NativeSpec::function("", 1, any_reject_element);
static THEN_FINALLY: NativeSpec = NativeSpec::function("", 1, then_finally);
static CATCH_FINALLY: NativeSpec = NativeSpec::function("", 1, catch_finally);
static VALUE_THUNK: NativeSpec = NativeSpec::function("", 0, value_thunk);
static THROWER: NativeSpec = NativeSpec::function("", 0, thrower);

pub(super) fn create(cx: &mut Cx<'_>) {
    let proto = cx.new_object();
    cx.set_intrinsic(Intrinsic::PromisePrototype, proto);
    let constructor = cx.make_constructor(&CONSTRUCTOR, proto);
    cx.set_intrinsic(Intrinsic::Promise, constructor);
    cx.define_functions(constructor, STATICS);
    cx.define_accessor(constructor, WellKnown::Species.key(), Some(&SPECIES), None);
    cx.define_functions(proto, PROTOTYPE);
    define_tag(cx, proto, "Promise");
}

// ----- small helpers -----

/// Appends `values` to an internal list.
fn list_append(cx: &mut Cx<'_>, list: ObjRef, values: &[Value]) {
    let heap = &mut cx.agent.heap;
    let i = heap.idx(list);
    let len = heap.dense_len(i);
    let Some(new_len) = len.checked_add(values.len() as u32) else {
        heap.set_poison("heap limit exceeded");
        return;
    };
    if heap.dense_set_len(i, new_len)
        && let Some(slice) = heap.dense_mut(i).get_mut(len as usize..)
        && slice.len() == values.len()
    {
        slice.copy_from_slice(values);
    }
}

fn list_get(cx: &Cx<'_>, list: Value, index: u32) -> Value {
    match list.as_object() {
        Some(l) => {
            let heap = &cx.agent.heap;
            let v = heap.dense_get(heap.idx(l), index);
            if v.is_hole() { Value::UNDEFINED } else { v }
        }
        None => Value::UNDEFINED,
    }
}

fn list_set(cx: &mut Cx<'_>, list: Value, index: u32, value: Value) {
    if let Some(l) = list.as_object() {
        let heap = &mut cx.agent.heap;
        let i = heap.idx(l);
        if index < heap.dense_len(i) {
            heap.dense_set(i, index, value);
        }
    }
}

/// A counter kept in an internal list of one element; returns the new
/// value after adding `delta`.
fn counter_add(cx: &mut Cx<'_>, counter: Value, delta: i32) -> i64 {
    let current = list_get(cx, counter, 0).as_number().unwrap_or(0.0) as i64;
    let next = current.saturating_add(i64::from(delta));
    list_set(cx, counter, 0, Value::number(next as f64));
    next
}

fn callable_or_undefined(cx: &Cx<'_>, value: Value) -> Value {
    if cx.is_callable(value) {
        value
    } else {
        Value::UNDEFINED
    }
}

impl Cx<'_> {
    // ----- promise records -----

    /// A pending promise with prototype `proto`.
    pub(crate) fn new_promise_object(&mut self, proto: ObjRef) -> ObjRef {
        let promise = self.new_object_of(Kind::Promise, Value::object(proto), PROMISE_SLOTS);
        let heap = &mut self.agent.heap;
        heap.set_slot(promise, STATE, Value::int(PENDING));
        heap.set_slot(promise, HANDLED, Value::FALSE);
        heap.set_slot(promise, CAP_RESOLVED, Value::FALSE);
        promise
    }

    /// A pending promise of the realm `realm` (`%Promise.prototype%`).
    pub(crate) fn new_promise_in(&mut self, realm: u32) -> ObjRef {
        let proto = self.intrinsic_in(realm, Intrinsic::PromisePrototype);
        self.new_promise_object(proto)
    }

    /// The promise `value` is, if it is one (IsPromise).
    pub(crate) fn as_promise(&self, value: Value) -> Option<ObjRef> {
        let object = value.as_object()?;
        (self.agent.heap.kind(object) == Kind::Promise).then_some(object)
    }

    /// The value or reason of a settled promise.
    pub(crate) fn promise_result(&self, promise: ObjRef) -> Value {
        self.agent.heap.slot(promise, RESULT)
    }

    /// Marks a promise as handled (`[[PromiseIsHandled]]`).
    pub(crate) fn mark_promise_handled(&mut self, promise: ObjRef) {
        self.agent.heap.set_slot(promise, HANDLED, Value::TRUE);
    }

    /// State of a promise: [`PENDING`], [`FULFILLED`] or [`REJECTED`].
    pub(crate) fn promise_state(&self, promise: ObjRef) -> i32 {
        self.agent
            .heap
            .slot(promise, STATE)
            .as_int()
            .unwrap_or(PENDING)
    }

    /// The realm a job for `handler` runs in (27.2.2.1 step 4, 27.2.2.2
    /// step 3).
    fn job_realm(&mut self, handler: Value) -> JsResult<u32> {
        if let Some(function) = handler.as_object()
            && self.is_callable(handler)
        {
            return match self.function_realm(function) {
                Ok(realm) => Ok(realm),
                Err(Thrown::Exception) => {
                    self.take_exception();
                    Ok(self.agent.realm)
                }
                Err(Thrown::Terminate) => Err(Thrown::Terminate),
            };
        }
        Ok(self.agent.realm)
    }

    /// 27.2.1.4 FulfillPromise.
    pub(crate) fn fulfill_promise(&mut self, promise: ObjRef, value: Value) -> JsResult<()> {
        self.settle(promise, value, FULFILLED)
    }

    /// 27.2.1.7 RejectPromise.
    pub(crate) fn reject_promise(&mut self, promise: ObjRef, reason: Value) -> JsResult<()> {
        self.settle(promise, reason, REJECTED)
    }

    fn settle(&mut self, promise: ObjRef, value: Value, state: i32) -> JsResult<()> {
        let heap = &mut self.agent.heap;
        if heap.slot(promise, STATE) != Value::int(PENDING) {
            return Ok(());
        }
        let reactions = heap.slot(promise, REACTIONS);
        heap.set_slot(promise, RESULT, value);
        heap.set_slot(promise, REACTIONS, Value::UNDEFINED);
        heap.set_slot(promise, STATE, Value::int(state));
        // 27.2.1.8 TriggerPromiseReactions. Nothing here runs script.
        let kind = if state == FULFILLED {
            JobKind::Fulfill
        } else {
            JobKind::Reject
        };
        let list = self.list_values(reactions);
        for reaction in list.chunks_exact(REACTION_FIELDS) {
            let handler = if state == FULFILLED {
                reaction[3]
            } else {
                reaction[4]
            };
            let realm = self.job_realm(handler)?;
            self.enqueue_job(
                kind,
                [reaction[0], reaction[1], reaction[2], handler, value],
                realm,
            )?;
        }
        Ok(())
    }

    /// Steps 7 to 16 of 27.2.1.3.2 Promise Resolve Functions: resolves
    /// `promise` with `resolution`. Exceptions become rejections; only a
    /// termination is passed on.
    pub(crate) fn resolve_promise(&mut self, promise: ObjRef, resolution: Value) -> JsResult<()> {
        if resolution == Value::object(promise) {
            let error = self.new_error(ErrorKind::TypeError, "Chaining cycle detected for promise");
            return self.reject_promise(promise, Value::object(error));
        }
        let Some(object) = resolution.as_object() else {
            return self.fulfill_promise(promise, resolution);
        };
        let mark = self.roots_mark();
        self.root(Value::object(promise));
        self.root(resolution);
        let then_key = PropKey::Key(self.agent.names.then);
        let result = match self.get(object, then_key, resolution) {
            Ok(then) if self.is_callable(then) => match self.job_realm(then) {
                Ok(realm) => self.enqueue_job(
                    JobKind::Thenable,
                    [
                        Value::object(promise),
                        resolution,
                        then,
                        Value::UNDEFINED,
                        Value::UNDEFINED,
                    ],
                    realm,
                ),
                Err(error) => Err(error),
            },
            Ok(_) => self.fulfill_promise(promise, resolution),
            Err(Thrown::Exception) => {
                let error = self.take_exception();
                self.reject_promise(promise, error)
            }
            Err(Thrown::Terminate) => Err(Thrown::Terminate),
        };
        self.reset_roots(mark);
        result
    }

    /// Test-and-set of an already-resolved record: an internal list of
    /// one element, or a promise (its own capability's flag).
    fn test_and_set_resolved(&mut self, record: Value) -> bool {
        let Some(r) = record.as_object() else {
            return true;
        };
        let heap = &mut self.agent.heap;
        if heap.kind(r) == Kind::Promise {
            if heap.slot(r, CAP_RESOLVED) == Value::TRUE {
                return true;
            }
            heap.set_slot(r, CAP_RESOLVED, Value::TRUE);
            return false;
        }
        let i = heap.idx(r);
        if heap.dense_get(i, 0) == Value::TRUE {
            return true;
        }
        if heap.dense_len(i) > 0 {
            heap.dense_set(i, 0, Value::TRUE);
        }
        false
    }

    /// 27.2.1.3 CreateResolvingFunctions. `record` is the shared
    /// already-resolved record: a fresh one when `None`.
    pub(crate) fn create_resolving_functions(
        &mut self,
        promise: ObjRef,
        record: Option<ObjRef>,
    ) -> (Value, Value) {
        let record = match record {
            Some(r) => Value::object(r),
            None => Value::object(self.new_list(&[Value::FALSE])),
        };
        let p = Value::object(promise);
        let resolve = self.native_function_with(&RESOLVE_FUNCTION, "", &[p, record]);
        let reject = self.native_function_with(&REJECT_FUNCTION, "", &[p, record]);
        (Value::object(resolve), Value::object(reject))
    }

    /// The resolving functions of a capability, made if it is the engine's
    /// own (they share the promise's already-resolved flag).
    pub(crate) fn capability_functions(&mut self, capability: &Capability) -> (Value, Value) {
        if capability.resolve.is_undefined()
            && let Some(p) = self.as_promise(capability.promise)
        {
            return self.create_resolving_functions(p, Some(p));
        }
        (capability.resolve, capability.reject)
    }

    /// Keeps the values of a capability alive until the native function
    /// returns.
    pub(crate) fn root_capability(&mut self, capability: &Capability) {
        self.root(capability.promise);
        self.root(capability.resolve);
        self.root(capability.reject);
    }

    /// `Call(capability.[[Resolve]], undefined, « value »)`.
    pub(crate) fn capability_resolve(
        &mut self,
        capability: &Capability,
        value: Value,
    ) -> JsResult<()> {
        if capability.resolve.is_undefined() {
            let Some(p) = self.as_promise(capability.promise) else {
                return Ok(());
            };
            if self.test_and_set_resolved(Value::object(p)) {
                return Ok(());
            }
            return self.resolve_promise(p, value);
        }
        self.call(capability.resolve, Value::UNDEFINED, &[value])
            .map(|_| ())
    }

    /// `Call(capability.[[Reject]], undefined, « reason »)`.
    pub(crate) fn capability_reject(
        &mut self,
        capability: &Capability,
        reason: Value,
    ) -> JsResult<()> {
        if capability.reject.is_undefined() {
            let Some(p) = self.as_promise(capability.promise) else {
                return Ok(());
            };
            if self.test_and_set_resolved(Value::object(p)) {
                return Ok(());
            }
            return self.reject_promise(p, reason);
        }
        self.call(capability.reject, Value::UNDEFINED, &[reason])
            .map(|_| ())
    }

    /// 27.2.1.5 NewPromiseCapability ( C ).
    pub(crate) fn new_promise_capability(&mut self, c: Value) -> JsResult<Capability> {
        let promise_constructor = self.intrinsic(Intrinsic::Promise);
        if c == Value::object(promise_constructor) {
            let proto = self.intrinsic(Intrinsic::PromisePrototype);
            let promise = self.new_promise_object(proto);
            return Ok(Capability {
                promise: Value::object(promise),
                resolve: Value::UNDEFINED,
                reject: Value::UNDEFINED,
            });
        }
        if !self.is_constructor(c) {
            return Err(self.type_error("Promise capability target is not a constructor"));
        }
        let executor = self.native_function_with(
            &CAPABILITY_EXECUTOR,
            "",
            &[Value::UNDEFINED, Value::UNDEFINED],
        );
        let mark = self.roots_mark();
        self.root(Value::object(executor));
        let promise = self.construct(c, &[Value::object(executor)], c);
        let resolve = self.native_captured(executor, 0);
        let reject = self.native_captured(executor, 1);
        self.reset_roots(mark);
        let promise = promise?;
        if !self.is_callable(resolve) {
            return Err(self.type_error("Promise resolve function is not callable"));
        }
        if !self.is_callable(reject) {
            return Err(self.type_error("Promise reject function is not callable"));
        }
        Ok(Capability {
            promise,
            resolve,
            reject,
        })
    }

    /// 27.2.4.7.1 PromiseResolve ( C, x ). `c` is an object.
    pub(crate) fn promise_resolve(&mut self, c: Value, x: Value) -> JsResult<Value> {
        if let Some(promise) = self.as_promise(x) {
            let key = PropKey::Key(self.agent.names.constructor);
            let constructor = self.get(promise, key, x)?;
            if constructor == c {
                return Ok(x);
            }
        }
        let capability = self.new_promise_capability(c)?;
        let mark = self.roots_mark();
        self.root_capability(&capability);
        let result = self.capability_resolve(&capability, x);
        self.reset_roots(mark);
        result?;
        Ok(capability.promise)
    }

    /// 27.2.5.4.1 PerformPromiseThen. The handlers are callables or
    /// undefined, or the suspended frame of an async function.
    pub(crate) fn perform_promise_then(
        &mut self,
        promise: ObjRef,
        on_fulfilled: Value,
        on_rejected: Value,
        capability: Option<&Capability>,
    ) -> JsResult<()> {
        let (cp, cr, cj) = match capability {
            Some(c) => (c.promise, c.resolve, c.reject),
            None => (Value::UNDEFINED, Value::UNDEFINED, Value::UNDEFINED),
        };
        match self.promise_state(promise) {
            PENDING => {
                let list = match self.agent.heap.slot(promise, REACTIONS).as_object() {
                    Some(list) => list,
                    None => {
                        let list = self.new_list(&[]);
                        self.agent
                            .heap
                            .set_slot(promise, REACTIONS, Value::object(list));
                        list
                    }
                };
                list_append(self, list, &[cp, cr, cj, on_fulfilled, on_rejected]);
            }
            FULFILLED => {
                let value = self.agent.heap.slot(promise, RESULT);
                let realm = self.job_realm(on_fulfilled)?;
                self.enqueue_job(JobKind::Fulfill, [cp, cr, cj, on_fulfilled, value], realm)?;
            }
            _ => {
                let reason = self.agent.heap.slot(promise, RESULT);
                let realm = self.job_realm(on_rejected)?;
                self.enqueue_job(JobKind::Reject, [cp, cr, cj, on_rejected, reason], realm)?;
            }
        }
        self.agent.heap.set_slot(promise, HANDLED, Value::TRUE);
        if let Some(why) = self.agent.heap.poison() {
            return Err(self.poisoned(why));
        }
        Ok(())
    }

    /// Steps 2 and 3 of 27.7.5.3 Await: `PromiseResolve(%Promise%, value)`
    /// and the reactions that resume `frame` (a suspended async frame).
    pub(crate) fn await_value(&mut self, value: Value, frame: Value) -> JsResult<()> {
        let constructor = Value::object(self.intrinsic(Intrinsic::Promise));
        let promise = self.promise_resolve(constructor, value)?;
        let Some(p) = self.as_promise(promise) else {
            return Err(self.internal("await without a promise"));
        };
        self.perform_promise_then(p, frame, frame, None)
    }

    /// `Invoke(promise, "then", args)`.
    fn invoke_then(&mut self, promise: Value, args: &[Value]) -> JsResult<Value> {
        let key = PropKey::Key(self.agent.names.then);
        self.invoke(promise, key, args)
    }
}

// ----- the resolving functions and the capability executor -----

/// 27.2.1.3.2 Promise Resolve Functions.
fn resolve_function(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let promise = args.captured(cx, 0);
    let record = args.captured(cx, 1);
    if cx.test_and_set_resolved(record) {
        return Ok(Value::UNDEFINED);
    }
    if let Some(p) = cx.as_promise(promise) {
        let resolution = args.get(cx, 0);
        cx.resolve_promise(p, resolution)?;
    }
    Ok(Value::UNDEFINED)
}

/// 27.2.1.3.1 Promise Reject Functions.
fn reject_function(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let promise = args.captured(cx, 0);
    let record = args.captured(cx, 1);
    if cx.test_and_set_resolved(record) {
        return Ok(Value::UNDEFINED);
    }
    if let Some(p) = cx.as_promise(promise) {
        let reason = args.get(cx, 0);
        cx.reject_promise(p, reason)?;
    }
    Ok(Value::UNDEFINED)
}

/// 27.2.1.5.1 GetCapabilitiesExecutor Functions.
fn capability_executor(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    if !args.captured(cx, 0).is_undefined() || !args.captured(cx, 1).is_undefined() {
        return Err(
            cx.type_error("Promise executor has already been invoked with non-undefined arguments")
        );
    }
    let resolve = args.get(cx, 0);
    let reject = args.get(cx, 1);
    args.set_captured(cx, 0, resolve);
    args.set_captured(cx, 1, reject);
    Ok(Value::UNDEFINED)
}

// ----- the constructor and the prototype -----

/// 27.2.3.1 Promise ( executor ).
fn construct(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    if !args.is_construct() {
        return Err(cx.type_error("Promise constructor cannot be invoked without 'new'"));
    }
    let executor = args.get(cx, 0);
    if !cx.is_callable(executor) {
        return Err(cx.type_error("Promise resolver is not a function"));
    }
    let proto = cx.prototype_from_constructor(args.new_target, Intrinsic::PromisePrototype)?;
    let promise = cx.new_promise_object(proto);
    let result = Value::object(promise);
    cx.root(result);
    let (resolve, reject) = cx.create_resolving_functions(promise, None);
    cx.root(resolve);
    cx.root(reject);
    match cx.call(executor, Value::UNDEFINED, &[resolve, reject]) {
        Ok(_) => {}
        Err(Thrown::Exception) => {
            let error = cx.take_exception();
            cx.call(reject, Value::UNDEFINED, &[error])?;
        }
        Err(Thrown::Terminate) => return Err(Thrown::Terminate),
    }
    Ok(result)
}

/// 27.2.5.4 Promise.prototype.then ( onFulfilled, onRejected ).
fn then(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let Some(promise) = cx.as_promise(this) else {
        return Err(cx.type_error("Method Promise.prototype.then called on incompatible receiver"));
    };
    let c = species_constructor(cx, promise, Intrinsic::Promise)?;
    let capability = cx.new_promise_capability(c)?;
    cx.root_capability(&capability);
    let on_fulfilled = callable_or_undefined(cx, args.get(cx, 0));
    let on_rejected = callable_or_undefined(cx, args.get(cx, 1));
    cx.perform_promise_then(promise, on_fulfilled, on_rejected, Some(&capability))?;
    Ok(capability.promise)
}

/// 27.2.5.1 Promise.prototype.catch ( onRejected ).
fn catch(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let on_rejected = args.get(cx, 0);
    cx.invoke_then(this, &[Value::UNDEFINED, on_rejected])
}

/// 27.2.5.3 Promise.prototype.finally ( onFinally ).
fn finally(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let Some(promise) = this.as_object() else {
        return Err(cx.type_error("Method Promise.prototype.finally called on a non-object"));
    };
    let c = species_constructor(cx, promise, Intrinsic::Promise)?;
    cx.root(c);
    let on_finally = args.get(cx, 0);
    let (then_finally, catch_finally) = if cx.is_callable(on_finally) {
        let t = cx.native_function_with(&THEN_FINALLY, "", &[on_finally, c]);
        cx.root(Value::object(t));
        let k = cx.native_function_with(&CATCH_FINALLY, "", &[on_finally, c]);
        cx.root(Value::object(k));
        (Value::object(t), Value::object(k))
    } else {
        (on_finally, on_finally)
    };
    cx.invoke_then(this, &[then_finally, catch_finally])
}

/// Then Finally Functions (27.2.5.3 step 6.a).
fn then_finally(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let on_finally = args.captured(cx, 0);
    let c = args.captured(cx, 1);
    let value = args.get(cx, 0);
    let result = cx.call(on_finally, Value::UNDEFINED, &[])?;
    cx.root(result);
    let promise = cx.promise_resolve(c, result)?;
    cx.root(promise);
    let thunk = cx.native_function_with(&VALUE_THUNK, "", &[value]);
    cx.root(Value::object(thunk));
    cx.invoke_then(promise, &[Value::object(thunk)])
}

/// Catch Finally Functions (27.2.5.3 step 6.c).
fn catch_finally(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let on_finally = args.captured(cx, 0);
    let c = args.captured(cx, 1);
    let reason = args.get(cx, 0);
    let result = cx.call(on_finally, Value::UNDEFINED, &[])?;
    cx.root(result);
    let promise = cx.promise_resolve(c, result)?;
    cx.root(promise);
    let thrower = cx.native_function_with(&THROWER, "", &[reason]);
    cx.root(Value::object(thrower));
    cx.invoke_then(promise, &[Value::object(thrower)])
}

fn value_thunk(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    Ok(args.captured(cx, 0))
}

fn thrower(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let reason = args.captured(cx, 0);
    Err(cx.throw(reason))
}

// ----- the static methods -----

/// 27.2.4.8 get Promise [ @@species ].
fn species(_cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    Ok(this)
}

/// 27.2.4.7 Promise.resolve ( x ).
fn resolve(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    if !this.is_object() {
        return Err(cx.type_error("Promise.resolve called on a non-object"));
    }
    let x = args.get(cx, 0);
    cx.promise_resolve(this, x)
}

/// 27.2.4.6 Promise.reject ( r ).
fn reject(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let capability = cx.new_promise_capability(this)?;
    cx.root_capability(&capability);
    let reason = args.get(cx, 0);
    cx.capability_reject(&capability, reason)?;
    Ok(capability.promise)
}

/// 27.2.4.9 Promise.try ( callback, ...args ), as amended in 2026: a
/// promise of `C` that the callback returns is passed through
/// (`PromiseResolve`) instead of being wrapped in a new one.
fn try_(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    if !this.is_object() {
        return Err(cx.type_error("Promise.try called on a non-object"));
    }
    let callback = args.get(cx, 0);
    let rest = args.rest(cx, 1);
    match cx.call(callback, Value::UNDEFINED, &rest) {
        Ok(value) => {
            cx.root(value);
            cx.promise_resolve(this, value)
        }
        Err(Thrown::Exception) => {
            let error = cx.take_exception();
            cx.root(error);
            let capability = cx.new_promise_capability(this)?;
            cx.root_capability(&capability);
            cx.capability_reject(&capability, error)?;
            Ok(capability.promise)
        }
        Err(Thrown::Terminate) => Err(Thrown::Terminate),
    }
}

/// 27.2.4.10 Promise.withResolvers ( ).
fn with_resolvers(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let capability = cx.new_promise_capability(this)?;
    cx.root_capability(&capability);
    let (resolve, reject) = cx.capability_functions(&capability);
    let object = cx.new_object();
    let names = &cx.agent.names;
    let (p, r, j) = (names.promise, names.resolve, names.reject);
    cx.define_direct(object, PropKey::Key(p), capability.promise, ATTR_DEFAULT);
    cx.define_direct(object, PropKey::Key(r), resolve, ATTR_DEFAULT);
    cx.define_direct(object, PropKey::Key(j), reject, ATTR_DEFAULT);
    Ok(Value::object(object))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Combinator {
    All,
    AllSettled,
    Any,
    Race,
}

fn all(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    combinator(cx, this, args, Combinator::All)
}

fn all_settled(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    combinator(cx, this, args, Combinator::AllSettled)
}

fn any(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    combinator(cx, this, args, Combinator::Any)
}

fn race(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    combinator(cx, this, args, Combinator::Race)
}

/// IfAbruptRejectPromise: rejects the capability with the exception in
/// flight and returns its promise.
fn reject_with_pending(cx: &mut Cx<'_>, capability: &Capability, error: Thrown) -> JsResult<Value> {
    if error == Thrown::Terminate {
        return Err(error);
    }
    let reason = cx.take_exception();
    cx.root(reason);
    cx.capability_reject(capability, reason)?;
    Ok(capability.promise)
}

/// 27.2.4.1 `Promise.all`, 27.2.4.2 `allSettled`, 27.2.4.3 `any` and
/// 27.2.4.5 `race`: the steps they share.
fn combinator(cx: &mut Cx<'_>, c: Value, args: Args, which: Combinator) -> JsResult<Value> {
    let capability = cx.new_promise_capability(c)?;
    cx.root_capability(&capability);
    // 27.2.4.1.1 GetPromiseResolve.
    let promise_resolve = match c.as_object() {
        Some(constructor) => {
            let key = PropKey::Key(cx.agent.names.resolve);
            match cx.get(constructor, key, c) {
                Ok(f) if cx.is_callable(f) => f,
                Ok(_) => {
                    let error = cx.type_error("Promise resolve is not a function");
                    return reject_with_pending(cx, &capability, error);
                }
                Err(error) => return reject_with_pending(cx, &capability, error),
            }
        }
        None => return Err(cx.type_error("Promise combinator called on a non-object")),
    };
    cx.root(promise_resolve);
    let iterable = args.get(cx, 0);
    let record = match cx.get_iterator(iterable) {
        Ok(record) => record,
        Err(error) => return reject_with_pending(cx, &capability, error),
    };
    cx.root(record);
    let result = perform(cx, which, record, c, &capability, promise_resolve);
    match result {
        Ok(value) => Ok(value),
        Err(Thrown::Exception) => {
            let error = cx.take_exception();
            cx.root(error);
            let done = record
                .as_object()
                .is_some_and(|r| cx.agent.heap.slot(r, 2) == Value::TRUE);
            if !done {
                cx.iterator_close(record, true)?;
            }
            cx.capability_reject(&capability, error)?;
            Ok(capability.promise)
        }
        Err(Thrown::Terminate) => Err(Thrown::Terminate),
    }
}

/// The captured values of the element functions of `all`, `allSettled`
/// and `any`.
const EL_CALLED: usize = 0;
const EL_INDEX: usize = 1;
const EL_VALUES: usize = 2;
const EL_PROMISE: usize = 3;
const EL_RESOLVE: usize = 4;
const EL_REJECT: usize = 5;
const EL_REMAINING: usize = 6;

fn perform(
    cx: &mut Cx<'_>,
    which: Combinator,
    record: Value,
    c: Value,
    capability: &Capability,
    promise_resolve: Value,
) -> JsResult<Value> {
    let values = Value::object(cx.new_list(&[]));
    cx.root(values);
    let remaining = Value::object(cx.new_list(&[Value::int(1)]));
    cx.root(remaining);
    let (resolve, reject) = cx.capability_functions(capability);
    cx.root(resolve);
    cx.root(reject);
    let mut index: u32 = 0;
    loop {
        let mark = cx.roots_mark();
        let Some(next) = cx.iterator_step(record)? else {
            cx.reset_roots(mark);
            if which == Combinator::Race {
                return Ok(capability.promise);
            }
            if counter_add(cx, remaining, -1) == 0 {
                finish_combinator(cx, which, values, capability)?;
            }
            return Ok(capability.promise);
        };
        cx.root(next);
        let next_promise = cx.call(promise_resolve, c, &[next])?;
        cx.root(next_promise);
        if which == Combinator::Race {
            cx.invoke_then(next_promise, &[resolve, reject])?;
            cx.reset_roots(mark);
            continue;
        }
        if let Some(list) = values.as_object() {
            list_append(cx, list, &[Value::UNDEFINED]);
        }
        let called = Value::object(cx.new_list(&[Value::FALSE]));
        cx.root(called);
        let captured = [
            called,
            Value::from_u32(index),
            values,
            capability.promise,
            capability.resolve,
            capability.reject,
            remaining,
        ];
        let (on_fulfilled, on_rejected) = match which {
            Combinator::All => {
                let f = cx.native_function_with(&ALL_RESOLVE_ELEMENT, "", &captured);
                (Value::object(f), reject)
            }
            Combinator::AllSettled => {
                let f = cx.native_function_with(&ALL_SETTLED_RESOLVE_ELEMENT, "", &captured);
                cx.root(Value::object(f));
                let r = cx.native_function_with(&ALL_SETTLED_REJECT_ELEMENT, "", &captured);
                (Value::object(f), Value::object(r))
            }
            _ => {
                let r = cx.native_function_with(&ANY_REJECT_ELEMENT, "", &captured);
                (resolve, Value::object(r))
            }
        };
        cx.root(on_fulfilled);
        cx.root(on_rejected);
        counter_add(cx, remaining, 1);
        cx.invoke_then(next_promise, &[on_fulfilled, on_rejected])?;
        cx.reset_roots(mark);
        index = index.saturating_add(1);
        if index == u32::MAX {
            return Err(cx.range_error("Too many elements"));
        }
    }
}

/// The end of `all`, `allSettled` and `any`, once every element has
/// settled.
fn finish_combinator(
    cx: &mut Cx<'_>,
    which: Combinator,
    values: Value,
    capability: &Capability,
) -> JsResult<()> {
    let list = cx.list_values(values);
    let array = Value::object(cx.array_from(&list));
    cx.root(array);
    if which == Combinator::Any {
        let error = super::error::new_aggregate_error(cx, array);
        cx.root(Value::object(error));
        cx.capability_reject(capability, Value::object(error))
    } else {
        cx.capability_resolve(capability, array)
    }
}

/// The capability an element function captured.
fn captured_capability(cx: &Cx<'_>, args: &Args) -> Capability {
    Capability {
        promise: args.captured(cx, EL_PROMISE),
        resolve: args.captured(cx, EL_RESOLVE),
        reject: args.captured(cx, EL_REJECT),
    }
}

/// The common part of the element functions: false if this element (or
/// its twin, for `allSettled`) has been called already.
fn element_first_call(cx: &mut Cx<'_>, args: &Args) -> bool {
    let called = args.captured(cx, EL_CALLED);
    if list_get(cx, called, 0) == Value::TRUE {
        return false;
    }
    list_set(cx, called, 0, Value::TRUE);
    true
}

fn element_store(cx: &mut Cx<'_>, args: &Args, which: Combinator, value: Value) -> JsResult<Value> {
    let index = args.captured(cx, EL_INDEX).as_number().unwrap_or(0.0) as u32;
    let values = args.captured(cx, EL_VALUES);
    list_set(cx, values, index, value);
    let remaining = args.captured(cx, EL_REMAINING);
    if counter_add(cx, remaining, -1) == 0 {
        let capability = captured_capability(cx, args);
        finish_combinator(cx, which, values, &capability)?;
    }
    Ok(Value::UNDEFINED)
}

/// 27.2.4.1.3 Promise.all Resolve Element Functions.
fn all_resolve_element(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    if !element_first_call(cx, &args) {
        return Ok(Value::UNDEFINED);
    }
    let x = args.get(cx, 0);
    element_store(cx, &args, Combinator::All, x)
}

fn settled_record(cx: &mut Cx<'_>, fulfilled: bool, x: Value) -> Value {
    let object = cx.new_object();
    let names = &cx.agent.names;
    let (status, value_key, reason, word) = (
        names.status,
        names.value,
        names.reason,
        if fulfilled {
            names.fulfilled
        } else {
            names.rejected
        },
    );
    let word = cx.agent.heap.key_value(word);
    cx.define_direct(object, PropKey::Key(status), word, ATTR_DEFAULT);
    let key = if fulfilled { value_key } else { reason };
    cx.define_direct(object, PropKey::Key(key), x, ATTR_DEFAULT);
    Value::object(object)
}

/// 27.2.4.2.2 Promise.allSettled Resolve Element Functions.
fn all_settled_resolve_element(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    if !element_first_call(cx, &args) {
        return Ok(Value::UNDEFINED);
    }
    let x = args.get(cx, 0);
    let object = settled_record(cx, true, x);
    element_store(cx, &args, Combinator::AllSettled, object)
}

/// 27.2.4.2.3 Promise.allSettled Reject Element Functions.
fn all_settled_reject_element(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    if !element_first_call(cx, &args) {
        return Ok(Value::UNDEFINED);
    }
    let x = args.get(cx, 0);
    let object = settled_record(cx, false, x);
    element_store(cx, &args, Combinator::AllSettled, object)
}

/// 27.2.4.3.2 Promise.any Reject Element Functions.
fn any_reject_element(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    if !element_first_call(cx, &args) {
        return Ok(Value::UNDEFINED);
    }
    let x = args.get(cx, 0);
    element_store(cx, &args, Combinator::Any, x)
}

// ----- %AsyncFromSyncIteratorPrototype% (27.1.6) -----

static ASYNC_FROM_SYNC: &[NativeSpec] = &[
    NativeSpec::function("next", 1, async_from_sync_next),
    NativeSpec::function("return", 1, async_from_sync_return),
    NativeSpec::function("throw", 1, async_from_sync_throw),
];
static UNWRAP: NativeSpec = NativeSpec::function("", 1, unwrap);
static CLOSE_ITERATOR: NativeSpec = NativeSpec::function("", 1, close_iterator);

pub(super) fn create_async_from_sync_iterator(cx: &mut Cx<'_>) {
    let parent = cx.intrinsic(Intrinsic::AsyncIteratorPrototype);
    let proto = cx.new_object_with_proto(Value::object(parent));
    cx.define_functions(proto, ASYNC_FROM_SYNC);
    cx.set_intrinsic(Intrinsic::AsyncFromSyncIteratorPrototype, proto);
}

impl Cx<'_> {
    /// 27.1.6.1 CreateAsyncFromSyncIterator: the iterator record of an
    /// async iterator over the sync iterator record `sync_record`.
    pub(crate) fn create_async_from_sync_iterator(
        &mut self,
        sync_record: Value,
    ) -> JsResult<Value> {
        let proto = self.intrinsic(Intrinsic::AsyncFromSyncIteratorPrototype);
        let iterator = self.new_object_of(Kind::AsyncFromSyncIterator, Value::object(proto), 1);
        self.agent.heap.set_slot(iterator, 0, sync_record);
        let value = Value::object(iterator);
        self.root(value);
        let next_key = PropKey::Key(self.agent.names.next);
        let next = self.get(iterator, next_key, value)?;
        let record = self.new_object_of(Kind::IteratorRecord, Value::NULL, 3);
        let heap = &mut self.agent.heap;
        heap.set_slot(record, 0, value);
        heap.set_slot(record, 1, next);
        heap.set_slot(record, 2, Value::FALSE);
        Ok(Value::object(record))
    }
}

/// The sync iterator record of an async-from-sync iterator, and a fresh
/// capability of `%Promise%`.
fn async_from_sync_this(cx: &mut Cx<'_>, this: Value) -> JsResult<(Value, Capability)> {
    let record = match this.as_object() {
        Some(o) if cx.agent.heap.kind(o) == Kind::AsyncFromSyncIterator => cx.agent.heap.slot(o, 0),
        _ => return Err(cx.type_error("not an async-from-sync iterator")),
    };
    let constructor = Value::object(cx.intrinsic(Intrinsic::Promise));
    let capability = cx.new_promise_capability(constructor)?;
    cx.root_capability(&capability);
    Ok((record, capability))
}

fn record_iterator(cx: &Cx<'_>, record: Value) -> Value {
    match record.as_object() {
        Some(r) => cx.agent.heap.slot(r, 0),
        None => Value::UNDEFINED,
    }
}

/// Calls `method` of `iterator` with the argument if one was given.
fn call_maybe_with(
    cx: &mut Cx<'_>,
    method: Value,
    iterator: Value,
    args: &Args,
) -> JsResult<Value> {
    if !args.is_empty() {
        let value = args.get(cx, 0);
        cx.call(method, iterator, &[value])
    } else {
        cx.call(method, iterator, &[])
    }
}

/// 27.1.6.2.1 %AsyncFromSyncIteratorPrototype%.next ( [ value ] ).
fn async_from_sync_next(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let (record, capability) = async_from_sync_this(cx, this)?;
    let Some(r) = record.as_object() else {
        return Err(cx.internal("async-from-sync iterator without a record"));
    };
    let (iterator, next) = (cx.agent.heap.slot(r, 0), cx.agent.heap.slot(r, 1));
    let result = match call_maybe_with(cx, next, iterator, &args) {
        Ok(result) if result.is_object() => result,
        Ok(_) => {
            cx.agent.heap.set_slot(r, 2, Value::TRUE);
            let error = cx.type_error("Iterator result is not an object");
            return reject_with_pending(cx, &capability, error);
        }
        Err(error) => {
            cx.agent.heap.set_slot(r, 2, Value::TRUE);
            return reject_with_pending(cx, &capability, error);
        }
    };
    cx.root(result);
    continuation(cx, result, &capability, record, true)
}

/// 27.1.6.2.2 %AsyncFromSyncIteratorPrototype%.return ( [ value ] ).
fn async_from_sync_return(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let (record, capability) = async_from_sync_this(cx, this)?;
    let iterator = record_iterator(cx, record);
    let key = PropKey::Key(cx.agent.names.return_);
    let method = match cx.get_method(iterator, key) {
        Ok(method) => method,
        Err(error) => return reject_with_pending(cx, &capability, error),
    };
    cx.root(method);
    if method.is_undefined() {
        let value = args.get(cx, 0);
        let result = super::iter_result(cx, value, true);
        cx.root(result);
        cx.capability_resolve(&capability, result)?;
        return Ok(capability.promise);
    }
    let result = match call_maybe_with(cx, method, iterator, &args) {
        Ok(result) => result,
        Err(error) => return reject_with_pending(cx, &capability, error),
    };
    if !result.is_object() {
        let error = cx.type_error("Iterator result is not an object");
        return reject_with_pending(cx, &capability, error);
    }
    cx.root(result);
    continuation(cx, result, &capability, record, false)
}

/// 27.1.6.2.3 %AsyncFromSyncIteratorPrototype%.throw ( [ value ] ).
fn async_from_sync_throw(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let (record, capability) = async_from_sync_this(cx, this)?;
    let iterator = record_iterator(cx, record);
    let key = PropKey::Key(cx.agent.names.throw_);
    let method = match cx.get_method(iterator, key) {
        Ok(method) => method,
        Err(error) => return reject_with_pending(cx, &capability, error),
    };
    cx.root(method);
    if method.is_undefined() {
        // Close the iterator so that it can clean up, then reject.
        if let Err(error) = cx.iterator_close(record, false) {
            return reject_with_pending(cx, &capability, error);
        }
        let error = cx.type_error("The iterator does not provide a 'throw' method");
        return reject_with_pending(cx, &capability, error);
    }
    let result = match call_maybe_with(cx, method, iterator, &args) {
        Ok(result) => result,
        Err(error) => return reject_with_pending(cx, &capability, error),
    };
    if !result.is_object() {
        let error = cx.type_error("Iterator result is not an object");
        return reject_with_pending(cx, &capability, error);
    }
    cx.root(result);
    continuation(cx, result, &capability, record, true)
}

/// 27.1.6.4 AsyncFromSyncIteratorContinuation.
fn continuation(
    cx: &mut Cx<'_>,
    result: Value,
    capability: &Capability,
    record: Value,
    close_on_rejection: bool,
) -> JsResult<Value> {
    let Some(object) = result.as_object() else {
        return Err(cx.internal("iterator result is not an object"));
    };
    let done_key = PropKey::Key(cx.agent.names.done);
    let done = match cx.get(object, done_key, result) {
        Ok(done) => cx.to_boolean(done),
        Err(error) => return reject_with_pending(cx, capability, error),
    };
    let value_key = PropKey::Key(cx.agent.names.value);
    let value = match cx.get(object, value_key, result) {
        Ok(value) => value,
        Err(error) => return reject_with_pending(cx, capability, error),
    };
    cx.root(value);
    let constructor = Value::object(cx.intrinsic(Intrinsic::Promise));
    let wrapper = match cx.promise_resolve(constructor, value) {
        Ok(wrapper) => wrapper,
        Err(Thrown::Exception) if !done && close_on_rejection => {
            let error = cx.take_exception();
            cx.root(error);
            cx.iterator_close(record, true)?;
            let thrown = cx.throw(error);
            return reject_with_pending(cx, capability, thrown);
        }
        Err(error) => return reject_with_pending(cx, capability, error),
    };
    cx.root(wrapper);
    let on_fulfilled = cx.native_function_with(&UNWRAP, "", &[Value::boolean(done)]);
    cx.root(Value::object(on_fulfilled));
    let on_rejected = if done || !close_on_rejection {
        Value::UNDEFINED
    } else {
        Value::object(cx.native_function_with(&CLOSE_ITERATOR, "", &[record]))
    };
    cx.root(on_rejected);
    let Some(w) = cx.as_promise(wrapper) else {
        return Err(cx.internal("PromiseResolve did not make a promise"));
    };
    cx.perform_promise_then(
        w,
        Value::object(on_fulfilled),
        on_rejected,
        Some(capability),
    )?;
    Ok(capability.promise)
}

/// The unwrap closure of 27.1.6.4 step 8.
fn unwrap(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let done = args.captured(cx, 0) == Value::TRUE;
    let value = args.get(cx, 0);
    Ok(super::iter_result(cx, value, done))
}

/// The closeIterator closure of 27.1.6.4 step 12.
fn close_iterator(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let record = args.captured(cx, 0);
    let error = args.get(cx, 0);
    cx.root(error);
    cx.iterator_close(record, true)?;
    Err(cx.throw(error))
}
