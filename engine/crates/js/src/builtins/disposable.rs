//! Explicit resource management (ECMA-262 2026, the `using` proposal):
//! the dispose capabilities that `using` and `await using` blocks and the
//! disposable stacks keep, `DisposeResources`, `SuppressedError`,
//! `DisposableStack`, `AsyncDisposableStack`, `%Iterator.prototype%[@@dispose]`
//! and `%AsyncIteratorPrototype%[@@asyncDispose]`.
//!
//! A dispose capability is an internal list: a flags word (needs-await,
//! has-awaited of DisposeResources), then one `value, hint, method` triple
//! per resource, oldest first. The bytecode of a block with `using`
//! declarations keeps one in a register (`op::NewDisposeStack`,
//! `op::AddDisposable`) and disposes it on the way out
//! (`op::DisposeSync`, or `op::DisposeStep` with awaits in between); a
//! disposable stack keeps one in slot 0. `AsyncDisposableStack.prototype.
//! disposeAsync` awaits, so its steps are a small self-hosted async
//! function, compiled once per realm (as `Array.fromAsync`'s are).

use super::define_tag;
use crate::heap::shape::ATTR_HIDDEN;
use crate::heap::{Kind, PropKey, WellKnown};
use crate::value::{ObjRef, Value};
use crate::vm::native::{Args, NativeSpec};
use crate::vm::{Cx, ErrorKind, Intrinsic, JsResult, Thrown};

/// The hint of a resource: bit 0 async-dispose; bit 1 the method is a
/// callback of `adopt`, called as `method(value)`.
pub(crate) const HINT_SYNC: i32 = 0;
pub(crate) const HINT_ASYNC: i32 = 1;
const HINT_ADOPT: i32 = 2;

const NEEDS_AWAIT: i32 = 1;
const HAS_AWAITED: i32 = 2;

/// What one step of DisposeResources leaves to do.
pub(crate) enum DisposeStep {
    /// Every resource has been disposed.
    Done,
    /// Await this value, then take the next step (a rejection is merged
    /// into the completion with [`Cx::dispose_merge`]).
    Await(Value),
}

static SUPPRESSED_ERROR: NativeSpec =
    NativeSpec::constructor("SuppressedError", 3, construct_suppressed_error);
static DISPOSABLE_STACK: NativeSpec =
    NativeSpec::constructor("DisposableStack", 0, construct_disposable_stack);
static ASYNC_DISPOSABLE_STACK: NativeSpec =
    NativeSpec::constructor("AsyncDisposableStack", 0, construct_async_disposable_stack);
static DISPOSABLE_STACK_PROTOTYPE: &[NativeSpec] = &[
    NativeSpec::function("adopt", 2, ds_adopt),
    NativeSpec::function("defer", 1, ds_defer),
    NativeSpec::function("dispose", 0, ds_dispose),
    NativeSpec::function("move", 0, ds_move),
    NativeSpec::function("use", 1, ds_use),
];
static ASYNC_DISPOSABLE_STACK_PROTOTYPE: &[NativeSpec] = &[
    NativeSpec::function("adopt", 2, ads_adopt),
    NativeSpec::function("defer", 1, ads_defer),
    NativeSpec::function("disposeAsync", 0, ads_dispose_async),
    NativeSpec::function("move", 0, ads_move),
    NativeSpec::function("use", 1, ads_use),
];
static DS_DISPOSED: NativeSpec = NativeSpec::function("disposed", 0, ds_disposed);
static ADS_DISPOSED: NativeSpec = NativeSpec::function("disposed", 0, ads_disposed);
static ASYNC_FROM_SYNC_DISPOSE: NativeSpec = NativeSpec::function("", 0, async_from_sync_dispose);
pub(super) static ITERATOR_DISPOSE: NativeSpec =
    NativeSpec::function("[Symbol.dispose]", 0, iterator_dispose);
pub(super) static ASYNC_ITERATOR_DISPOSE: NativeSpec =
    NativeSpec::function("[Symbol.asyncDispose]", 0, async_iterator_dispose);
static RETURN_UNDEFINED: NativeSpec = NativeSpec::function("", 1, return_undefined);
static HELPER: NativeSpec = NativeSpec::function("", 3, helper);

/// The steps of `disposeAsync` after its checks: DisposeResources of the
/// capability `stack` with its awaits. `H` is [`helper`].
const DISPOSE_ASYNC_SOURCE: &str = r#"(function (H) {
  'use strict';
  return async function (stack) {
    var c = H(0);
    for (;;) {
      var r = H(1, stack, c);
      if (r === stack) break;
      try { await r; } catch (e) { H(2, c, e); }
    }
    H(3, c);
  };
})"#;

/// 27.? `SuppressedError` and `%SuppressedError.prototype%`.
pub(super) fn create_suppressed_error(cx: &mut Cx<'_>) {
    let error = cx.intrinsic(Intrinsic::Error);
    let error_proto = cx.intrinsic(Intrinsic::ErrorPrototype);
    let proto = cx.new_object_with_proto(Value::object(error_proto));
    let constructor = cx.native_function(&SUPPRESSED_ERROR);
    let heap = &mut cx.agent.heap;
    let i = heap.idx(constructor);
    heap.set_prototype(i, Value::object(error));
    cx.define_value(constructor, "prototype", Value::object(proto), 0);
    cx.define_value(proto, "constructor", Value::object(constructor), ATTR_HIDDEN);
    let name = cx.string("SuppressedError");
    cx.define_value(proto, "name", name, ATTR_HIDDEN);
    let empty = cx.string("");
    cx.define_value(proto, "message", empty, ATTR_HIDDEN);
    cx.set_intrinsic(Intrinsic::SuppressedError, constructor);
    cx.set_intrinsic(Intrinsic::SuppressedErrorPrototype, proto);
}

fn create_stack(cx: &mut Cx<'_>, is_async: bool) {
    let object_proto = cx.intrinsic(Intrinsic::ObjectPrototype);
    let proto = cx.new_object_with_proto(Value::object(object_proto));
    let (spec, methods, getter, tag, dispose_name, dispose_key) = if is_async {
        (
            &ASYNC_DISPOSABLE_STACK,
            ASYNC_DISPOSABLE_STACK_PROTOTYPE,
            &ADS_DISPOSED,
            "AsyncDisposableStack",
            "disposeAsync",
            WellKnown::AsyncDispose.key(),
        )
    } else {
        (
            &DISPOSABLE_STACK,
            DISPOSABLE_STACK_PROTOTYPE,
            &DS_DISPOSED,
            "DisposableStack",
            "dispose",
            WellKnown::Dispose.key(),
        )
    };
    let constructor = cx.native_function(spec);
    cx.define_value(constructor, "prototype", Value::object(proto), 0);
    cx.define_value(proto, "constructor", Value::object(constructor), ATTR_HIDDEN);
    cx.define_functions(proto, methods);
    let disposed = cx.key("disposed");
    cx.define_accessor(proto, disposed, Some(getter), None);
    // `@@dispose` is the same function object as `dispose`.
    let dispose_prop = cx.key(dispose_name);
    let dispose = match cx.get_own_property_ordinary(proto, dispose_prop) {
        Some(crate::vm::object::Prop::Data { value, .. }) => value,
        _ => Value::UNDEFINED,
    };
    cx.define_direct(proto, dispose_key, dispose, ATTR_HIDDEN);
    define_tag(cx, proto, tag);
    if is_async {
        cx.set_intrinsic(Intrinsic::AsyncDisposableStack, constructor);
        cx.set_intrinsic(Intrinsic::AsyncDisposableStackPrototype, proto);
    } else {
        cx.set_intrinsic(Intrinsic::DisposableStack, constructor);
        cx.set_intrinsic(Intrinsic::DisposableStackPrototype, proto);
    }
}

pub(super) fn create_disposable_stack(cx: &mut Cx<'_>) {
    create_stack(cx, false);
}

pub(super) fn create_async_disposable_stack(cx: &mut Cx<'_>) {
    create_stack(cx, true);
}

/// SuppressedError ( error, suppressed, message ).
fn construct_suppressed_error(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let new_target = if args.is_construct() {
        args.new_target
    } else {
        Value::object(args.callee)
    };
    let proto = cx.prototype_from_constructor(new_target, Intrinsic::SuppressedErrorPrototype)?;
    let error = cx.new_object_of(Kind::Error, Value::object(proto), 0);
    let result = Value::object(error);
    cx.root(result);
    let message = args.get(cx, 2);
    if !message.is_undefined() {
        let text = Value::string(cx.to_string(message)?);
        let key = PropKey::Key(cx.agent.names.message);
        cx.define_direct(error, key, text, ATTR_HIDDEN);
    }
    let (inner, suppressed) = (args.get(cx, 0), args.get(cx, 1));
    let error_key = cx.key("error");
    cx.define_direct(error, error_key, inner, ATTR_HIDDEN);
    let suppressed_key = cx.key("suppressed");
    cx.define_direct(error, suppressed_key, suppressed, ATTR_HIDDEN);
    Ok(result)
}

impl Cx<'_> {
    /// NewDisposeCapability: an empty capability.
    pub(crate) fn new_dispose_capability(&mut self) -> Value {
        Value::object(self.new_list(&[Value::int(0)]))
    }

    fn push_resource(&mut self, cap: Value, value: Value, hint: i32, method: Value) -> JsResult<()> {
        self.list_push_value(cap, value)?;
        self.list_push_value(cap, Value::int(hint))?;
        self.list_push_value(cap, method)
    }

    /// AddDisposableResource ( disposeCapability, V, hint ) for a value
    /// of a `using` declaration or of `use`.
    pub(crate) fn add_disposable_resource(
        &mut self,
        cap: Value,
        value: Value,
        hint: i32,
    ) -> JsResult<()> {
        if value.is_nullish() {
            if hint & HINT_ASYNC == 0 {
                return Ok(());
            }
            // Recorded so that the disposal still awaits once.
            return self.push_resource(cap, Value::UNDEFINED, hint, Value::UNDEFINED);
        }
        if !value.is_object() {
            return Err(self.type_error("The value of a using declaration is not an object"));
        }
        let method = self.get_dispose_method(value, hint)?;
        if method.is_undefined() {
            let what = if hint & HINT_ASYNC != 0 {
                "Symbol.asyncDispose"
            } else {
                "Symbol.dispose"
            };
            return Err(self.type_error(&format!("The resource has no [{what}] method")));
        }
        self.root(method);
        self.push_resource(cap, value, hint, method)
    }

    /// GetDisposeMethod ( V, hint ).
    fn get_dispose_method(&mut self, value: Value, hint: i32) -> JsResult<Value> {
        if hint & HINT_ASYNC != 0 {
            let method = self.get_method(value, WellKnown::AsyncDispose.key())?;
            if !method.is_undefined() {
                return Ok(method);
            }
            let method = self.get_method(value, WellKnown::Dispose.key())?;
            if method.is_undefined() {
                return Ok(method);
            }
            let wrapper = self.native_function_with(&ASYNC_FROM_SYNC_DISPOSE, "", &[method]);
            return Ok(Value::object(wrapper));
        }
        self.get_method(value, WellKnown::Dispose.key())
    }

    /// One step of DisposeResources ( disposeCapability, completion ):
    /// disposes resources, newest first, until one must be awaited or
    /// none is left. `kind` and `value` are the completion in the form
    /// `finally` blocks keep it (kind 1 is a throw of `value`); errors of
    /// the dispose methods are merged into it.
    pub(crate) fn dispose_step(
        &mut self,
        cap: Value,
        kind: &mut i32,
        value: &mut Value,
    ) -> JsResult<DisposeStep> {
        let Some(list) = cap.as_object() else {
            return Ok(DisposeStep::Done);
        };
        self.root(cap);
        self.root(*value);
        loop {
            let heap = &mut self.agent.heap;
            let i = heap.idx(list);
            let len = heap.dense_len(i);
            let flags = heap.dense_get(i, 0).as_int().unwrap_or(0);
            let must_await = flags & NEEDS_AWAIT != 0 && flags & HAS_AWAITED == 0;
            if len < 4 {
                if must_await {
                    heap.dense_set(i, 0, Value::int(flags & !NEEDS_AWAIT));
                    return Ok(DisposeStep::Await(Value::UNDEFINED));
                }
                return Ok(DisposeStep::Done);
            }
            let resource = heap.dense_get(i, len - 3);
            let hint = heap.dense_get(i, len - 2).as_int().unwrap_or(0);
            let method = heap.dense_get(i, len - 1);
            if hint & HINT_ASYNC == 0 && must_await {
                heap.dense_set(i, 0, Value::int(flags & !NEEDS_AWAIT));
                return Ok(DisposeStep::Await(Value::UNDEFINED));
            }
            heap.dense_set_len(i, len - 3);
            if method.is_undefined() {
                heap.dense_set(i, 0, Value::int(flags | NEEDS_AWAIT));
                continue;
            }
            self.root(resource);
            self.root(method);
            let result = if hint & HINT_ADOPT != 0 {
                self.call(method, Value::UNDEFINED, &[resource])
            } else {
                self.call(method, resource, &[])
            };
            match result {
                Ok(awaited) if hint & HINT_ASYNC != 0 => {
                    let heap = &mut self.agent.heap;
                    let i = heap.idx(list);
                    let flags = heap.dense_get(i, 0).as_int().unwrap_or(0);
                    heap.dense_set(i, 0, Value::int(flags | HAS_AWAITED));
                    return Ok(DisposeStep::Await(awaited));
                }
                Ok(_) => {}
                Err(Thrown::Exception) => {
                    let error = self.take_exception();
                    self.dispose_merge(kind, value, error);
                }
                Err(Thrown::Terminate) => return Err(Thrown::Terminate),
            }
            self.tick()?;
        }
    }

    /// DisposeResources step 3.e.iii: an error of a dispose method (or of
    /// its await) becomes the completion, suppressing an earlier throw.
    pub(crate) fn dispose_merge(&mut self, kind: &mut i32, value: &mut Value, error: Value) {
        if *kind == 1 {
            self.root(error);
            let proto = self.intrinsic(Intrinsic::SuppressedErrorPrototype);
            let wrapper = self.new_object_of(Kind::Error, Value::object(proto), 0);
            let error_key = self.key("error");
            self.define_direct(wrapper, error_key, error, ATTR_HIDDEN);
            let suppressed_key = self.key("suppressed");
            self.define_direct(wrapper, suppressed_key, *value, ATTR_HIDDEN);
            *value = Value::object(wrapper);
        } else {
            *kind = 1;
            *value = error;
        }
        self.root(*value);
    }

    /// Disposes every resource of `cap` without awaiting (a scope with
    /// only `using` declarations, `DisposableStack.prototype.dispose`).
    pub(crate) fn dispose_all_sync(
        &mut self,
        cap: Value,
        kind: &mut i32,
        value: &mut Value,
    ) -> JsResult<()> {
        while let DisposeStep::Await(_) = self.dispose_step(cap, kind, value)? {}
        Ok(())
    }
}

/// The closure GetDisposeMethod makes for `await using` of a value with
/// only `@@dispose`: calls it, never awaits its result, and reports an
/// exception as a rejection.
fn async_from_sync_dispose(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let method = args.captured(cx, 0);
    let realm = cx.agent.realm;
    let promise = cx.new_promise_in(realm);
    cx.root(Value::object(promise));
    match cx.call(method, this, &[]) {
        Ok(_) => cx.resolve_promise(promise, Value::UNDEFINED)?,
        Err(Thrown::Exception) => {
            let error = cx.take_exception();
            cx.reject_promise(promise, error)?;
        }
        Err(Thrown::Terminate) => return Err(Thrown::Terminate),
    }
    Ok(Value::object(promise))
}

/// The stack `this` is, of kind `kind`.
fn this_stack(cx: &mut Cx<'_>, this: Value, kind: Kind, method: &str) -> JsResult<ObjRef> {
    match this.as_object() {
        Some(o) if cx.agent.heap.kind(o) == kind => Ok(o),
        _ => {
            let name = if kind == Kind::DisposableStack {
                "DisposableStack"
            } else {
                "AsyncDisposableStack"
            };
            Err(cx.type_error(&format!(
                "Method {name}.prototype.{method} called on an incompatible receiver"
            )))
        }
    }
}

fn is_disposed(cx: &Cx<'_>, stack: ObjRef) -> bool {
    cx.agent.heap.slot(stack, 1) == Value::TRUE
}

fn pending_stack(cx: &mut Cx<'_>, this: Value, kind: Kind, method: &str) -> JsResult<ObjRef> {
    let stack = this_stack(cx, this, kind, method)?;
    if is_disposed(cx, stack) {
        return Err(cx.reference_error("The disposable stack has already been disposed"));
    }
    Ok(stack)
}

fn construct_stack(cx: &mut Cx<'_>, args: &Args, kind: Kind) -> JsResult<Value> {
    if !args.is_construct() {
        return Err(cx.type_error("Constructor requires 'new'"));
    }
    let fallback = if kind == Kind::DisposableStack {
        Intrinsic::DisposableStackPrototype
    } else {
        Intrinsic::AsyncDisposableStackPrototype
    };
    let proto = cx.prototype_from_constructor(args.new_target, fallback)?;
    Ok(Value::object(new_stack(cx, proto, kind)))
}

fn new_stack(cx: &mut Cx<'_>, proto: ObjRef, kind: Kind) -> ObjRef {
    let cap = cx.new_dispose_capability();
    let stack = cx.new_object_of(kind, Value::object(proto), 2);
    cx.agent.heap.set_slot(stack, 0, cap);
    cx.agent.heap.set_slot(stack, 1, Value::FALSE);
    stack
}

fn construct_disposable_stack(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    construct_stack(cx, &args, Kind::DisposableStack)
}

fn construct_async_disposable_stack(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    construct_stack(cx, &args, Kind::AsyncDisposableStack)
}

fn stack_disposed(cx: &mut Cx<'_>, this: Value, kind: Kind) -> JsResult<Value> {
    let stack = this_stack(cx, this, kind, "disposed")?;
    Ok(Value::boolean(is_disposed(cx, stack)))
}

fn stack_use(cx: &mut Cx<'_>, this: Value, args: &Args, kind: Kind, hint: i32) -> JsResult<Value> {
    let stack = pending_stack(cx, this, kind, "use")?;
    let value = args.get(cx, 0);
    let cap = cx.agent.heap.slot(stack, 0);
    cx.add_disposable_resource(cap, value, hint)?;
    Ok(value)
}

fn stack_adopt(cx: &mut Cx<'_>, this: Value, args: &Args, kind: Kind, hint: i32) -> JsResult<Value> {
    let stack = pending_stack(cx, this, kind, "adopt")?;
    let (value, on_dispose) = (args.get(cx, 0), args.get(cx, 1));
    if !cx.is_callable(on_dispose) {
        return Err(cx.type_error("The onDispose callback is not a function"));
    }
    let cap = cx.agent.heap.slot(stack, 0);
    cx.push_resource(cap, value, hint | HINT_ADOPT, on_dispose)?;
    Ok(value)
}

fn stack_defer(cx: &mut Cx<'_>, this: Value, args: &Args, kind: Kind, hint: i32) -> JsResult<Value> {
    let stack = pending_stack(cx, this, kind, "defer")?;
    let on_dispose = args.get(cx, 0);
    if !cx.is_callable(on_dispose) {
        return Err(cx.type_error("The onDispose callback is not a function"));
    }
    let cap = cx.agent.heap.slot(stack, 0);
    cx.push_resource(cap, Value::UNDEFINED, hint, on_dispose)?;
    Ok(Value::UNDEFINED)
}

fn stack_move(cx: &mut Cx<'_>, this: Value, kind: Kind) -> JsResult<Value> {
    let stack = pending_stack(cx, this, kind, "move")?;
    let proto = if kind == Kind::DisposableStack {
        cx.intrinsic(Intrinsic::DisposableStackPrototype)
    } else {
        cx.intrinsic(Intrinsic::AsyncDisposableStackPrototype)
    };
    let moved = new_stack(cx, proto, kind);
    let heap = &mut cx.agent.heap;
    let old = heap.slot(stack, 0);
    let fresh = heap.slot(moved, 0);
    heap.set_slot(moved, 0, old);
    heap.set_slot(stack, 0, fresh);
    heap.set_slot(stack, 1, Value::TRUE);
    Ok(Value::object(moved))
}

fn ds_disposed(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    stack_disposed(cx, this, Kind::DisposableStack)
}

fn ds_use(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    stack_use(cx, this, &args, Kind::DisposableStack, HINT_SYNC)
}

fn ds_adopt(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    stack_adopt(cx, this, &args, Kind::DisposableStack, HINT_SYNC)
}

fn ds_defer(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    stack_defer(cx, this, &args, Kind::DisposableStack, HINT_SYNC)
}

fn ds_move(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    stack_move(cx, this, Kind::DisposableStack)
}

/// DisposableStack.prototype.dispose ( ).
fn ds_dispose(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let stack = this_stack(cx, this, Kind::DisposableStack, "dispose")?;
    if is_disposed(cx, stack) {
        return Ok(Value::UNDEFINED);
    }
    cx.agent.heap.set_slot(stack, 1, Value::TRUE);
    let cap = cx.agent.heap.slot(stack, 0);
    let (mut kind, mut value) = (0, Value::UNDEFINED);
    cx.dispose_all_sync(cap, &mut kind, &mut value)?;
    if kind == 1 {
        return Err(cx.throw(value));
    }
    Ok(Value::UNDEFINED)
}

fn ads_disposed(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    stack_disposed(cx, this, Kind::AsyncDisposableStack)
}

fn ads_use(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    stack_use(cx, this, &args, Kind::AsyncDisposableStack, HINT_ASYNC)
}

fn ads_adopt(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    stack_adopt(cx, this, &args, Kind::AsyncDisposableStack, HINT_ASYNC)
}

fn ads_defer(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    stack_defer(cx, this, &args, Kind::AsyncDisposableStack, HINT_ASYNC)
}

fn ads_move(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    stack_move(cx, this, Kind::AsyncDisposableStack)
}

/// AsyncDisposableStack.prototype.disposeAsync ( ).
fn ads_dispose_async(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let stack = match this.as_object() {
        Some(o) if cx.agent.heap.kind(o) == Kind::AsyncDisposableStack => o,
        _ => {
            let realm = cx.agent.realm;
            let promise = cx.new_promise_in(realm);
            cx.root(Value::object(promise));
            let error = cx.new_error(
                ErrorKind::TypeError,
                "Method AsyncDisposableStack.prototype.disposeAsync called on an incompatible receiver",
            );
            cx.reject_promise(promise, Value::object(error))?;
            return Ok(Value::object(promise));
        }
    };
    if is_disposed(cx, stack) {
        let realm = cx.agent.realm;
        let promise = cx.new_promise_in(realm);
        cx.root(Value::object(promise));
        cx.resolve_promise(promise, Value::UNDEFINED)?;
        return Ok(Value::object(promise));
    }
    cx.agent.heap.set_slot(stack, 1, Value::TRUE);
    let body = match cx.intrinsic_if_created(Intrinsic::AsyncDisposeBody) {
        Some(body) => Value::object(body),
        None => {
            let realm = cx.current_realm();
            let factory = cx.eval_script_nested(DISPOSE_ASYNC_SOURCE, realm)?;
            cx.root(factory);
            let helper = Value::object(cx.native_function(&HELPER));
            cx.root(helper);
            let body = cx.call(factory, Value::UNDEFINED, &[helper])?;
            match body.as_object() {
                Some(b) => cx.set_intrinsic(Intrinsic::AsyncDisposeBody, b),
                None => return Err(cx.internal("disposeAsync body is not a function")),
            }
            body
        }
    };
    cx.root(body);
    let cap = cx.agent.heap.slot(stack, 0);
    cx.call(body, Value::UNDEFINED, &[cap])
}

/// The operations of the self-hosted `disposeAsync` body.
fn helper(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let op = args.get(cx, 0).as_int().unwrap_or(-1);
    let (a, b) = (args.get(cx, 1), args.get(cx, 2));
    let completion = |cx: &Cx<'_>, c: Value| -> (i32, Value) {
        match c.as_object() {
            Some(list) => {
                let heap = &cx.agent.heap;
                let i = heap.idx(list);
                (
                    heap.dense_get(i, 0).as_int().unwrap_or(0),
                    heap.dense_get(i, 1),
                )
            }
            None => (0, Value::UNDEFINED),
        }
    };
    let store = |cx: &mut Cx<'_>, c: Value, kind: i32, value: Value| {
        if let Some(list) = c.as_object() {
            let heap = &mut cx.agent.heap;
            let i = heap.idx(list);
            heap.dense_set(i, 0, Value::int(kind));
            heap.dense_set(i, 1, value);
        }
    };
    match op {
        // A normal completion.
        0 => Ok(Value::object(cx.new_list(&[Value::int(0), Value::UNDEFINED]))),
        // A step: the capability itself when done, else what to await.
        1 => {
            let (mut kind, mut value) = completion(cx, b);
            let step = cx.dispose_step(a, &mut kind, &mut value);
            store(cx, b, kind, value);
            match step? {
                DisposeStep::Done => Ok(a),
                DisposeStep::Await(v) => Ok(v),
            }
        }
        // A rejected await.
        2 => {
            let (mut kind, mut value) = completion(cx, a);
            cx.dispose_merge(&mut kind, &mut value, b);
            store(cx, a, kind, value);
            Ok(Value::UNDEFINED)
        }
        // The end: `? completion`.
        3 => {
            let (kind, value) = completion(cx, a);
            if kind == 1 {
                return Err(cx.throw(value));
            }
            Ok(Value::UNDEFINED)
        }
        _ => Err(cx.internal("unknown disposeAsync helper operation")),
    }
}

/// %Iterator.prototype% [ @@dispose ] ( ).
fn iterator_dispose(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let key = PropKey::Key(cx.agent.names.return_);
    let method = cx.get_method(this, key)?;
    if !method.is_undefined() {
        cx.call(method, this, &[])?;
    }
    Ok(Value::UNDEFINED)
}

/// %AsyncIteratorPrototype% [ @@asyncDispose ] ( ).
fn async_iterator_dispose(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let realm = cx.agent.realm;
    let promise = cx.new_promise_in(realm);
    cx.root(Value::object(promise));
    let result = (|| -> JsResult<()> {
        let key = PropKey::Key(cx.agent.names.return_);
        let method = cx.get_method(this, key)?;
        if method.is_undefined() {
            return cx.resolve_promise(promise, Value::UNDEFINED);
        }
        let result = cx.call(method, this, &[])?;
        let constructor = Value::object(cx.intrinsic(Intrinsic::Promise));
        let wrapper = cx.promise_resolve(constructor, result)?;
        cx.root(wrapper);
        let on_fulfilled = Value::object(cx.native_function(&RETURN_UNDEFINED));
        cx.root(on_fulfilled);
        let capability = crate::builtins::promise::Capability {
            promise: Value::object(promise),
            resolve: Value::UNDEFINED,
            reject: Value::UNDEFINED,
        };
        match cx.as_promise(wrapper) {
            Some(p) => cx.perform_promise_then(p, on_fulfilled, Value::UNDEFINED, Some(&capability)),
            None => Err(cx.internal("PromiseResolve gave no promise")),
        }
    })();
    match result {
        Ok(()) => {}
        Err(Thrown::Exception) => {
            let error = cx.take_exception();
            cx.reject_promise(promise, error)?;
        }
        Err(Thrown::Terminate) => return Err(Thrown::Terminate),
    }
    Ok(Value::object(promise))
}

fn return_undefined(_cx: &mut Cx<'_>, _this: Value, _args: Args) -> JsResult<Value> {
    Ok(Value::UNDEFINED)
}
