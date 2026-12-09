//! `WeakRef` and `FinalizationRegistry` (ECMA-262 26.1, 26.2). The weak
//! side tables are in `heap::weak`; the cleanup job is `JobKind::Cleanup`.

use super::define_tag;
use crate::heap::weak::Cell;
use crate::value::Value;
use crate::vm::native::{Args, NativeSpec};
use crate::vm::{Cx, Intrinsic, JsResult};

fn check_poison(cx: &mut Cx<'_>) -> JsResult<()> {
    if let Some(why) = cx.agent.heap.poison() {
        return Err(cx.poisoned(why));
    }
    Ok(())
}

/// 9.10.3 AddToKeptObjects ( value ).
fn keep_alive(cx: &mut Cx<'_>, value: Value) -> JsResult<()> {
    if cx.agent.kept_alive.try_reserve(1).is_err() {
        return Err(cx.terminate(crate::vm::Termination::OutOfMemory));
    }
    cx.agent.kept_alive.push(value);
    Ok(())
}

// ===== WeakRef (26.1) =====

static WEAK_REF_CTOR: NativeSpec = NativeSpec::constructor("WeakRef", 1, weak_ref_construct);
static WEAK_REF_PROTOTYPE: &[NativeSpec] = &[NativeSpec::function("deref", 0, weak_ref_deref)];

pub(super) fn create_weak_ref(cx: &mut Cx<'_>) {
    let proto = cx.new_object();
    cx.set_intrinsic(Intrinsic::WeakRefPrototype, proto);
    let constructor = cx.make_constructor(&WEAK_REF_CTOR, proto);
    cx.set_intrinsic(Intrinsic::WeakRef, constructor);
    cx.define_functions(proto, WEAK_REF_PROTOTYPE);
    define_tag(cx, proto, "WeakRef");
}

/// 26.1.1.1 WeakRef ( target ).
fn weak_ref_construct(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    if !args.is_construct() {
        return Err(cx.type_error("Constructor WeakRef requires 'new'"));
    }
    let target = args.get(cx, 0);
    if !cx.agent.heap.can_be_held_weakly(target) {
        return Err(cx.type_error("WeakRef: invalid target"));
    }
    let proto = cx.prototype_from_constructor(args.new_target, Intrinsic::WeakRefPrototype)?;
    keep_alive(cx, target)?;
    let weak = cx.agent.heap.alloc_weak_ref(Value::object(proto), target);
    check_poison(cx)?;
    Ok(Value::object(weak))
}

/// 26.1.3.2 WeakRef.prototype.deref ( ).
fn weak_ref_deref(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let target = this
        .as_object()
        .and_then(|object| cx.agent.heap.weak_ref_target(object));
    let Some(target) = target else {
        return Err(cx.type_error(
            "Method WeakRef.prototype.deref called on incompatible receiver",
        ));
    };
    if !target.is_undefined() {
        keep_alive(cx, target)?;
    }
    Ok(target)
}

// ===== FinalizationRegistry (26.2) =====

static REGISTRY_CTOR: NativeSpec =
    NativeSpec::constructor("FinalizationRegistry", 1, registry_construct);
static REGISTRY_PROTOTYPE: &[NativeSpec] = &[
    NativeSpec::function("register", 2, registry_register),
    NativeSpec::function("unregister", 1, registry_unregister),
];

pub(super) fn create_registry(cx: &mut Cx<'_>) {
    let proto = cx.new_object();
    cx.set_intrinsic(Intrinsic::FinalizationRegistryPrototype, proto);
    let constructor = cx.make_constructor(&REGISTRY_CTOR, proto);
    cx.set_intrinsic(Intrinsic::FinalizationRegistry, constructor);
    cx.define_functions(proto, REGISTRY_PROTOTYPE);
    define_tag(cx, proto, "FinalizationRegistry");
}

/// 26.2.1.1 FinalizationRegistry ( cleanupCallback ).
fn registry_construct(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    if !args.is_construct() {
        return Err(cx.type_error("Constructor FinalizationRegistry requires 'new'"));
    }
    let cleanup = args.get(cx, 0);
    if !cx.is_callable(cleanup) {
        return Err(cx.type_error("FinalizationRegistry: the cleanup callback is not a function"));
    }
    let proto =
        cx.prototype_from_constructor(args.new_target, Intrinsic::FinalizationRegistryPrototype)?;
    let realm = cx.agent.realm;
    let registry = cx.agent.heap.alloc_registry(Value::object(proto), cleanup, realm);
    check_poison(cx)?;
    Ok(Value::object(registry))
}

fn require_registry(cx: &mut Cx<'_>, this: Value, method: &str) -> JsResult<u32> {
    if let Some(object) = this.as_object()
        && let Some(id) = cx.agent.heap.registry_id(object)
    {
        return Ok(id);
    }
    Err(cx.type_error(&format!(
        "Method FinalizationRegistry.prototype.{method} called on incompatible receiver"
    )))
}

/// 26.2.3.2 FinalizationRegistry.prototype.register ( target, heldValue [ , unregisterToken ] ).
fn registry_register(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let id = require_registry(cx, this, "register")?;
    let target = args.get(cx, 0);
    let held = args.get(cx, 1);
    let token = args.get(cx, 2);
    if !cx.agent.heap.can_be_held_weakly(target) {
        return Err(cx.type_error("FinalizationRegistry.prototype.register: invalid target"));
    }
    if cx.same_value(target, held) {
        return Err(cx.type_error(
            "FinalizationRegistry.prototype.register: the target and the held value are the same",
        ));
    }
    if !cx.agent.heap.can_be_held_weakly(token) && !token.is_undefined() {
        return Err(cx.type_error(
            "FinalizationRegistry.prototype.register: invalid unregister token",
        ));
    }
    let token = if cx.agent.heap.can_be_held_weakly(token) {
        token
    } else {
        Value::UNDEFINED
    };
    cx.agent.heap.registry_register(id, Cell { target, held, token });
    check_poison(cx)?;
    Ok(Value::UNDEFINED)
}

/// 26.2.3.3 FinalizationRegistry.prototype.unregister ( unregisterToken ).
fn registry_unregister(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let id = require_registry(cx, this, "unregister")?;
    let token = args.get(cx, 0);
    if !cx.agent.heap.can_be_held_weakly(token) {
        return Err(cx.type_error(
            "FinalizationRegistry.prototype.unregister: invalid unregister token",
        ));
    }
    Ok(Value::boolean(cx.agent.heap.registry_unregister(id, token)))
}
