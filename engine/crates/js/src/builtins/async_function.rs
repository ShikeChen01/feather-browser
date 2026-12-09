//! `AsyncFunction` and `%AsyncFunction.prototype%` (ECMA-262 27.7), and
//! `%AsyncIteratorPrototype%` (27.1.3).
//!
//! The async functions themselves are compiled code: `op::AsyncStart`,
//! `op::Await` and `op::AsyncReturn` in `vm/interp.rs`.

use super::define_tag;
use crate::heap::shape::ATTR_CONFIGURABLE;
use crate::heap::{PropKey, WellKnown};
use crate::value::Value;
use crate::vm::native::{Args, NativeSpec};
use crate::vm::{Cx, Intrinsic, JsResult};

static CONSTRUCTOR: NativeSpec = NativeSpec::constructor("AsyncFunction", 1, construct);
static ASYNC_ITERATOR_SELF: NativeSpec =
    NativeSpec::function("[Symbol.asyncIterator]", 0, async_iterator_self);

pub(super) fn create(cx: &mut Cx<'_>) {
    let function_ctor = cx.intrinsic(Intrinsic::Function);
    let function_proto = cx.intrinsic(Intrinsic::FunctionPrototype);

    // 27.7.3 %AsyncFunction.prototype%.
    let proto = cx.new_object_with_proto(Value::object(function_proto));
    cx.set_intrinsic(Intrinsic::AsyncFunctionPrototype, proto);

    // 27.7.1 %AsyncFunction%, whose [[Prototype]] is %Function%.
    let constructor = cx.native_function(&CONSTRUCTOR);
    let heap = &mut cx.agent.heap;
    let i = heap.idx(constructor);
    heap.set_prototype(i, Value::object(function_ctor));
    cx.set_intrinsic(Intrinsic::AsyncFunction, constructor);

    let proto_key = PropKey::Key(cx.agent.names.prototype);
    let ctor_key = PropKey::Key(cx.agent.names.constructor);
    // 27.7.2.2 AsyncFunction.prototype: { W: false, E: false, C: false }.
    cx.define_direct(constructor, proto_key, Value::object(proto), 0);
    // 27.7.3.1 / 27.7.3.2.
    cx.define_direct(
        proto,
        ctor_key,
        Value::object(constructor),
        ATTR_CONFIGURABLE,
    );
    define_tag(cx, proto, "AsyncFunction");
}

/// 27.1.3 %AsyncIteratorPrototype%.
pub(super) fn create_async_iterator_prototype(cx: &mut Cx<'_>) {
    let proto = cx.new_object();
    cx.define_function(proto, WellKnown::AsyncIterator.key(), &ASYNC_ITERATOR_SELF);
    cx.define_function(
        proto,
        WellKnown::AsyncDispose.key(),
        &super::disposable::ASYNC_ITERATOR_DISPOSE,
    );
    cx.set_intrinsic(Intrinsic::AsyncIteratorPrototype, proto);
}

/// 27.1.3.1 %AsyncIteratorPrototype% [ @@asyncIterator ] ( ).
fn async_iterator_self(_cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    Ok(this)
}

/// 27.7.1.1 AsyncFunction ( ...parameterArgs, bodyArg ).
fn construct(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    super::function::create_dynamic_function(
        cx,
        args,
        crate::DynamicFunctionKind::Async,
        Intrinsic::AsyncFunctionPrototype,
    )
}
