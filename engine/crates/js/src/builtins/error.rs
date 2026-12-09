//! `Error` and the native error types (20.5).

use crate::heap::shape::ATTR_HIDDEN;
use crate::heap::{Kind, PropKey};
use crate::value::{ObjRef, Value};
use crate::vm::native::{Args, NativeSpec};
use crate::vm::{Cx, Intrinsic, JsResult};

static CONSTRUCTOR: NativeSpec = NativeSpec::constructor("Error", 1, construct);
static TO_STRING: &[NativeSpec] = &[NativeSpec::function("toString", 0, to_string)];
static STATICS: &[NativeSpec] = &[NativeSpec::function("isError", 1, is_error)];
static STACK_GET: NativeSpec = NativeSpec::function("stack", 0, stack_get);
static STACK_SET: NativeSpec = NativeSpec::function("stack", 1, stack_set);
static AGGREGATE: NativeSpec = NativeSpec::constructor("AggregateError", 2, construct_aggregate);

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
            cx.define_functions(constructor, STATICS);
            let stack = cx.key("stack");
            cx.define_accessor(proto, stack, Some(&STACK_GET), Some(&STACK_SET));
            error_constructor = Some(constructor);
            error_prototype = Some(proto);
        }
        cx.set_intrinsic(constructor_id, constructor);
        cx.set_intrinsic(prototype_id, proto);
    }
}

/// 20.5.7 `AggregateError` and `%AggregateError.prototype%`.
pub(super) fn create_aggregate(cx: &mut Cx<'_>) {
    let error = cx.intrinsic(Intrinsic::Error);
    let error_proto = cx.intrinsic(Intrinsic::ErrorPrototype);
    let proto = cx.new_object_with_proto(Value::object(error_proto));
    let constructor = cx.native_function(&AGGREGATE);
    let heap = &mut cx.agent.heap;
    let i = heap.idx(constructor);
    heap.set_prototype(i, Value::object(error));
    cx.define_value(constructor, "prototype", Value::object(proto), 0);
    cx.define_value(proto, "constructor", Value::object(constructor), ATTR_HIDDEN);
    let name_value = cx.string("AggregateError");
    cx.define_value(proto, "name", name_value, ATTR_HIDDEN);
    let empty = cx.string("");
    cx.define_value(proto, "message", empty, ATTR_HIDDEN);
    cx.set_intrinsic(Intrinsic::AggregateError, constructor);
    cx.set_intrinsic(Intrinsic::AggregateErrorPrototype, proto);
}

/// A new `AggregateError` of the current realm with `errors` (an array) as
/// its `errors` property and no message (for `Promise.any`).
pub(crate) fn new_aggregate_error(cx: &mut Cx<'_>, errors: Value) -> ObjRef {
    let proto = cx.intrinsic(Intrinsic::AggregateErrorPrototype);
    let error = cx.new_object_of(Kind::Error, Value::object(proto), 0);
    let key = PropKey::Key(cx.agent.names.errors);
    cx.define_direct(error, key, errors, ATTR_HIDDEN);
    error
}

/// 20.5.7.1.1 AggregateError ( errors, message [ , options ] ).
fn construct_aggregate(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let new_target = if args.is_construct() {
        args.new_target
    } else {
        Value::object(args.callee)
    };
    let proto = cx.prototype_from_constructor(new_target, Intrinsic::AggregateErrorPrototype)?;
    let error = cx.new_object_of(Kind::Error, Value::object(proto), 0);
    let result = Value::object(error);
    cx.root(result);
    let message = args.get(cx, 1);
    if !message.is_undefined() {
        let text = Value::string(cx.to_string(message)?);
        let key = PropKey::Key(cx.agent.names.message);
        cx.define_direct(error, key, text, ATTR_HIDDEN);
    }
    let options = args.get(cx, 2);
    if let Some(o) = options.as_object() {
        let key = PropKey::Key(cx.agent.names.cause);
        if cx.has_property(o, key)? {
            let cause = cx.get(o, key, options)?;
            cx.define_direct(error, key, cause, ATTR_HIDDEN);
        }
    }
    let list = Value::object(cx.new_list(&[]));
    cx.root(list);
    let errors = args.get(cx, 0);
    cx.iterate(errors, &mut |cx, value| {
        cx.list_push_value(list, value)
    })?;
    let values = cx.list_values(list);
    let array = Value::object(cx.array_from(&values));
    let key = PropKey::Key(cx.agent.names.errors);
    cx.define_direct(error, key, array, ATTR_HIDDEN);
    Ok(result)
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

/// 20.5.2.1 Error.isError ( arg ).
fn is_error(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let value = args.get(cx, 0);
    Ok(Value::boolean(cx.kind_of(value) == Some(Kind::Error)))
}

/// `get Error.prototype.stack` of the error stack accessor proposal: a
/// string for an error object, undefined for any other object. The string
/// is V8's: the error as `Name: message`, then a line
/// `    at name (file:line:column)` for each of the (at most 10) innermost
/// frames of script the error was made in.
fn stack_get(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let Some(error) = this.as_object() else {
        return Err(cx.type_error("Error.prototype.stack getter called on a non-object"));
    };
    if cx.kind_of(this) != Some(Kind::Error) {
        return Ok(Value::UNDEFINED);
    }
    // The first line is what Error.prototype.toString gives.
    let head = to_string(cx, this, args)?;
    let mut text = match head.as_string() {
        Some(s) => cx.agent.heap.str_lossy(s),
        None => String::new(),
    };
    text.push_str(&cx.stack_text(error));
    Ok(cx.string(&text))
}

/// `set Error.prototype.stack` of the same proposal: an own data
/// property `stack` of the receiver, which must not be `%Error.prototype%`
/// itself.
fn stack_set(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    if !this.is_object() {
        return Err(cx.type_error("Error.prototype.stack setter called on a non-object"));
    }
    let value = args.get(cx, 0);
    if !value.is_string() {
        return Err(cx.type_error("The stack of an error must be a string"));
    }
    let home = cx.intrinsic(Intrinsic::ErrorPrototype);
    let key = cx.key("stack");
    super::setter_that_ignores_prototype_properties(cx, this, home, key, value)?;
    Ok(Value::UNDEFINED)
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
