//! `Proxy` constructor and `Proxy.revocable` (ECMA-262 28.2).

use crate::heap::shape::ATTR_DEFAULT;
use crate::heap::{F_K1, F_K2, Kind};
use crate::value::{ObjRef, Value};
use crate::vm::native::{Args, NativeSpec};
use crate::vm::{Cx, Intrinsic, JsResult};

static PROXY: NativeSpec = NativeSpec::constructor("Proxy", 2, proxy_constructor);
static PROXY_STATICS: &[NativeSpec] = &[NativeSpec::function("revocable", 2, proxy_revocable)];
static PROXY_REVOKE: NativeSpec = NativeSpec::function("", 0, proxy_revoke);

pub(super) fn create(cx: &mut Cx<'_>) {
    // 28.2.2: `Proxy` has NO `prototype` property.
    let constructor = cx.native_function(&PROXY);
    cx.set_intrinsic(Intrinsic::Proxy, constructor);
    cx.define_functions(constructor, PROXY_STATICS);
}

/// 10.5.14 ProxyCreate ( target, handler ).
fn proxy_create(cx: &mut Cx<'_>, target: Value, handler: Value) -> JsResult<ObjRef> {
    if !target.is_object() {
        return Err(cx.type_error("Cannot create proxy with a non-object as target"));
    }
    if !handler.is_object() {
        return Err(cx.type_error("Cannot create proxy with a non-object as handler"));
    }
    let callable = cx.is_callable(target);
    let constructible = callable && cx.is_constructor(target);
    let proxy = cx.new_object_of(Kind::Proxy, Value::NULL, 2);
    let heap = &mut cx.agent.heap;
    heap.set_slot(proxy, 0, target);
    heap.set_slot(proxy, 1, handler);
    if callable {
        let rec = heap.rec_mut(proxy);
        rec.set_flag(F_K1);
        if constructible {
            rec.set_flag(F_K2);
        }
    }
    Ok(proxy)
}

/// 28.2.1.1 Proxy ( target, handler ).
fn proxy_constructor(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    if !args.is_construct() {
        return Err(cx.type_error("Constructor Proxy requires 'new'"));
    }
    let proxy = proxy_create(cx, args.get(cx, 0), args.get(cx, 1))?;
    Ok(Value::object(proxy))
}

/// 28.2.2.1 Proxy.revocable ( target, handler ).
fn proxy_revocable(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let proxy = proxy_create(cx, args.get(cx, 0), args.get(cx, 1))?;
    let proxy_val = Value::object(proxy);
    let revoke = cx.native_function_with(&PROXY_REVOKE, "", &[proxy_val]);
    let result = cx.new_object();
    cx.define_value(result, "proxy", proxy_val, ATTR_DEFAULT);
    cx.define_value(result, "revoke", Value::object(revoke), ATTR_DEFAULT);
    Ok(Value::object(result))
}

/// 28.2.2.1.1 Proxy Revocation Functions.
fn proxy_revoke(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let p_val = args.captured(cx, 0);
    if let Some(proxy) = p_val.as_object() {
        args.set_captured(cx, 0, Value::NULL);
        let heap = &mut cx.agent.heap;
        heap.set_slot(proxy, 0, Value::NULL);
        heap.set_slot(proxy, 1, Value::NULL);
    }
    Ok(Value::UNDEFINED)
}
