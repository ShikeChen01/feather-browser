//! `Error` and the native error types (20.5).

use crate::heap::shape::ATTR_HIDDEN;
use crate::heap::{Kind, PropKey};
use crate::value::Value;
use crate::vm::native::{Args, NativeSpec};
use crate::vm::{Cx, Intrinsic, JsResult};

static CONSTRUCTOR: NativeSpec = NativeSpec::constructor("Error", 1, construct);
static TO_STRING: &[NativeSpec] = &[NativeSpec::function("toString", 0, to_string)];

/// Name, constructor and prototype of each error type, `Error` first.
const KINDS: [(&str, Intrinsic, Intrinsic); 7] = [
    ("Error", Intrinsic::Error, Intrinsic::ErrorPrototype),
    (
        "TypeError",
        Intrinsic::TypeError,
        Intrinsic::TypeErrorPrototype,
    ),
    (
        "RangeError",
        Intrinsic::RangeError,
        Intrinsic::RangeErrorPrototype,
    ),
    (
        "ReferenceError",
        Intrinsic::ReferenceError,
        Intrinsic::ReferenceErrorPrototype,
    ),
    (
        "SyntaxError",
        Intrinsic::SyntaxError,
        Intrinsic::SyntaxErrorPrototype,
    ),
    (
        "EvalError",
        Intrinsic::EvalError,
        Intrinsic::EvalErrorPrototype,
    ),
    (
        "URIError",
        Intrinsic::UriError,
        Intrinsic::UriErrorPrototype,
    ),
];

pub(super) fn create(cx: &mut Cx<'_>) {
    let mut error_constructor = None;
    let mut error_prototype = None;
    for (index, &(name, constructor_id, prototype_id)) in KINDS.iter().enumerate() {
        let proto = match error_prototype {
            None => cx.new_object(),
            Some(parent) => cx.new_object_with_proto(Value::object(parent)),
        };
        // The constructor learns which error it makes from a captured
        // value.
        let constructor = cx.native_function_with(&CONSTRUCTOR, name, &[Value::int(index as i32)]);
        if let Some(parent) = error_constructor {
            let heap = &mut cx.agent.heap;
            let i = heap.idx(constructor);
            heap.set_prototype(i, Value::object(parent));
        }
        cx.define_value(constructor, "prototype", Value::object(proto), 0);
        cx.define_value(
            proto,
            "constructor",
            Value::object(constructor),
            ATTR_HIDDEN,
        );
        let name_value = cx.string(name);
        cx.define_value(proto, "name", name_value, ATTR_HIDDEN);
        let empty = cx.string("");
        cx.define_value(proto, "message", empty, ATTR_HIDDEN);
        if index == 0 {
            cx.define_functions(proto, TO_STRING);
            error_constructor = Some(constructor);
            error_prototype = Some(proto);
        }
        cx.set_intrinsic(constructor_id, constructor);
        cx.set_intrinsic(prototype_id, proto);
    }
}

/// 20.5.1.1 Error ( message [ , options ] ) and 20.5.6.1.1 NativeError.
fn construct(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let which = args.captured(cx, 0).as_int().unwrap_or(0) as usize;
    let (_, _, prototype_id) = KINDS[which.min(KINDS.len() - 1)];
    let new_target = if args.is_construct() {
        args.new_target
    } else {
        Value::object(args.callee)
    };
    let proto = cx.prototype_from_constructor(new_target, prototype_id)?;
    let error = cx.new_object_of(Kind::Error, Value::object(proto), 0);
    let result = Value::object(error);
    cx.root(result);
    let message = args.get(cx, 0);
    if !message.is_undefined() {
        let text = Value::string(cx.to_string(message)?);
        let key = PropKey::Key(cx.agent.names.message);
        cx.define_direct(error, key, text, ATTR_HIDDEN);
    }
    // 20.5.8.1 InstallErrorCause.
    let options = args.get(cx, 1);
    if let Some(o) = options.as_object() {
        let key = PropKey::Key(cx.agent.names.cause);
        if cx.has_property(o, key)? {
            let cause = cx.get(o, key, options)?;
            cx.define_direct(error, key, cause, ATTR_HIDDEN);
        }
    }
    Ok(result)
}

/// 20.5.3.4 Error.prototype.toString.
fn to_string(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let Some(object) = this.as_object() else {
        return Err(cx.type_error("Error.prototype.toString requires that 'this' be an Object"));
    };
    let name_key = PropKey::Key(cx.agent.names.name);
    let message_key = PropKey::Key(cx.agent.names.message);
    let name = cx.get(object, name_key, this)?;
    let name = if name.is_undefined() {
        "Error".encode_utf16().collect()
    } else {
        let s = cx.to_string(name)?;
        cx.string_units(s)
    };
    let message = cx.get(object, message_key, this)?;
    let message = if message.is_undefined() {
        Vec::new()
    } else {
        let s = cx.to_string(message)?;
        cx.string_units(s)
    };
    if name.is_empty() {
        return Ok(cx.string_from_units(&message));
    }
    if message.is_empty() {
        return Ok(cx.string_from_units(&name));
    }
    let mut units = name;
    units.extend(": ".encode_utf16());
    units.extend(message);
    Ok(cx.string_from_units(&units))
}
