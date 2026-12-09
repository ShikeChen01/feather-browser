//! `Function`, `Function.prototype` and `%ThrowTypeError%` (20.2).

use crate::heap::shape::{ATTR_CONFIGURABLE, ATTR_HIDDEN};
use crate::heap::{F_K1, Kind, PropKey, WellKnown};
use crate::value::{ObjRef, Value};
use crate::vm::native::{Args, NativeKind, NativeSpec};
use crate::vm::{Cx, Intrinsic, JsResult};

static CALL: NativeSpec = NativeSpec {
    name: "call",
    length: 1,
    func: performed_by_the_interpreter,
    kind: NativeKind::Call,
};

static APPLY: NativeSpec = NativeSpec {
    name: "apply",
    length: 2,
    func: performed_by_the_interpreter,
    kind: NativeKind::Apply,
};

static PROTOTYPE: &[NativeSpec] = &[
    NativeSpec::function("bind", 1, bind),
    NativeSpec::function("toString", 0, to_string),
];

static HAS_INSTANCE: NativeSpec = NativeSpec::function("[Symbol.hasInstance]", 1, has_instance);
static CONSTRUCTOR: NativeSpec = NativeSpec::constructor("Function", 1, construct);
static THROWER: NativeSpec = NativeSpec::function("", 0, thrower);

fn performed_by_the_interpreter(cx: &mut Cx<'_>, _this: Value, _args: Args) -> JsResult<Value> {
    Err(cx.type_error("Function.prototype.call and apply cannot be constructed"))
}

pub(super) fn init_prototype(cx: &mut Cx<'_>, proto: ObjRef) {
    let constructor = cx.lazy_intrinsic(Intrinsic::Function);
    cx.define_value(proto, "constructor", constructor, ATTR_HIDDEN);
    let call = cx.lazy_native(&CALL);
    cx.define_value(proto, "call", call, ATTR_HIDDEN);
    let apply = cx.lazy_native(&APPLY);
    cx.define_value(proto, "apply", apply, ATTR_HIDDEN);
    cx.define_functions(proto, PROTOTYPE);
    let has_instance = cx.lazy_native(&HAS_INSTANCE);
    cx.define_direct(proto, WellKnown::HasInstance.key(), has_instance, 0);
}

/// 10.2.4 AddRestrictedFunctionProperties: `caller` and `arguments` of
/// `%Function.prototype%` throw.
fn restricted(cx: &mut Cx<'_>, thrower: ObjRef) {
    let proto = cx.intrinsic(Intrinsic::FunctionPrototype);
    let names = &cx.agent.names;
    let keys = [PropKey::Key(names.caller), PropKey::Key(names.arguments)];
    let thrower = Value::object(thrower);
    for key in keys {
        cx.define_accessor_direct(proto, key, thrower, thrower, ATTR_CONFIGURABLE);
    }
}

pub(super) fn create(cx: &mut Cx<'_>) {
    let proto = cx.intrinsic(Intrinsic::FunctionPrototype);
    let constructor = cx.native_function(&CONSTRUCTOR);
    cx.define_value(constructor, "prototype", Value::object(proto), 0);
    cx.set_intrinsic(Intrinsic::Function, constructor);
}

/// Made with the realm: `%Function.prototype%` refers to it.
pub(super) fn create_thrower(cx: &mut Cx<'_>) {
    // 10.2.4.1 %ThrowTypeError%: frozen, with a fixed name and length.
    let thrower = cx.native_function(&THROWER);
    let names = &cx.agent.names;
    let (length, name) = (PropKey::Key(names.length), PropKey::Key(names.name));
    let empty = cx.string("");
    cx.define_direct(thrower, length, Value::int(0), 0);
    cx.define_direct(thrower, name, empty, 0);
    let _ = cx.prevent_extensions(thrower);
    cx.set_intrinsic(Intrinsic::ThrowTypeError, thrower);
    restricted(cx, thrower);
}

fn thrower(cx: &mut Cx<'_>, _this: Value, _args: Args) -> JsResult<Value> {
    Err(cx.type_error(
        "'caller', 'callee', and 'arguments' properties may not be accessed on strict mode functions or the arguments objects for calls to them",
    ))
}

/// 20.2.1.1.1 CreateDynamicFunction for ordinary functions.
fn construct(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    create_dynamic_function(
        cx,
        args,
        crate::DynamicFunctionKind::Normal,
        Intrinsic::FunctionPrototype,
    )
}

/// 20.2.1.1.1 CreateDynamicFunction shared by `Function` and `GeneratorFunction`.
pub(super) fn create_dynamic_function(
    cx: &mut Cx<'_>,
    args: Args,
    kind: crate::DynamicFunctionKind,
    fallback_proto: Intrinsic,
) -> JsResult<Value> {
    let count = args.len();
    let mut params = String::new();
    let mut body = String::new();
    for index in 0..count {
        let text = cx.to_rust_string(args.get(cx, index))?;
        if index + 1 == count {
            body = text;
        } else {
            if index > 0 {
                params.push(',');
            }
            params.push_str(&text);
        }
    }
    cx.ensure_can_compile_strings(&params, &body, false)?;
    let script = match crate::compile::compile_dynamic_function(&params, &body, kind) {
        Ok(script) => script,
        Err(error) => return Err(cx.compile_error(&error)),
    };
    let proto = if args.is_construct() && args.new_target != Value::object(args.callee) {
        Some(cx.prototype_from_constructor(args.new_target, fallback_proto)?)
    } else {
        None
    };
    if let Some(p) = proto {
        cx.root(Value::object(p));
    }
    let function = cx.run_dynamic_function(&script)?;
    let Some(f) = function.as_object() else {
        return Err(cx.type_error("Function constructor did not produce a function"));
    };
    cx.root(function);
    cx.materialize(f);
    let name = cx.agent.heap.key_value(cx.agent.names.anonymous);
    let name_key = PropKey::Key(cx.agent.names.name);
    cx.define_direct(f, name_key, name, ATTR_CONFIGURABLE);
    if let Some(p) = proto {
        cx.set_prototype_of(f, Value::object(p))?;
    }
    Ok(function)
}

/// 20.2.3.2 Function.prototype.bind.
fn bind(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let Some(target) = this.as_object() else {
        return Err(cx.type_error("Bind must be called on a function"));
    };
    if !cx.is_callable(this) {
        return Err(cx.type_error("Bind must be called on a function"));
    }
    let bound_this = args.get(cx, 0);
    let bound_args = args.rest(cx, 1);
    let proto = cx.get_prototype_of(target)?;
    let list = cx.new_list(&bound_args);
    let bound = cx.new_object_of(Kind::Bound, proto, 3);
    let constructor = cx.is_constructor(this);
    let heap = &mut cx.agent.heap;
    heap.set_slot(bound, 0, this);
    heap.set_slot(bound, 1, bound_this);
    heap.set_slot(bound, 2, Value::object(list));
    if constructor {
        heap.rec_mut(bound).set_flag(F_K1);
    }
    let result = Value::object(bound);
    cx.root(result);

    let length_key = PropKey::Key(cx.agent.names.length);
    let name_key = PropKey::Key(cx.agent.names.name);
    let mut length = 0.0;
    if cx.has_own_property(target, length_key)? {
        let target_length = cx.get(target, length_key, this)?;
        if let Some(n) = target_length.as_number() {
            length = if n == f64::INFINITY {
                f64::INFINITY
            } else if n == f64::NEG_INFINITY {
                0.0
            } else {
                let integer = crate::value::to_integer_or_infinity(n);
                (integer - bound_args.len() as f64).max(0.0)
            };
        }
    }
    cx.define_direct(bound, length_key, Value::number(length), ATTR_CONFIGURABLE);
    let target_name = cx.get(target, name_key, this)?;
    let mut units: Vec<u16> = "bound ".encode_utf16().collect();
    if let Some(s) = target_name.as_string() {
        units.extend(cx.string_units(s));
    }
    let name = cx.string_from_units(&units);
    cx.define_direct(bound, name_key, name, ATTR_CONFIGURABLE);
    Ok(result)
}

/// 20.2.3.5 Function.prototype.toString.
fn to_string(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let Some(function) = this.as_object() else {
        return Err(cx.type_error("Function.prototype.toString requires that 'this' be a Function"));
    };
    let heap = &cx.agent.heap;
    match heap.kind(function) {
        Kind::Closure => {
            let mut text = None;
            if let Some((script, func)) = heap.slot(function, 0).as_code()
                && let Some(Some(linked)) = cx.agent.scripts.get(script as usize)
                && let Some(code) = linked.code.head(func)
            {
                let (start, end) = (code.span.0 as usize, code.span.1 as usize);
                text = linked.code.source.get(start..end).map(str::to_string);
            }
            let text = text.unwrap_or_else(|| "function () { [native code] }".to_string());
            Ok(cx.string(&text))
        }
        Kind::Native => {
            let name = cx.native_name(function);
            let name = match name.as_string() {
                Some(s) => cx.string_lossy(s),
                None => String::new(),
            };
            Ok(cx.string(&format!("function {name}() {{ [native code] }}")))
        }
        Kind::Bound => Ok(cx.string("function () { [native code] }")),
        Kind::Proxy if heap.rec(function).has(F_K1) => {
            Ok(cx.string("function () { [native code] }"))
        }
        _ => Err(cx.type_error("Function.prototype.toString requires that 'this' be a Function")),
    }
}

/// 20.2.3.6 Function.prototype [ @@hasInstance ].
fn has_instance(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let value = args.get(cx, 0);
    Ok(Value::boolean(cx.ordinary_has_instance(this, value)?))
}
