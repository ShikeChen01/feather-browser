//! The built-in objects.
//!
//! Each group of intrinsics is made by one function when one of them is
//! first asked for (`create`); the global object only holds markers until
//! then. `%Object.prototype%` and `%Function.prototype%` exist from the
//! start, with their methods, which are themselves made when first read.
//!
//! Everything here is written against the native interface described in
//! `vm/native.rs`.

mod array;
mod error;
mod function;
mod global;
mod object;
mod primitives;

use crate::heap::shape::ATTR_HIDDEN;
use crate::heap::{Kind, PropKey, WellKnown};
use crate::value::{ObjRef, Value};
use crate::vm::native::{Args, NativeSpec};
use crate::vm::{Cx, Intrinsic, JsResult};

/// The properties of the global object that name intrinsics.
const GLOBALS: &[(&str, Intrinsic)] = &[
    ("Object", Intrinsic::Object),
    ("Function", Intrinsic::Function),
    ("Error", Intrinsic::Error),
    ("TypeError", Intrinsic::TypeError),
    ("RangeError", Intrinsic::RangeError),
    ("ReferenceError", Intrinsic::ReferenceError),
    ("SyntaxError", Intrinsic::SyntaxError),
    ("EvalError", Intrinsic::EvalError),
    ("URIError", Intrinsic::UriError),
    ("Array", Intrinsic::Array),
    ("String", Intrinsic::String),
    ("Number", Intrinsic::Number),
    ("Boolean", Intrinsic::Boolean),
    ("Symbol", Intrinsic::Symbol),
    ("Math", Intrinsic::Math),
    ("JSON", Intrinsic::Json),
    ("Reflect", Intrinsic::Reflect),
    ("eval", Intrinsic::Eval),
    ("isNaN", Intrinsic::IsNaN),
    ("isFinite", Intrinsic::IsFinite),
    ("parseInt", Intrinsic::ParseInt),
    ("parseFloat", Intrinsic::ParseFloat),
];

fn function_prototype(_cx: &mut Cx<'_>, _this: Value, _args: Args) -> JsResult<Value> {
    Ok(Value::UNDEFINED)
}

static FUNCTION_PROTOTYPE: NativeSpec = NativeSpec::function("", 0, function_prototype);

/// Fills in a new realm (the current one): the two prototypes that exist
/// from the start, and the global object.
pub(crate) fn init_realm(cx: &mut Cx<'_>, function_proto: ObjRef) {
    let id = cx.agent.native_id(&FUNCTION_PROTOTYPE);
    let realm = cx.agent.realm;
    let empty = cx.string("");
    let heap = &mut cx.agent.heap;
    heap.set_slot(function_proto, 0, Value::raw(id));
    heap.set_slot(function_proto, 1, Value::raw(realm));
    heap.set_slot(function_proto, 2, Value::int(0));
    heap.set_slot(function_proto, 3, empty);

    let object_proto = cx.intrinsic(Intrinsic::ObjectPrototype);
    object::init_prototype(cx, object_proto);
    function::init_prototype(cx, function_proto);
    function::create_thrower(cx);

    let global = cx.global_object();
    for &(name, id) in GLOBALS {
        let marker = cx.lazy_intrinsic(id);
        cx.define_value(global, name, marker, ATTR_HIDDEN);
    }
    cx.define_value(global, "globalThis", Value::object(global), ATTR_HIDDEN);
    cx.define_value(global, "undefined", Value::UNDEFINED, 0);
    cx.define_value(global, "NaN", Value::NAN, 0);
    cx.define_value(global, "Infinity", Value::double(f64::INFINITY), 0);
}

/// Makes the group of intrinsics `id` belongs to, in the current realm.
pub(crate) fn create(cx: &mut Cx<'_>, id: Intrinsic) {
    use Intrinsic::*;
    match id {
        ObjectPrototype | FunctionPrototype | Count => {}
        Object => object::create_constructor(cx),
        ThrowTypeError => {}
        Function => function::create(cx),
        Error
        | ErrorPrototype
        | TypeError
        | TypeErrorPrototype
        | RangeError
        | RangeErrorPrototype
        | ReferenceError
        | ReferenceErrorPrototype
        | SyntaxError
        | SyntaxErrorPrototype
        | EvalError
        | EvalErrorPrototype
        | UriError
        | UriErrorPrototype => {
            error::create(cx);
        }
        Array | ArrayPrototype | ArrayProtoValues => array::create(cx),
        IteratorPrototype | ArrayIteratorPrototype | StringIteratorPrototype => {
            array::create_iterators(cx);
        }
        String | StringPrototype => primitives::create_string(cx),
        Number | NumberPrototype => primitives::create_number(cx),
        Boolean | BooleanPrototype => primitives::create_boolean(cx),
        Symbol | SymbolPrototype => primitives::create_symbol(cx),
        Math => primitives::create_math(cx),
        Json => primitives::create_json(cx),
        Reflect => primitives::create_reflect(cx),
        Eval | IsNaN | IsFinite | ParseInt | ParseFloat => global::create(cx),
    }
}

// ----- helpers shared by the built-ins -----

/// Freezes `object` as `Object.freeze` does. False: it would not.
pub(crate) fn freeze(cx: &mut Cx<'_>, object: ObjRef) -> JsResult<bool> {
    object::set_integrity(cx, object, true)
}

/// Defines `@@toStringTag` (configurable only).
pub(crate) fn define_tag(cx: &mut Cx<'_>, target: ObjRef, tag: &str) {
    let value = cx.string(tag);
    cx.define_direct(
        target,
        WellKnown::ToStringTag.key(),
        value,
        crate::heap::shape::ATTR_CONFIGURABLE,
    );
}

/// `{ value, done }` (7.4.14 CreateIterResultObject).
pub(crate) fn iter_result(cx: &mut Cx<'_>, value: Value, done: bool) -> Value {
    let result = cx.new_object();
    let value_key = PropKey::Key(cx.agent.names.value);
    let done_key = PropKey::Key(cx.agent.names.done);
    cx.define_direct(result, value_key, value, crate::heap::shape::ATTR_DEFAULT);
    cx.define_direct(
        result,
        done_key,
        Value::boolean(done),
        crate::heap::shape::ATTR_DEFAULT,
    );
    Value::object(result)
}

/// The object `this` must be for a method of a wrapper type: the
/// primitive inside a wrapper of `kind`, if `this` is one.
pub(crate) fn wrapped(cx: &Cx<'_>, this: Value, kind: Kind) -> Option<Value> {
    let object = this.as_object()?;
    if cx.agent.heap.kind(object) == kind {
        Some(cx.agent.heap.slot(object, 0))
    } else {
        None
    }
}
