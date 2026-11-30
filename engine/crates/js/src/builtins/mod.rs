//! The built-in objects.
//!
//! Each group of intrinsics is made by one function when one of them is
//! first asked for (`create`); the global object only holds markers until
//! then. `%Object.prototype%` and `%Function.prototype%` exist from the
//! start, with their methods, which are themselves made when first read.
//!
//! Everything here is written against the native interface described in
//! `vm/native.rs`.

pub(crate) mod array;
mod array_async;
mod array_buffer;
mod atomics;
mod async_function;
mod async_generator;
mod bigint;
mod collections;
mod disposable;
pub(crate) use disposable::DisposeStep;
pub(crate) use json::parse_text as json_parse;
pub(crate) use object::{from_property_descriptor, to_property_descriptor};
pub(crate) mod date;
mod error;
mod function;
mod generator;
mod global;
pub(crate) mod intl;
mod iterator;
mod json;
mod math;
pub(crate) mod object;
mod primitives;
pub(crate) mod promise;
mod proxy;
pub(crate) mod regexp;
mod string;
pub(crate) mod temporal;
pub(crate) mod timezone;
mod typed_array;
mod weak_ref;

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
    ("BigInt", Intrinsic::BigInt),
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
    ("decodeURI", Intrinsic::DecodeUri),
    ("decodeURIComponent", Intrinsic::DecodeUriComponent),
    ("encodeURI", Intrinsic::EncodeUri),
    ("encodeURIComponent", Intrinsic::EncodeUriComponent),
    ("escape", Intrinsic::Escape),
    ("unescape", Intrinsic::Unescape),
    ("RegExp", Intrinsic::RegExp),
    ("Date", Intrinsic::Date),
    ("Map", Intrinsic::Map),
    ("Set", Intrinsic::Set),
    ("WeakMap", Intrinsic::WeakMap),
    ("WeakSet", Intrinsic::WeakSet),
    ("WeakRef", Intrinsic::WeakRef),
    ("FinalizationRegistry", Intrinsic::FinalizationRegistry),
    ("Proxy", Intrinsic::Proxy),
    ("Iterator", Intrinsic::Iterator),
    ("Promise", Intrinsic::Promise),
    ("AggregateError", Intrinsic::AggregateError),
    ("SuppressedError", Intrinsic::SuppressedError),
    ("DisposableStack", Intrinsic::DisposableStack),
    ("AsyncDisposableStack", Intrinsic::AsyncDisposableStack),
    ("ArrayBuffer", Intrinsic::ArrayBuffer),
    ("SharedArrayBuffer", Intrinsic::SharedArrayBuffer),
    ("DataView", Intrinsic::DataView),
    ("Atomics", Intrinsic::Atomics),
    ("Int8Array", Intrinsic::Int8Array),
    ("Uint8Array", Intrinsic::Uint8Array),
    ("Uint8ClampedArray", Intrinsic::Uint8ClampedArray),
    ("Int16Array", Intrinsic::Int16Array),
    ("Uint16Array", Intrinsic::Uint16Array),
    ("Int32Array", Intrinsic::Int32Array),
    ("Uint32Array", Intrinsic::Uint32Array),
    ("BigInt64Array", Intrinsic::BigInt64Array),
    ("BigUint64Array", Intrinsic::BigUint64Array),
    ("Float16Array", Intrinsic::Float16Array),
    ("Float32Array", Intrinsic::Float32Array),
    ("Float64Array", Intrinsic::Float64Array),
    ("Intl", Intrinsic::Intl),
    ("Temporal", Intrinsic::Temporal),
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
        Iterator | IteratorPrototype | WrapForValidIteratorPrototype | IteratorHelperPrototype => {
            iterator::create(cx);
        }
        ArrayIteratorPrototype | ArrayIteratorNext | StringIteratorPrototype => {
            array::create_iterators(cx);
        }
        String | StringPrototype => string::create(cx),
        Number | NumberPrototype => primitives::create_number(cx),
        BigInt | BigIntPrototype => bigint::create(cx),
        Boolean | BooleanPrototype => primitives::create_boolean(cx),
        Symbol | SymbolPrototype => primitives::create_symbol(cx),
        Math => math::create(cx),
        Json => json::create(cx),
        Reflect => primitives::create_reflect(cx),
        Eval | IsNaN | IsFinite | ParseInt | ParseFloat | DecodeUri | DecodeUriComponent
        | EncodeUri | EncodeUriComponent | Escape | Unescape => global::create(cx),
        RegExp | RegExpPrototype | RegExpStringIteratorPrototype => regexp::create(cx),
        Date | DatePrototype => date::create(cx),
        GeneratorFunction | GeneratorFunctionPrototype | GeneratorPrototype => {
            generator::create(cx);
        }
        Map | MapPrototype | MapIteratorPrototype => collections::create_map(cx),
        Set | SetPrototype | SetIteratorPrototype => collections::create_set(cx),
        WeakMap | WeakMapPrototype => collections::create_weak_map(cx),
        WeakSet | WeakSetPrototype => collections::create_weak_set(cx),
        WeakRef | WeakRefPrototype => weak_ref::create_weak_ref(cx),
        FinalizationRegistry | FinalizationRegistryPrototype => weak_ref::create_registry(cx),
        Proxy => proxy::create(cx),
        Promise | PromisePrototype => promise::create(cx),
        AggregateError | AggregateErrorPrototype => error::create_aggregate(cx),
        AsyncFunction | AsyncFunctionPrototype => async_function::create(cx),
        AsyncIteratorPrototype => async_function::create_async_iterator_prototype(cx),
        AsyncFromSyncIteratorPrototype => promise::create_async_from_sync_iterator(cx),
        AsyncGeneratorFunction | AsyncGeneratorFunctionPrototype | AsyncGeneratorPrototype => {
            async_generator::create(cx);
        }
        SuppressedError | SuppressedErrorPrototype => disposable::create_suppressed_error(cx),
        DisposableStack | DisposableStackPrototype => disposable::create_disposable_stack(cx),
        AsyncDisposableStack | AsyncDisposableStackPrototype => {
            disposable::create_async_disposable_stack(cx);
        }
        // Made by the first call of `Array.fromAsync` / `disposeAsync`,
        // which run script.
        ArrayFromAsyncBody | AsyncDisposeBody => {}
        ModuleNamespaceHandler => crate::vm::module::create_namespace_handler(cx),
        ArrayBuffer | ArrayBufferPrototype => array_buffer::create_array_buffer(cx),
        SharedArrayBuffer | SharedArrayBufferPrototype => {
            array_buffer::create_shared_array_buffer(cx);
        }
        DataView | DataViewPrototype => array_buffer::create_data_view(cx),
        Intl
        | IntlCollator
        | IntlCollatorPrototype
        | IntlNumberFormat
        | IntlNumberFormatPrototype
        | IntlDateTimeFormat
        | IntlDateTimeFormatPrototype
        | IntlPluralRules
        | IntlPluralRulesPrototype
        | IntlRelativeTimeFormat
        | IntlRelativeTimeFormatPrototype
        | IntlListFormat
        | IntlListFormatPrototype
        | IntlDisplayNames
        | IntlDisplayNamesPrototype
        | IntlSegmenter
        | IntlSegmenterPrototype
        | IntlSegmentsPrototype
        | IntlSegmentIteratorPrototype
        | IntlLocale
        | IntlLocalePrototype
        | IntlDurationFormat
        | IntlDurationFormatPrototype
        | IntlFallbackSymbol => intl::create(cx),
        Temporal
        | TemporalNow
        | TemporalDuration
        | TemporalDurationPrototype
        | TemporalInstant
        | TemporalInstantPrototype
        | TemporalPlainDate
        | TemporalPlainDatePrototype
        | TemporalPlainTime
        | TemporalPlainTimePrototype
        | TemporalPlainDateTime
        | TemporalPlainDateTimePrototype
        | TemporalPlainYearMonth
        | TemporalPlainYearMonthPrototype
        | TemporalPlainMonthDay
        | TemporalPlainMonthDayPrototype
        | TemporalZonedDateTime
        | TemporalZonedDateTimePrototype => temporal::create(cx),
        Atomics => atomics::create(cx),
        TypedArray | TypedArrayPrototype => typed_array::create_base(cx),
        Int8Array | Int8ArrayPrototype | Uint8Array | Uint8ArrayPrototype | Uint8ClampedArray
        | Uint8ClampedArrayPrototype | Int16Array | Int16ArrayPrototype | Uint16Array
        | Uint16ArrayPrototype | Int32Array | Int32ArrayPrototype | Uint32Array
        | Uint32ArrayPrototype | BigInt64Array | BigInt64ArrayPrototype | BigUint64Array
        | BigUint64ArrayPrototype | Float16Array | Float16ArrayPrototype | Float32Array
        | Float32ArrayPrototype | Float64Array | Float64ArrayPrototype => {
            if let Some(ty) = typed_array::type_of(id) {
                typed_array::create_concrete(cx, ty);
            }
        }
    }
}

// ----- helpers shared by the built-ins -----

/// 7.2.8 IsRegExp ( argument ).
pub(crate) fn is_regexp(cx: &mut Cx<'_>, value: Value) -> JsResult<bool> {
    let Some(object) = value.as_object() else {
        return Ok(false);
    };
    let matcher = cx.get(object, WellKnown::Match.key(), value)?;
    if !matcher.is_undefined() {
        return Ok(cx.to_boolean(matcher));
    }
    Ok(cx.agent.heap.kind(object) == Kind::RegExp)
}

/// 7.3.25 SpeciesConstructor ( O, defaultConstructor ).
pub(crate) fn species_constructor(
    cx: &mut Cx<'_>,
    object: ObjRef,
    default: Intrinsic,
) -> JsResult<Value> {
    let ctor_key = PropKey::Key(cx.agent.names.constructor);
    let c = cx.get_of(object, ctor_key)?;
    if c.is_undefined() {
        return Ok(Value::object(cx.intrinsic(default)));
    }
    let Some(c_obj) = c.as_object() else {
        return Err(cx.type_error("Object constructor is not an object"));
    };
    cx.root(c);
    let s = cx.get(c_obj, WellKnown::Species.key(), c)?;
    if s.is_nullish() {
        return Ok(Value::object(cx.intrinsic(default)));
    }
    if cx.is_constructor(s) {
        return Ok(s);
    }
    Err(cx.type_error("Species constructor is not a constructor"))
}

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

/// 10.1.17 SetterThatIgnoresPrototypeProperties: what the setter of an
/// accessor that stands for a data property of `home` does. An assignment
/// through an object that inherits from `home` gives that object its own
/// property; an assignment to `home` itself is refused.
pub(crate) fn setter_that_ignores_prototype_properties(
    cx: &mut Cx<'_>,
    this: Value,
    home: ObjRef,
    key: PropKey,
    value: Value,
) -> JsResult<()> {
    let Some(object) = this.as_object() else {
        return Err(cx.type_error("Setter called on a non-object"));
    };
    if object == home {
        let name = cx.key_display(key);
        return Err(cx.type_error(&format!("Cannot assign to read only property '{name}'")));
    }
    let kv = cx.key_value(key);
    cx.root(kv);
    if cx.get_own_property(object, key)?.is_none() {
        cx.create_data_property_or_throw(object, key, value)
    } else {
        cx.set_or_throw(object, key, value)
    }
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
