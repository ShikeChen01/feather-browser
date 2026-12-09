//! `%TypedArray%`, its prototype and the twelve typed array constructors
//! (ECMA-262 23.2), with the base64 and hex methods of `Uint8Array`.
//!
//! The element access and the exotic internal methods are in `vm::typed`;
//! everything here is written against them. An element is read with
//! `ta_get_index` (TypedArrayGetElement: undefined when the index is no
//! longer valid) and written with `ta_set_numeric` (TypedArraySetElement),
//! so a buffer detached or shrunk by a callback is handled the way the
//! specification says at every step.

use super::array_buffer::{copy_bytes, new_array_buffer, set_view};
use super::species_constructor;
use crate::heap::shape::ATTR_HIDDEN;
use crate::heap::{Kind, PropKey, WellKnown};
use crate::value::{ObjRef, Value};
use crate::vm::native::{Args, NativeSpec};
use crate::vm::typed::{ALL_TYPES, ElemType, Elem, Numeric, View, decode, encode, read_word, write_word};
use crate::vm::object::Prop;
use crate::vm::{Cx, Intrinsic, JsResult, Termination};
use std::cmp::Ordering;

static TA_CTOR: NativeSpec = NativeSpec::constructor("TypedArray", 0, abstract_construct);
static TA_STATICS: &[NativeSpec] = &[
    NativeSpec::function("from", 1, from),
    NativeSpec::function("of", 0, of),
];
static SPECIES: NativeSpec = NativeSpec::function("[Symbol.species]", 0, species);
static TA_PROTOTYPE: &[NativeSpec] = &[
    NativeSpec::function("at", 1, at),
    NativeSpec::function("copyWithin", 2, copy_within),
    NativeSpec::function("entries", 0, entries),
    NativeSpec::function("every", 1, every),
    NativeSpec::function("fill", 1, fill),
    NativeSpec::function("filter", 1, filter),
    NativeSpec::function("find", 1, find),
    NativeSpec::function("findIndex", 1, find_index),
    NativeSpec::function("findLast", 1, find_last),
    NativeSpec::function("findLastIndex", 1, find_last_index),
    NativeSpec::function("forEach", 1, for_each),
    NativeSpec::function("includes", 1, includes),
    NativeSpec::function("indexOf", 1, index_of),
    NativeSpec::function("join", 1, join),
    NativeSpec::function("keys", 0, keys),
    NativeSpec::function("lastIndexOf", 1, last_index_of),
    NativeSpec::function("map", 1, map),
    NativeSpec::function("reduce", 1, reduce),
    NativeSpec::function("reduceRight", 1, reduce_right),
    NativeSpec::function("reverse", 0, reverse),
    NativeSpec::function("set", 1, set),
    NativeSpec::function("slice", 2, slice),
    NativeSpec::function("some", 1, some),
    NativeSpec::function("sort", 1, sort),
    NativeSpec::function("subarray", 2, subarray),
    NativeSpec::function("toLocaleString", 0, to_locale_string),
    NativeSpec::function("toReversed", 0, to_reversed),
    NativeSpec::function("toSorted", 1, to_sorted),
    NativeSpec::function("with", 2, with),
];
static VALUES: NativeSpec = NativeSpec::function("values", 0, values);
static GET_BUFFER: NativeSpec = NativeSpec::function("buffer", 0, get_buffer);
static GET_BYTE_LENGTH: NativeSpec = NativeSpec::function("byteLength", 0, get_byte_length);
static GET_BYTE_OFFSET: NativeSpec = NativeSpec::function("byteOffset", 0, get_byte_offset);
static GET_LENGTH: NativeSpec = NativeSpec::function("length", 0, get_length);
static GET_TAG: NativeSpec = NativeSpec::function("[Symbol.toStringTag]", 0, get_tag);

static U8_STATICS: &[NativeSpec] = &[
    NativeSpec::function("fromBase64", 1, from_base64),
    NativeSpec::function("fromHex", 1, from_hex),
];
static U8_PROTOTYPE: &[NativeSpec] = &[
    NativeSpec::function("setFromBase64", 1, set_from_base64),
    NativeSpec::function("setFromHex", 1, set_from_hex),
    NativeSpec::function("toBase64", 0, to_base64),
    NativeSpec::function("toHex", 0, to_hex),
];

macro_rules! constructors {
    ($($f:ident $ty:ident $name:literal;)*) => {
        $(
            fn $f(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
                construct(cx, args, ElemType::$ty)
            }
        )*
        fn constructor_spec(ty: ElemType) -> &'static NativeSpec {
            match ty {
                $(ElemType::$ty => {
                    static SPEC: NativeSpec = NativeSpec::constructor($name, 3, $f);
                    &SPEC
                })*
            }
        }
    };
}

constructors! {
    construct_int8 Int8 "Int8Array";
    construct_uint8 Uint8 "Uint8Array";
    construct_uint8c Uint8C "Uint8ClampedArray";
    construct_int16 Int16 "Int16Array";
    construct_uint16 Uint16 "Uint16Array";
    construct_int32 Int32 "Int32Array";
    construct_uint32 Uint32 "Uint32Array";
    construct_bigint64 BigInt64 "BigInt64Array";
    construct_biguint64 BigUint64 "BigUint64Array";
    construct_float16 Float16 "Float16Array";
    construct_float32 Float32 "Float32Array";
    construct_float64 Float64 "Float64Array";
}

/// Makes `%TypedArray%` and `%TypedArray.prototype%`.
pub(super) fn create_base(cx: &mut Cx<'_>) {
    let proto = cx.new_object();
    cx.set_intrinsic(Intrinsic::TypedArrayPrototype, proto);
    let constructor = cx.make_constructor(&TA_CTOR, proto);
    cx.set_intrinsic(Intrinsic::TypedArray, constructor);
    cx.define_functions(constructor, TA_STATICS);
    cx.define_accessor(constructor, WellKnown::Species.key(), Some(&SPECIES), None);

    cx.define_functions(proto, TA_PROTOTYPE);
    for spec in [&GET_BUFFER, &GET_BYTE_LENGTH, &GET_BYTE_OFFSET, &GET_LENGTH] {
        let key = cx.key(spec.name);
        cx.define_accessor(proto, key, Some(spec), None);
    }
    let tag = cx.native_function_with(&GET_TAG, "get [Symbol.toStringTag]", &[]);
    cx.define_accessor_direct(
        proto,
        WellKnown::ToStringTag.key(),
        Value::object(tag),
        Value::UNDEFINED,
        crate::heap::shape::ATTR_CONFIGURABLE,
    );
    let values = cx.native_function(&VALUES);
    cx.define_value(proto, "values", Value::object(values), ATTR_HIDDEN);
    cx.define_direct(proto, WellKnown::Iterator.key(), Value::object(values), ATTR_HIDDEN);
    // 23.2.3.32: the same function object as Array.prototype.toString.
    let array_proto = cx.intrinsic(Intrinsic::ArrayPrototype);
    let to_string_key = PropKey::Key(cx.agent.names.to_string);
    let to_string = match cx.get_own_property_ordinary(array_proto, to_string_key) {
        Some(crate::vm::object::Prop::Data { value, .. }) => value,
        _ => Value::UNDEFINED,
    };
    cx.define_direct(proto, to_string_key, to_string, ATTR_HIDDEN);
}

/// Makes one of the typed array constructors and its prototype.
pub(super) fn create_concrete(cx: &mut Cx<'_>, ty: ElemType) {
    let base = cx.intrinsic(Intrinsic::TypedArray);
    let base_proto = cx.intrinsic(Intrinsic::TypedArrayPrototype);
    let proto = cx.new_object_with_proto(Value::object(base_proto));
    cx.set_intrinsic(ty.prototype(), proto);
    let constructor = cx.make_constructor(constructor_spec(ty), proto);
    let heap = &mut cx.agent.heap;
    let ci = heap.idx(constructor);
    heap.set_prototype(ci, Value::object(base));
    cx.set_intrinsic(ty.constructor(), constructor);
    let size = Value::int(ty.size() as i32);
    cx.define_value(constructor, "BYTES_PER_ELEMENT", size, 0);
    cx.define_value(proto, "BYTES_PER_ELEMENT", size, 0);
    if ty == ElemType::Uint8 {
        cx.define_functions(constructor, U8_STATICS);
        cx.define_functions(proto, U8_PROTOTYPE);
    }
}

fn species(_cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    Ok(this)
}

fn abstract_construct(cx: &mut Cx<'_>, _this: Value, _args: Args) -> JsResult<Value> {
    Err(cx.type_error("Abstract class TypedArray not directly constructable"))
}

// ===== abstract operations =====

#[cold]
fn out_of_memory(cx: &mut Cx<'_>) -> crate::vm::Thrown {
    cx.terminate(Termination::OutOfMemory)
}

/// The typed array `value` is, with its parts.
fn as_ta(cx: &Cx<'_>, value: Value) -> Option<(ObjRef, View)> {
    let o = value.as_object()?;
    Some((o, cx.ta_parts(o)?))
}

/// 23.2.4.4 ValidateTypedArray: the typed array, its parts and length.
fn validate(cx: &mut Cx<'_>, this: Value, method: &str) -> JsResult<(ObjRef, View, usize)> {
    let Some((o, v)) = as_ta(cx, this) else {
        return Err(cx.type_error(&format!(
            "Method %TypedArray%.prototype.{method} called on incompatible receiver"
        )));
    };
    match cx.view_elements(&v) {
        Some(len) => Ok((o, v, len)),
        None => Err(cx.type_error(&format!(
            "Method %TypedArray%.prototype.{method} called on a detached or out-of-bounds typed array"
        ))),
    }
}

/// A new typed array record of `ty` with prototype `proto`, viewing
/// nothing yet.
fn new_record(cx: &mut Cx<'_>, ty: ElemType, proto: ObjRef) -> ObjRef {
    let shape = cx.agent.heap.shapes.root(Value::object(proto), 4);
    let o = cx.agent.heap.alloc_object(Kind::TypedArray, shape, 4);
    let heap = &mut cx.agent.heap;
    heap.set_slot(o, 1, Value::raw(ty as u32));
    heap.set_slot(o, 2, Value::int(0));
    heap.set_slot(o, 3, Value::int(0));
    o
}

/// A `Uint8Array` of the current realm over all `len` bytes of `buffer`
/// (`Cx::new_uint8_array_from`).
pub(crate) fn uint8_array_over(cx: &mut Cx<'_>, buffer: ObjRef, len: usize) -> ObjRef {
    let proto = cx.intrinsic(ElemType::Uint8.prototype());
    let o = new_record(cx, ElemType::Uint8, proto);
    set_view(
        cx,
        o,
        &View {
            buffer,
            ty: ElemType::Uint8,
            offset: 0,
            length: len,
            tracking: false,
        },
    );
    o
}

/// 23.2.5.1.6 AllocateTypedArrayBuffer: a fresh buffer of `len` elements
/// for the record `o`.
fn allocate_buffer_for(cx: &mut Cx<'_>, o: ObjRef, ty: ElemType, len: u64) -> JsResult<()> {
    let Some(bytes) = len.checked_mul(ty.size() as u64) else {
        return Err(cx.range_error("Invalid typed array length"));
    };
    let buffer = new_array_buffer(cx, bytes)?;
    set_view(
        cx,
        o,
        &View {
            buffer,
            ty,
            offset: 0,
            length: len as usize,
            tracking: false,
        },
    );
    Ok(())
}

/// 23.2.5.1.1 AllocateTypedArray with a length.
fn allocate(cx: &mut Cx<'_>, ty: ElemType, new_target: Value, len: u64) -> JsResult<ObjRef> {
    let proto = cx.prototype_from_constructor(new_target, ty.prototype())?;
    let o = new_record(cx, ty, proto);
    cx.root(Value::object(o));
    allocate_buffer_for(cx, o, ty, len)?;
    Ok(o)
}

/// A typed array of `ty` and `len` elements in the current realm.
fn create_plain(cx: &mut Cx<'_>, ty: ElemType, len: u64) -> JsResult<ObjRef> {
    let proto = cx.intrinsic(ty.prototype());
    let o = new_record(cx, ty, proto);
    cx.root(Value::object(o));
    allocate_buffer_for(cx, o, ty, len)?;
    Ok(o)
}

/// 23.2.5.1 TypedArray ( ...args ).
fn construct(cx: &mut Cx<'_>, args: Args, ty: ElemType) -> JsResult<Value> {
    if !args.is_construct() {
        return Err(cx.type_error(&format!("Constructor {} requires 'new'", ty.name())));
    }
    let first = args.get(cx, 0);
    let Some(first_obj) = first.as_object() else {
        let len = cx.to_index(first)?;
        return Ok(Value::object(allocate(cx, ty, args.new_target, len)?));
    };
    let proto = cx.prototype_from_constructor(args.new_target, ty.prototype())?;
    let o = new_record(cx, ty, proto);
    cx.root(Value::object(o));
    match cx.agent.heap.kind(first_obj) {
        Kind::TypedArray => init_from_typed_array(cx, o, ty, first_obj)?,
        Kind::ArrayBuffer => {
            let (offset, length) = (args.get(cx, 1), args.get(cx, 2));
            init_from_buffer(cx, o, ty, first_obj, offset, length)?;
        }
        _ => {
            let method = cx.get_method(first, WellKnown::Iterator.key())?;
            if method.is_undefined() {
                init_from_array_like(cx, o, ty, first_obj)?;
            } else {
                let list = iterator_to_list(cx, first, method)?;
                let values = cx.list_values(Value::object(list));
                allocate_buffer_for(cx, o, ty, values.len() as u64)?;
                for (k, value) in values.into_iter().enumerate() {
                    cx.ta_set_numeric(o, k as f64, value)?;
                }
            }
        }
    }
    Ok(Value::object(o))
}

/// IteratorToList(GetIteratorFromMethod(value, method)), in a list the
/// caller's roots keep alive.
fn iterator_to_list(cx: &mut Cx<'_>, value: Value, method: Value) -> JsResult<ObjRef> {
    if let Some(values) = plain_array_values(cx, value, method) {
        // The values stay reachable through the array while the list is
        // made.
        return Ok(cx.new_list(&values));
    }
    let list = cx.new_list(&[]);
    cx.root(Value::object(list));
    let record = cx.get_iterator_from_method(value, method)?;
    cx.root(record);
    loop {
        let mark = cx.roots_mark();
        let step = cx.iterator_step(record)?;
        let Some(item) = step else {
            cx.reset_roots(mark);
            break;
        };
        cx.list_push_value(Value::object(list), item)?;
        cx.reset_roots(mark);
    }
    Ok(list)
}

/// The elements of `value` when iterating it with `method` cannot be
/// observed: a dense array without holes of numbers and BigInts only,
/// iterated with the original `Array.prototype.values` and
/// `%ArrayIteratorPrototype%.next`. Saves an iterator result object per
/// element (`new Uint8Array([1, 2, 3])` is common in pages).
fn plain_array_values(cx: &mut Cx<'_>, value: Value, method: Value) -> Option<Vec<Value>> {
    let array = value.as_object()?;
    if cx.agent.heap.kind(array) != Kind::Array
        || method != Value::object(cx.intrinsic(Intrinsic::ArrayProtoValues))
    {
        return None;
    }
    let proto = cx.intrinsic(Intrinsic::ArrayIteratorPrototype);
    let next = cx.intrinsic(Intrinsic::ArrayIteratorNext);
    let next_key = PropKey::Key(cx.agent.names.next);
    match cx.get_own_property_ordinary(proto, next_key) {
        Some(Prop::Data { value, .. }) if value == Value::object(next) => {}
        _ => return None,
    }
    let heap = &cx.agent.heap;
    let i = heap.idx(array);
    let dense = heap.dense(i);
    if heap.array_len(i) as usize != dense.len()
        || !dense.iter().all(|v| v.is_number() || v.as_bigint().is_some())
    {
        return None;
    }
    let mut values = Vec::new();
    values.try_reserve_exact(dense.len()).ok()?;
    values.extend_from_slice(dense);
    Some(values)
}

/// 23.2.5.1.2 InitializeTypedArrayFromTypedArray.
fn init_from_typed_array(cx: &mut Cx<'_>, o: ObjRef, ty: ElemType, src: ObjRef) -> JsResult<()> {
    let Some(sv) = cx.ta_parts(src) else {
        return Err(cx.type_error("Not a typed array"));
    };
    let Some(len) = cx.view_elements(&sv) else {
        return Err(cx.type_error("Cannot construct from a detached or out-of-bounds typed array"));
    };
    let Some(byte_len) = len.checked_mul(ty.size()) else {
        return Err(cx.range_error("Invalid typed array length"));
    };
    let data = new_array_buffer(cx, byte_len as u64)?;
    if ty != sv.ty {
        if ty.is_bigint() != sv.ty.is_bigint() {
            return Err(cx.type_error("Cannot mix BigInt and other types"));
        }
        let words = read_elements(cx, &sv, 0, len);
        let heap = &mut cx.agent.heap;
        if let Some(id) = heap.buffer_id(data)
            && let Some(b) = heap.buffer_mut(id)
        {
            for (k, w) in words.into_iter().enumerate() {
                let n = convert_elem(decode(sv.ty, w));
                write_word(&mut b.bytes, k * ty.size(), ty.size(), encode(ty, n), true);
            }
        }
    } else {
        copy_bytes(cx, sv.buffer, sv.offset, data, 0, byte_len);
    }
    set_view(
        cx,
        o,
        &View {
            buffer: data,
            ty,
            offset: 0,
            length: len,
            tracking: false,
        },
    );
    Ok(())
}

/// The words of elements `start..start + count` of a view.
fn read_elements(cx: &Cx<'_>, v: &View, start: usize, count: usize) -> Vec<u64> {
    let size = v.ty.size();
    let Some(data) = cx.agent.heap.buffer_of(v.buffer) else {
        return Vec::new();
    };
    (start..start + count)
        .map(|k| read_word(&data.bytes, v.offset + k * size, size, true).unwrap_or(0))
        .collect()
}

/// An element read as a value to store in another element.
fn convert_elem(e: Elem) -> Numeric {
    match e {
        Elem::Num(n) => Numeric::Num(n),
        Elem::I64(i) => Numeric::Big(i as u64),
        Elem::U64(u) => Numeric::Big(u),
    }
}

/// 23.2.5.1.3 InitializeTypedArrayFromArrayBuffer.
fn init_from_buffer(
    cx: &mut Cx<'_>,
    o: ObjRef,
    ty: ElemType,
    buffer: ObjRef,
    byte_offset: Value,
    length: Value,
) -> JsResult<()> {
    let size = ty.size() as u64;
    let offset = cx.to_index(byte_offset)?;
    if offset % size != 0 {
        return Err(cx.range_error(&format!(
            "Start offset of {} should be a multiple of {size}",
            ty.name()
        )));
    }
    let fixed = cx.agent.heap.buffer_of(buffer).is_none_or(|b| b.max.is_none());
    let new_length = if length.is_undefined() {
        None
    } else {
        Some(cx.to_index(length)?)
    };
    let Some(buffer_len) = cx.buffer_len(buffer) else {
        return Err(cx.type_error("Cannot construct a typed array on a detached ArrayBuffer"));
    };
    let buffer_len = buffer_len as u64;
    let view = match new_length {
        None if !fixed => {
            if offset > buffer_len {
                return Err(cx.range_error("Start offset is outside the bounds of the buffer"));
            }
            View {
                buffer,
                ty,
                offset: offset as usize,
                length: 0,
                tracking: true,
            }
        }
        None => {
            if !buffer_len.is_multiple_of(size) {
                return Err(cx.range_error(&format!(
                    "Byte length of {} should be a multiple of {size}",
                    ty.name()
                )));
            }
            if offset > buffer_len {
                return Err(cx.range_error("Start offset is outside the bounds of the buffer"));
            }
            View {
                buffer,
                ty,
                offset: offset as usize,
                length: ((buffer_len - offset) / size) as usize,
                tracking: false,
            }
        }
        Some(n) => {
            let fits = n
                .checked_mul(size)
                .and_then(|b| b.checked_add(offset))
                .is_some_and(|end| end <= buffer_len);
            if !fits {
                return Err(cx.range_error("Invalid typed array length"));
            }
            View {
                buffer,
                ty,
                offset: offset as usize,
                length: n as usize,
                tracking: false,
            }
        }
    };
    set_view(cx, o, &view);
    Ok(())
}

/// 23.2.5.1.5 InitializeTypedArrayFromArrayLike.
fn init_from_array_like(cx: &mut Cx<'_>, o: ObjRef, ty: ElemType, src: ObjRef) -> JsResult<()> {
    let len = cx.length_of(src)?;
    allocate_buffer_for(cx, o, ty, len)?;
    for k in 0..len {
        let key = cx.index_key(k);
        let value = cx.get(src, key, Value::object(src))?;
        cx.ta_set_numeric(o, k as f64, value)?;
    }
    Ok(())
}

/// 23.2.4.2 TypedArrayCreateFromConstructor.
fn create_from_constructor(cx: &mut Cx<'_>, constructor: Value, args: &[Value]) -> JsResult<ObjRef> {
    let new = cx.construct(constructor, args, constructor)?;
    let Some((o, v)) = as_ta(cx, new) else {
        return Err(cx.type_error("The constructor did not make a typed array"));
    };
    let Some(len) = cx.view_elements(&v) else {
        return Err(cx.type_error("The constructor made a detached or out-of-bounds typed array"));
    };
    if let [n] = args
        && let Some(n) = n.as_number()
        && (len as f64) < n
    {
        return Err(cx.type_error("The constructor made a typed array that is too short"));
    }
    Ok(o)
}

/// 23.2.4.1 TypedArraySpeciesCreate.
fn species_create(cx: &mut Cx<'_>, exemplar: ObjRef, args: &[Value]) -> JsResult<ObjRef> {
    let ty = cx.ta_parts(exemplar).map_or(ElemType::Uint8, |v| v.ty);
    let constructor = species_constructor(cx, exemplar, ty.constructor())?;
    let result = create_from_constructor(cx, constructor, args)?;
    let rty = cx.ta_parts(result).map_or(ElemType::Uint8, |v| v.ty);
    if rty.is_bigint() != ty.is_bigint() {
        return Err(cx.type_error("The species constructor made a typed array of another content type"));
    }
    Ok(result)
}

/// 23.2.4.3 TypedArrayCreateSameType.
fn create_same_type(cx: &mut Cx<'_>, exemplar: ObjRef, len: usize) -> JsResult<ObjRef> {
    let ty = cx.ta_parts(exemplar).map_or(ElemType::Uint8, |v| v.ty);
    let constructor = cx.intrinsic(ty.constructor());
    create_from_constructor(cx, Value::object(constructor), &[Value::from_usize(len)])
}

fn callback(cx: &mut Cx<'_>, args: Args, method: &str) -> JsResult<Value> {
    let f = args.get(cx, 0);
    if !cx.is_callable(f) {
        return Err(cx.type_error(&format!(
            "%TypedArray%.prototype.{method}: callback is not a function"
        )));
    }
    Ok(f)
}

/// The relative index argument `value`, clamped to `0..=len`.
fn relative(cx: &mut Cx<'_>, value: Value, len: usize, default: usize) -> JsResult<usize> {
    Ok(cx.to_relative_index(value, len as u64, default as u64)? as usize)
}

// ===== %TypedArray% =====

/// 23.2.2.1 %TypedArray%.from.
fn from(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    if !cx.is_constructor(this) {
        return Err(cx.type_error("TypedArray.from: this is not a constructor"));
    }
    let (source, mapfn, this_arg) = (args.get(cx, 0), args.get(cx, 1), args.get(cx, 2));
    let mapping = !mapfn.is_undefined();
    if mapping && !cx.is_callable(mapfn) {
        return Err(cx.type_error("TypedArray.from: the map function is not a function"));
    }
    let method = cx.get_method(source, WellKnown::Iterator.key())?;
    if !method.is_undefined() {
        let list = iterator_to_list(cx, source, method)?;
        let values = cx.list_values(Value::object(list));
        let target = create_from_constructor(cx, this, &[Value::from_usize(values.len())])?;
        cx.root(Value::object(target));
        for (k, value) in values.into_iter().enumerate() {
            let mapped = if mapping {
                cx.call(mapfn, this_arg, &[value, Value::from_usize(k)])?
            } else {
                value
            };
            cx.ta_set_numeric(target, k as f64, mapped)?;
        }
        return Ok(Value::object(target));
    }
    let array_like = cx.to_object(source)?;
    cx.root(Value::object(array_like));
    let len = cx.length_of(array_like)?;
    let target = create_from_constructor(cx, this, &[Value::number(len as f64)])?;
    cx.root(Value::object(target));
    for k in 0..len {
        let key = cx.index_key(k);
        let value = cx.get(array_like, key, Value::object(array_like))?;
        let mapped = if mapping {
            let mark = cx.roots_mark();
            cx.root(value);
            let m = cx.call(mapfn, this_arg, &[value, Value::number(k as f64)])?;
            cx.reset_roots(mark);
            m
        } else {
            value
        };
        cx.ta_set_numeric(target, k as f64, mapped)?;
    }
    Ok(Value::object(target))
}

/// 23.2.2.2 %TypedArray%.of.
fn of(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    if !cx.is_constructor(this) {
        return Err(cx.type_error("TypedArray.of: this is not a constructor"));
    }
    let len = args.len();
    let target = create_from_constructor(cx, this, &[Value::from_usize(len)])?;
    cx.root(Value::object(target));
    for k in 0..len {
        let value = args.get(cx, k);
        cx.ta_set_numeric(target, k as f64, value)?;
    }
    Ok(Value::object(target))
}

// ===== accessors =====

fn this_ta(cx: &mut Cx<'_>, this: Value, what: &str) -> JsResult<(ObjRef, View)> {
    match as_ta(cx, this) {
        Some(found) => Ok(found),
        None => Err(cx.type_error(&format!(
            "Method get %TypedArray%.prototype.{what} called on incompatible receiver"
        ))),
    }
}

fn get_buffer(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let (_, v) = this_ta(cx, this, "buffer")?;
    Ok(Value::object(v.buffer))
}

fn get_byte_length(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let (_, v) = this_ta(cx, this, "byteLength")?;
    let len = cx.view_elements(&v).unwrap_or(0);
    Ok(Value::from_usize(len * v.ty.size()))
}

fn get_byte_offset(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let (_, v) = this_ta(cx, this, "byteOffset")?;
    if cx.view_elements(&v).is_none() {
        return Ok(Value::int(0));
    }
    Ok(Value::from_usize(v.offset))
}

fn get_length(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let (_, v) = this_ta(cx, this, "length")?;
    Ok(Value::from_usize(cx.view_elements(&v).unwrap_or(0)))
}

fn get_tag(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    match as_ta(cx, this) {
        Some((_, v)) => Ok(cx.string(v.ty.name())),
        None => Ok(Value::UNDEFINED),
    }
}

// ===== methods =====

/// 23.2.3.1 %TypedArray%.prototype.at.
fn at(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let (o, _, len) = validate(cx, this, "at")?;
    let relative = cx.to_integer_or_infinity(args.get(cx, 0))?;
    let k = if relative >= 0.0 {
        relative
    } else {
        len as f64 + relative
    };
    if k < 0.0 || k >= len as f64 {
        return Ok(Value::UNDEFINED);
    }
    Ok(cx.ta_get_index(o, k as usize))
}

/// 23.2.3.6 %TypedArray%.prototype.copyWithin.
fn copy_within(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let (o, _, len) = validate(cx, this, "copyWithin")?;
    let target = relative(cx, args.get(cx, 0), len, 0)?;
    let start = relative(cx, args.get(cx, 1), len, 0)?;
    let end = relative(cx, args.get(cx, 2), len, len)?;
    let count = end.saturating_sub(start).min(len - target.min(len));
    if count > 0 {
        let Some(v) = cx.ta_parts(o) else {
            return Ok(this);
        };
        let Some(len) = cx.view_elements(&v) else {
            return Err(cx.type_error("The typed array is detached or out of bounds"));
        };
        let size = v.ty.size();
        let limit = len * size + v.offset;
        let to = target * size + v.offset;
        let from = start * size + v.offset;
        // Bytes past the (possibly shrunk) end are not copied (23.2.3.6
        // step 17: the count is cut to what fits before either index
        // reaches the limit); `copy_within` handles the overlap.
        let n = (count * size)
            .min(limit.saturating_sub(from))
            .min(limit.saturating_sub(to));
        let heap = &mut cx.agent.heap;
        if let Some(id) = heap.buffer_id(v.buffer)
            && let Some(b) = heap.buffer_mut(id)
            && n > 0
            && from + n <= b.bytes.len()
            && to + n <= b.bytes.len()
        {
            b.bytes.copy_within(from..from + n, to);
        }
    }
    Ok(this)
}

fn create_iterator(cx: &mut Cx<'_>, this: Value, kind: i32, method: &str) -> JsResult<Value> {
    let (o, _, _) = validate(cx, this, method)?;
    let proto = cx.intrinsic(Intrinsic::ArrayIteratorPrototype);
    let iterator = cx.new_object_of(Kind::ArrayIterator, Value::object(proto), 3);
    let heap = &mut cx.agent.heap;
    heap.set_slot(iterator, 0, Value::object(o));
    heap.set_slot(iterator, 1, Value::int(0));
    heap.set_slot(iterator, 2, Value::int(kind));
    Ok(Value::object(iterator))
}

fn keys(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    create_iterator(cx, this, 0, "keys")
}

fn values(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    create_iterator(cx, this, 1, "values")
}

fn entries(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    create_iterator(cx, this, 2, "entries")
}

#[derive(Clone, Copy, PartialEq, Eq)]
#[allow(clippy::enum_variant_names)]
enum Each {
    Every,
    Some,
    ForEach,
    Find,
    FindIndex,
    FindLast,
    FindLastIndex,
}

/// The methods that call a predicate for each element in turn.
fn each(cx: &mut Cx<'_>, this: Value, args: Args, mode: Each, method: &str) -> JsResult<Value> {
    let (o, _, len) = validate(cx, this, method)?;
    let f = callback(cx, args, method)?;
    let this_arg = args.get(cx, 1);
    let backwards = matches!(mode, Each::FindLast | Each::FindLastIndex);
    for step in 0..len {
        let k = if backwards { len - 1 - step } else { step };
        let value = cx.ta_get_index(o, k);
        let mark = cx.roots_mark();
        cx.root(value);
        let result = cx.call(f, this_arg, &[value, Value::from_usize(k), Value::object(o)])?;
        cx.reset_roots(mark);
        let truthy = cx.to_boolean(result);
        match mode {
            Each::Every if !truthy => return Ok(Value::FALSE),
            Each::Some if truthy => return Ok(Value::TRUE),
            Each::Find | Each::FindLast if truthy => return Ok(value),
            Each::FindIndex | Each::FindLastIndex if truthy => return Ok(Value::from_usize(k)),
            _ => {}
        }
    }
    Ok(match mode {
        Each::Every => Value::TRUE,
        Each::Some => Value::FALSE,
        Each::ForEach | Each::Find | Each::FindLast => Value::UNDEFINED,
        Each::FindIndex | Each::FindLastIndex => Value::int(-1),
    })
}

fn every(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    each(cx, this, args, Each::Every, "every")
}

fn some(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    each(cx, this, args, Each::Some, "some")
}

fn for_each(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    each(cx, this, args, Each::ForEach, "forEach")
}

fn find(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    each(cx, this, args, Each::Find, "find")
}

fn find_index(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    each(cx, this, args, Each::FindIndex, "findIndex")
}

fn find_last(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    each(cx, this, args, Each::FindLast, "findLast")
}

fn find_last_index(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    each(cx, this, args, Each::FindLastIndex, "findLastIndex")
}

/// 23.2.3.9 %TypedArray%.prototype.fill.
fn fill(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let (o, v, len) = validate(cx, this, "fill")?;
    let n = cx.numeric_for(v.ty, args.get(cx, 0))?;
    let start = relative(cx, args.get(cx, 1), len, 0)?;
    let end = relative(cx, args.get(cx, 2), len, len)?;
    let Some(len) = cx.ta_length(o) else {
        return Err(cx.type_error("The typed array is detached or out of bounds"));
    };
    let end = end.min(len);
    let size = v.ty.size();
    let w = encode(v.ty, n);
    let heap = &mut cx.agent.heap;
    if let Some(id) = heap.buffer_id(v.buffer)
        && let Some(b) = heap.buffer_mut(id)
    {
        for k in start..end {
            write_word(&mut b.bytes, v.offset + k * size, size, w, true);
        }
    }
    Ok(this)
}

/// 23.2.3.10 %TypedArray%.prototype.filter.
fn filter(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let (o, _, len) = validate(cx, this, "filter")?;
    let f = callback(cx, args, "filter")?;
    let this_arg = args.get(cx, 1);
    let kept = cx.new_list(&[]);
    cx.root(Value::object(kept));
    for k in 0..len {
        let value = cx.ta_get_index(o, k);
        let mark = cx.roots_mark();
        cx.root(value);
        let selected = cx.call(f, this_arg, &[value, Value::from_usize(k), Value::object(o)])?;
        if cx.to_boolean(selected) {
            cx.list_push_value(Value::object(kept), value)?;
        }
        cx.reset_roots(mark);
    }
    let values = cx.list_values(Value::object(kept));
    let a = species_create(cx, o, &[Value::from_usize(values.len())])?;
    cx.root(Value::object(a));
    for (n, value) in values.into_iter().enumerate() {
        cx.ta_set_numeric(a, n as f64, value)?;
    }
    Ok(Value::object(a))
}

/// The start of a search: `fromIndex` as `includes` and `indexOf` read it,
/// `None` when nothing can be found.
fn search_start(cx: &mut Cx<'_>, from_index: Value, len: usize) -> JsResult<Option<usize>> {
    let n = cx.to_integer_or_infinity(from_index)?;
    if n == f64::INFINITY {
        return Ok(None);
    }
    let k = if n >= 0.0 {
        n
    } else {
        (len as f64 + n).max(0.0)
    };
    Ok(Some(k.min(len as f64) as usize))
}

/// 23.2.3.16 %TypedArray%.prototype.includes.
fn includes(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let (o, _, len) = validate(cx, this, "includes")?;
    if len == 0 {
        return Ok(Value::FALSE);
    }
    let Some(start) = search_start(cx, args.get(cx, 1), len)? else {
        return Ok(Value::FALSE);
    };
    let target = args.get(cx, 0);
    for k in start..len {
        let element = cx.ta_get_index(o, k);
        if cx.same_value_zero(element, target) {
            return Ok(Value::TRUE);
        }
    }
    Ok(Value::FALSE)
}

/// 23.2.3.17 %TypedArray%.prototype.indexOf.
fn index_of(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let (o, _, len) = validate(cx, this, "indexOf")?;
    if len == 0 {
        return Ok(Value::int(-1));
    }
    let Some(start) = search_start(cx, args.get(cx, 1), len)? else {
        return Ok(Value::int(-1));
    };
    let target = args.get(cx, 0);
    if !target.is_number() && !target.is_bigint() {
        return Ok(Value::int(-1));
    }
    for k in start..len {
        if !cx.ta_valid_index(o, k as f64) {
            continue;
        }
        let element = cx.ta_get_index(o, k);
        if cx.strict_equals(element, target) {
            return Ok(Value::from_usize(k));
        }
    }
    Ok(Value::int(-1))
}

/// 23.2.3.20 %TypedArray%.prototype.lastIndexOf.
fn last_index_of(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let (o, _, len) = validate(cx, this, "lastIndexOf")?;
    if len == 0 {
        return Ok(Value::int(-1));
    }
    let n = if args.len() > 1 {
        cx.to_integer_or_infinity(args.get(cx, 1))?
    } else {
        len as f64 - 1.0
    };
    if n == f64::NEG_INFINITY {
        return Ok(Value::int(-1));
    }
    let k = if n >= 0.0 {
        n.min(len as f64 - 1.0)
    } else {
        len as f64 + n
    };
    if k < 0.0 {
        return Ok(Value::int(-1));
    }
    let target = args.get(cx, 0);
    if !target.is_number() && !target.is_bigint() {
        return Ok(Value::int(-1));
    }
    let mut k = k as usize;
    loop {
        if cx.ta_valid_index(o, k as f64) {
            let element = cx.ta_get_index(o, k);
            if cx.strict_equals(element, target) {
                return Ok(Value::from_usize(k));
            }
        }
        if k == 0 {
            return Ok(Value::int(-1));
        }
        k -= 1;
    }
}

/// 23.2.3.18 %TypedArray%.prototype.join.
fn join(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let (o, _, len) = validate(cx, this, "join")?;
    let separator = args.get(cx, 0);
    let separator: Vec<u16> = if separator.is_undefined() {
        vec![u16::from(b',')]
    } else {
        let s = cx.to_string(separator)?;
        cx.string_units(s)
    };
    let limit = cx.agent.limits.max_string_length as usize;
    let mut out: Vec<u16> = Vec::new();
    for k in 0..len {
        cx.tick()?;
        if k > 0 {
            out.extend_from_slice(&separator);
        }
        let element = cx.ta_get_index(o, k);
        if !element.is_undefined() {
            let s = cx.to_string(element)?;
            out.extend(cx.string_units(s));
        }
        if out.len() > limit {
            return Err(cx.range_error("Invalid string length"));
        }
    }
    Ok(cx.string_from_units(&out))
}

/// 23.2.3.21 %TypedArray%.prototype.map.
fn map(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let (o, _, len) = validate(cx, this, "map")?;
    let f = callback(cx, args, "map")?;
    let this_arg = args.get(cx, 1);
    let a = species_create(cx, o, &[Value::from_usize(len)])?;
    cx.root(Value::object(a));
    for k in 0..len {
        let value = cx.ta_get_index(o, k);
        let mark = cx.roots_mark();
        cx.root(value);
        let mapped = cx.call(f, this_arg, &[value, Value::from_usize(k), Value::object(o)])?;
        cx.root(mapped);
        cx.set_or_throw(a, PropKey::Index(k as u32), mapped)?;
        cx.reset_roots(mark);
    }
    Ok(Value::object(a))
}

fn reduce_impl(cx: &mut Cx<'_>, this: Value, args: Args, right: bool) -> JsResult<Value> {
    let method = if right { "reduceRight" } else { "reduce" };
    let (o, _, len) = validate(cx, this, method)?;
    let f = callback(cx, args, method)?;
    let mut step = 0usize;
    let index = |step: usize| if right { len - 1 - step } else { step };
    let mut accumulator = if args.len() > 1 {
        args.get(cx, 1)
    } else {
        if len == 0 {
            return Err(cx.type_error("Reduce of empty array with no initial value"));
        }
        step = 1;
        cx.ta_get_index(o, index(0))
    };
    let mark = cx.roots_mark();
    while step < len {
        let k = index(step);
        let value = cx.ta_get_index(o, k);
        cx.root(accumulator);
        cx.root(value);
        accumulator = cx.call(
            f,
            Value::UNDEFINED,
            &[accumulator, value, Value::from_usize(k), Value::object(o)],
        )?;
        cx.reset_roots(mark);
        step += 1;
    }
    Ok(accumulator)
}

fn reduce(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    reduce_impl(cx, this, args, false)
}

fn reduce_right(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    reduce_impl(cx, this, args, true)
}

/// 23.2.3.25 %TypedArray%.prototype.reverse.
fn reverse(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let (_, v, len) = validate(cx, this, "reverse")?;
    let size = v.ty.size();
    let heap = &mut cx.agent.heap;
    if let Some(id) = heap.buffer_id(v.buffer)
        && let Some(b) = heap.buffer_mut(id)
        && let Some(part) = b.bytes.get_mut(v.offset..v.offset + len * size)
    {
        let (mut lower, mut upper) = (0usize, len);
        while lower + 1 < upper {
            upper -= 1;
            for i in 0..size {
                part.swap(lower * size + i, upper * size + i);
            }
            lower += 1;
        }
    }
    Ok(this)
}

/// 23.2.3.26 %TypedArray%.prototype.set.
fn set(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let Some((target, _)) = as_ta(cx, this) else {
        return Err(cx.type_error(
            "Method %TypedArray%.prototype.set called on incompatible receiver",
        ));
    };
    let source = args.get(cx, 0);
    let offset = cx.to_integer_or_infinity(args.get(cx, 1))?;
    if offset < 0.0 {
        return Err(cx.range_error("offset is out of bounds"));
    }
    if let Some(src) = source.as_object()
        && cx.agent.heap.kind(src) == Kind::TypedArray
    {
        set_from_typed_array(cx, target, offset, src)?;
    } else {
        set_from_array_like(cx, target, offset, source)?;
    }
    Ok(Value::UNDEFINED)
}

/// 23.2.3.26.1 SetTypedArrayFromTypedArray.
fn set_from_typed_array(cx: &mut Cx<'_>, target: ObjRef, offset: f64, src: ObjRef) -> JsResult<()> {
    let (Some(tv), Some(sv)) = (cx.ta_parts(target), cx.ta_parts(src)) else {
        return Ok(());
    };
    let Some(target_len) = cx.view_elements(&tv) else {
        return Err(cx.type_error("The typed array is detached or out of bounds"));
    };
    let Some(src_len) = cx.view_elements(&sv) else {
        return Err(cx.type_error("The source typed array is detached or out of bounds"));
    };
    if offset == f64::INFINITY || src_len as f64 + offset > target_len as f64 {
        return Err(cx.range_error("offset is out of bounds"));
    }
    if tv.ty.is_bigint() != sv.ty.is_bigint() {
        return Err(cx.type_error("Cannot mix BigInt and other types"));
    }
    let offset = offset as usize;
    // Reading everything first makes overlapping views (the same buffer)
    // behave as the specification's clone of the source does.
    let words = read_elements(cx, &sv, 0, src_len);
    let heap = &mut cx.agent.heap;
    let size = tv.ty.size();
    if let Some(id) = heap.buffer_id(tv.buffer)
        && let Some(b) = heap.buffer_mut(id)
    {
        for (k, w) in words.into_iter().enumerate() {
            let at = tv.offset + (offset + k) * size;
            let word = if tv.ty == sv.ty {
                w
            } else {
                encode(tv.ty, convert_elem(decode(sv.ty, w)))
            };
            write_word(&mut b.bytes, at, size, word, true);
        }
    }
    Ok(())
}

/// 23.2.3.26.2 SetTypedArrayFromArrayLike.
fn set_from_array_like(cx: &mut Cx<'_>, target: ObjRef, offset: f64, source: Value) -> JsResult<()> {
    let Some(target_len) = cx.ta_length(target) else {
        return Err(cx.type_error("The typed array is detached or out of bounds"));
    };
    let src = cx.to_object(source)?;
    cx.root(Value::object(src));
    let src_len = cx.length_of(src)?;
    if offset == f64::INFINITY || src_len as f64 + offset > target_len as f64 {
        return Err(cx.range_error("offset is out of bounds"));
    }
    let offset = offset as u64;
    for k in 0..src_len {
        let key = cx.index_key(k);
        let value = cx.get(src, key, Value::object(src))?;
        cx.ta_set_numeric(target, (offset + k) as f64, value)?;
    }
    Ok(())
}

/// 23.2.3.27 %TypedArray%.prototype.slice.
fn slice(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let (o, v, len) = validate(cx, this, "slice")?;
    let start = relative(cx, args.get(cx, 0), len, 0)?;
    let end = relative(cx, args.get(cx, 1), len, len)?;
    let count = end.saturating_sub(start);
    let a = species_create(cx, o, &[Value::from_usize(count)])?;
    if count > 0 {
        cx.root(Value::object(a));
        let Some(len) = cx.ta_length(o) else {
            return Err(cx.type_error("The typed array is detached or out of bounds"));
        };
        let end = end.min(len);
        let count = end.saturating_sub(start);
        let Some(av) = cx.ta_parts(a) else {
            return Ok(Value::object(a));
        };
        if av.ty == v.ty {
            let size = v.ty.size();
            let from = start * size + v.offset;
            let to = av.offset;
            let bytes = count * size;
            let heap = &mut cx.agent.heap;
            let (src_id, dst_id) = (heap.buffer_id(v.buffer), heap.buffer_id(av.buffer));
            if src_id == dst_id {
                // One buffer: byte by byte, as the specification copies.
                if let Some(id) = src_id
                    && let Some(b) = heap.buffer_mut(id)
                {
                    for i in 0..bytes {
                        let Some(&byte) = b.bytes.get(from + i) else {
                            break;
                        };
                        match b.bytes.get_mut(to + i) {
                            Some(slot) => *slot = byte,
                            None => break,
                        }
                    }
                }
            } else {
                copy_bytes(cx, v.buffer, from, av.buffer, to, bytes);
            }
        } else {
            for (n, k) in (start..end).enumerate() {
                let value = cx.ta_get_index(o, k);
                cx.ta_set_numeric(a, n as f64, value)?;
            }
        }
    }
    Ok(Value::object(a))
}

/// A sort of the elements' values. Without a comparator the order is
/// numeric (NaN last, -0 before +0); with one, the comparator's, stably.
fn sort_values(cx: &mut Cx<'_>, items: ObjRef, comparator: Value) -> JsResult<Vec<Value>> {
    let values = cx.list_values(Value::object(items));
    let n = values.len();
    if comparator.is_undefined() {
        let mut sorted = values;
        let heap = &cx.agent.heap;
        sorted.sort_by(|a, b| {
            if let (Some(x), Some(y)) = (a.as_bigint(), b.as_bigint()) {
                return heap.bigint(x).cmp(heap.bigint(y));
            }
            let (x, y) = (a.as_number().unwrap_or(0.0), b.as_number().unwrap_or(0.0));
            match (x.is_nan(), y.is_nan()) {
                (true, true) => Ordering::Equal,
                (true, false) => Ordering::Greater,
                (false, true) => Ordering::Less,
                _ => x.total_cmp(&y),
            }
        });
        return Ok(sorted);
    }
    let mut order: Vec<u32> = (0..n as u32).collect();
    let mut other: Vec<u32> = vec![0; n];
    let mut width = 1usize;
    while width < n {
        let mut start = 0usize;
        while start < n {
            let middle = (start + width).min(n);
            let end = (middle + width).min(n);
            let (mut i, mut j) = (start, middle);
            for slot in &mut other[start..end] {
                let take_right = if i < middle && j < end {
                    let (x, y) = (values[order[i] as usize], values[order[j] as usize]);
                    let r = cx.call(comparator, Value::UNDEFINED, &[x, y])?;
                    let r = cx.to_number(r)?;
                    r > 0.0
                } else {
                    i >= middle
                };
                if take_right {
                    *slot = order[j];
                    j += 1;
                } else {
                    *slot = order[i];
                    i += 1;
                }
            }
            start = end;
        }
        std::mem::swap(&mut order, &mut other);
        width = width.saturating_mul(2);
    }
    Ok(order.into_iter().map(|i| values[i as usize]).collect())
}

/// The elements of `o` (`len` of them) in a list the roots keep alive.
fn collect(cx: &mut Cx<'_>, o: ObjRef, len: usize) -> JsResult<ObjRef> {
    let list = cx.new_list(&[]);
    cx.root(Value::object(list));
    for k in 0..len {
        let value = cx.ta_get_index(o, k);
        cx.list_push_value(Value::object(list), value)?;
    }
    if let Some(why) = cx.agent.heap.poison() {
        return Err(cx.poisoned(why));
    }
    Ok(list)
}

fn sort_comparator(cx: &mut Cx<'_>, args: Args) -> JsResult<Value> {
    let comparator = args.get(cx, 0);
    if !comparator.is_undefined() && !cx.is_callable(comparator) {
        return Err(cx.type_error("The comparison function must be either a function or undefined"));
    }
    Ok(comparator)
}

/// 23.2.3.29 %TypedArray%.prototype.sort.
fn sort(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let comparator = sort_comparator(cx, args)?;
    let (o, _, len) = validate(cx, this, "sort")?;
    let items = collect(cx, o, len)?;
    let sorted = sort_values(cx, items, comparator)?;
    for (k, value) in sorted.into_iter().enumerate() {
        cx.ta_set_numeric(o, k as f64, value)?;
    }
    Ok(this)
}

/// 23.2.3.33 %TypedArray%.prototype.toSorted.
fn to_sorted(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let comparator = sort_comparator(cx, args)?;
    let (o, _, len) = validate(cx, this, "toSorted")?;
    let a = create_same_type(cx, o, len)?;
    cx.root(Value::object(a));
    let items = collect(cx, o, len)?;
    let sorted = sort_values(cx, items, comparator)?;
    for (k, value) in sorted.into_iter().enumerate() {
        cx.ta_set_numeric(a, k as f64, value)?;
    }
    Ok(Value::object(a))
}

/// 23.2.3.28 %TypedArray%.prototype.subarray.
fn subarray(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let Some((o, v)) = as_ta(cx, this) else {
        return Err(cx.type_error(
            "Method %TypedArray%.prototype.subarray called on incompatible receiver",
        ));
    };
    let src_len = cx.view_elements(&v).unwrap_or(0);
    let start = relative(cx, args.get(cx, 0), src_len, 0)?;
    let end_arg = args.get(cx, 1);
    let begin = v.offset + start * v.ty.size();
    let buffer = Value::object(v.buffer);
    let arguments: Vec<Value> = if v.tracking && end_arg.is_undefined() {
        vec![buffer, Value::from_usize(begin)]
    } else {
        let end = relative(cx, end_arg, src_len, src_len)?;
        let new_len = end.saturating_sub(start);
        vec![buffer, Value::from_usize(begin), Value::from_usize(new_len)]
    };
    let result = species_create(cx, o, &arguments)?;
    Ok(Value::object(result))
}

/// 23.2.3.31 %TypedArray%.prototype.toLocaleString.
fn to_locale_string(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let locales = args.get(cx, 0);
    let options = args.get(cx, 1);
    let (o, _, len) = validate(cx, this, "toLocaleString")?;
    let method = cx.key("toLocaleString");
    let limit = cx.agent.limits.max_string_length as usize;
    let mut out: Vec<u16> = Vec::new();
    for k in 0..len {
        cx.tick()?;
        if k > 0 {
            out.push(u16::from(b','));
        }
        let element = cx.ta_get_index(o, k);
        if !element.is_nullish() {
            let mark = cx.roots_mark();
            cx.root(element);
            let text = cx.invoke(element, method, &[locales, options])?;
            let s = cx.to_string(text)?;
            out.extend(cx.string_units(s));
            cx.reset_roots(mark);
        }
        if out.len() > limit {
            return Err(cx.range_error("Invalid string length"));
        }
    }
    Ok(cx.string_from_units(&out))
}

/// 23.2.3.32 %TypedArray%.prototype.toReversed.
fn to_reversed(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let (o, _, len) = validate(cx, this, "toReversed")?;
    let a = create_same_type(cx, o, len)?;
    cx.root(Value::object(a));
    for k in 0..len {
        let value = cx.ta_get_index(o, len - 1 - k);
        cx.ta_set_numeric(a, k as f64, value)?;
    }
    Ok(Value::object(a))
}

/// 23.2.3.36 %TypedArray%.prototype.with.
fn with(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let (o, v, len) = validate(cx, this, "with")?;
    let relative = cx.to_integer_or_infinity(args.get(cx, 0))?;
    let actual = if relative >= 0.0 {
        relative
    } else {
        len as f64 + relative
    };
    let value = args.get(cx, 1);
    let numeric = if v.ty.is_bigint() {
        Value::bigint(cx.to_bigint(value)?)
    } else {
        Value::number(cx.to_number(value)?)
    };
    cx.root(numeric);
    if !cx.ta_valid_index(o, actual) {
        return Err(cx.range_error("Invalid typed array index"));
    }
    let a = create_same_type(cx, o, len)?;
    cx.root(Value::object(a));
    for k in 0..len {
        let from = if k as f64 == actual {
            numeric
        } else {
            cx.ta_get_index(o, k)
        };
        cx.ta_set_numeric(a, k as f64, from)?;
    }
    Ok(Value::object(a))
}

// =========================================================================
// Uint8Array base64 and hex
// =========================================================================

const BASE64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// ValidateUint8Array.
fn this_uint8(cx: &mut Cx<'_>, this: Value, method: &str) -> JsResult<(ObjRef, View)> {
    if let Some((o, v)) = as_ta(cx, this)
        && v.ty == ElemType::Uint8
    {
        return Ok((o, v));
    }
    Err(cx.type_error(&format!(
        "Method Uint8Array.prototype.{method} called on incompatible receiver"
    )))
}

/// GetOptionsObject.
fn options_object(cx: &mut Cx<'_>, options: Value) -> JsResult<Option<ObjRef>> {
    if options.is_undefined() {
        return Ok(None);
    }
    match options.as_object() {
        Some(o) => Ok(Some(o)),
        None => Err(cx.type_error("The options argument must be an object")),
    }
}

/// An option that must be one of `allowed` strings (the first when
/// undefined): its index.
fn string_option(
    cx: &mut Cx<'_>,
    options: Option<ObjRef>,
    name: &str,
    allowed: &[&str],
) -> JsResult<usize> {
    let Some(o) = options else {
        return Ok(0);
    };
    let key = cx.key(name);
    let value = cx.get(o, key, Value::object(o))?;
    if value.is_undefined() {
        return Ok(0);
    }
    if let Some(s) = value.as_string() {
        let text = cx.agent.heap.str_units(s);
        for (i, a) in allowed.iter().enumerate() {
            if a.encode_utf16().eq(text.iter().copied()) {
                return Ok(i);
            }
        }
    }
    Err(cx.type_error(&format!("Invalid value for option {name}")))
}

/// The bytes of a Uint8Array (GetUint8ArrayBytes).
fn uint8_bytes(cx: &mut Cx<'_>, v: &View) -> JsResult<Vec<u8>> {
    let Some(len) = cx.view_elements(v) else {
        return Err(cx.type_error("The typed array is detached or out of bounds"));
    };
    Ok(cx
        .agent
        .heap
        .buffer_of(v.buffer)
        .and_then(|b| b.bytes.get(v.offset..v.offset + len))
        .unwrap_or(&[])
        .to_vec())
}

/// The string argument the base64 and hex functions require.
fn string_arg(cx: &mut Cx<'_>, value: Value) -> JsResult<Vec<u16>> {
    match value.as_string() {
        Some(s) => Ok(cx.agent.heap.str_units(s)),
        None => Err(cx.type_error("The argument must be a string")),
    }
}

/// The result of FromBase64 and FromHex.
struct Decoded {
    read: usize,
    bytes: Vec<u8>,
    error: bool,
}

fn is_ascii_white(u: u16) -> bool {
    matches!(u, 0x09 | 0x0A | 0x0C | 0x0D | 0x20)
}

fn skip_white(s: &[u16], mut index: usize) -> usize {
    while index < s.len() && is_ascii_white(s[index]) {
        index += 1;
    }
    index
}

fn base64_value(u: u16) -> Option<u32> {
    let c = u8::try_from(u).ok()?;
    BASE64.iter().position(|&b| b == c).map(|p| p as u32)
}

/// DecodeBase64Chunk; `None` when extra bits must be zero and are not.
fn decode_chunk(chunk: &[u32], strict: bool) -> Option<Vec<u8>> {
    let mut c = [0u32; 4];
    for (slot, &v) in c.iter_mut().zip(chunk) {
        *slot = v;
    }
    let n = (c[0] << 18) | (c[1] << 12) | (c[2] << 6) | c[3];
    let bytes = [(n >> 16) as u8, (n >> 8) as u8, n as u8];
    match chunk.len() {
        2 => {
            if strict && bytes[1] != 0 {
                return None;
            }
            Some(vec![bytes[0]])
        }
        3 => {
            if strict && bytes[2] != 0 {
                return None;
            }
            Some(vec![bytes[0], bytes[1]])
        }
        _ => Some(bytes.to_vec()),
    }
}

/// FromBase64 (`handling`: 0 loose, 1 strict, 2 stop-before-partial).
fn from_base64_units(s: &[u16], url: bool, handling: usize, max: usize) -> Decoded {
    let mut out = Decoded {
        read: 0,
        bytes: Vec::new(),
        error: false,
    };
    if max == 0 {
        return out;
    }
    let mut chunk: Vec<u32> = Vec::with_capacity(4);
    let mut index = 0usize;
    let length = s.len();
    loop {
        index = skip_white(s, index);
        if index == length {
            if !chunk.is_empty() {
                if handling == 2 {
                    return out;
                } else if handling == 0 {
                    if chunk.len() == 1 {
                        out.error = true;
                        return out;
                    }
                    if let Some(b) = decode_chunk(&chunk, false) {
                        out.bytes.extend(b);
                    }
                } else {
                    out.error = true;
                    return out;
                }
            }
            out.read = length;
            return out;
        }
        let mut c = s[index];
        index += 1;
        if c == u16::from(b'=') {
            if chunk.len() < 2 {
                out.error = true;
                return out;
            }
            index = skip_white(s, index);
            if chunk.len() == 2 {
                if index == length {
                    if handling != 2 {
                        out.error = true;
                    }
                    return out;
                }
                if s[index] == u16::from(b'=') {
                    index = skip_white(s, index + 1);
                }
            }
            if index < length {
                out.error = true;
                return out;
            }
            match decode_chunk(&chunk, handling == 1) {
                Some(b) => out.bytes.extend(b),
                None => {
                    out.error = true;
                    return out;
                }
            }
            out.read = length;
            return out;
        }
        if url {
            if c == u16::from(b'+') || c == u16::from(b'/') {
                out.error = true;
                return out;
            } else if c == u16::from(b'-') {
                c = u16::from(b'+');
            } else if c == u16::from(b'_') {
                c = u16::from(b'/');
            }
        }
        let Some(v) = base64_value(c) else {
            out.error = true;
            return out;
        };
        let remaining = max - out.bytes.len();
        if (remaining == 1 && chunk.len() == 2) || (remaining == 2 && chunk.len() == 3) {
            return out;
        }
        chunk.push(v);
        if chunk.len() == 4 {
            if let Some(b) = decode_chunk(&chunk, false) {
                out.bytes.extend(b);
            }
            chunk.clear();
            out.read = index;
            if out.bytes.len() == max {
                return out;
            }
        }
    }
}

fn hex_value(u: u16) -> Option<u8> {
    match u {
        0x30..=0x39 => Some((u - 0x30) as u8),
        0x41..=0x46 => Some((u - 0x41 + 10) as u8),
        0x61..=0x66 => Some((u - 0x61 + 10) as u8),
        _ => None,
    }
}

/// FromHex.
fn from_hex_units(s: &[u16], max: usize) -> Decoded {
    let mut out = Decoded {
        read: 0,
        bytes: Vec::new(),
        error: false,
    };
    if !s.len().is_multiple_of(2) {
        out.error = true;
        return out;
    }
    while out.read < s.len() && out.bytes.len() < max {
        let (Some(hi), Some(lo)) = (hex_value(s[out.read]), hex_value(s[out.read + 1])) else {
            out.error = true;
            return out;
        };
        out.read += 2;
        out.bytes.push(hi << 4 | lo);
    }
    out
}

/// A new Uint8Array holding `bytes`.
fn uint8_from_bytes(cx: &mut Cx<'_>, bytes: &[u8]) -> JsResult<Value> {
    let o = create_plain(cx, ElemType::Uint8, bytes.len() as u64)?;
    if let Some(v) = cx.ta_parts(o) {
        write_bytes(cx, &v, bytes);
    }
    Ok(Value::object(o))
}

/// Writes `bytes` at the start of a Uint8Array's elements.
fn write_bytes(cx: &mut Cx<'_>, v: &View, bytes: &[u8]) {
    let heap = &mut cx.agent.heap;
    if let Some(id) = heap.buffer_id(v.buffer)
        && let Some(b) = heap.buffer_mut(id)
        && let Some(dst) = b.bytes.get_mut(v.offset..v.offset + bytes.len())
    {
        dst.copy_from_slice(bytes);
    }
}

fn base64_options(cx: &mut Cx<'_>, options: Value) -> JsResult<(bool, usize)> {
    let opts = options_object(cx, options)?;
    let alphabet = string_option(cx, opts, "alphabet", &["base64", "base64url"])?;
    let handling = string_option(
        cx,
        opts,
        "lastChunkHandling",
        &["loose", "strict", "stop-before-partial"],
    )?;
    Ok((alphabet == 1, handling))
}

fn from_base64(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let s = string_arg(cx, args.get(cx, 0))?;
    let (url, handling) = base64_options(cx, args.get(cx, 1))?;
    let decoded = from_base64_units(&s, url, handling, usize::MAX);
    if decoded.error {
        return Err(cx.syntax_error("Invalid base64 string"));
    }
    uint8_from_bytes(cx, &decoded.bytes)
}

fn from_hex(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let s = string_arg(cx, args.get(cx, 0))?;
    let decoded = from_hex_units(&s, usize::MAX);
    if decoded.error {
        return Err(cx.syntax_error("Invalid hex string"));
    }
    uint8_from_bytes(cx, &decoded.bytes)
}

/// `{ read, written }`.
fn read_written(cx: &mut Cx<'_>, read: usize, written: usize) -> Value {
    let result = cx.new_object();
    let read_key = cx.key("read");
    cx.define_direct(result, read_key, Value::from_usize(read), crate::heap::shape::ATTR_DEFAULT);
    let written_key = cx.key("written");
    cx.define_direct(
        result,
        written_key,
        Value::from_usize(written),
        crate::heap::shape::ATTR_DEFAULT,
    );
    Value::object(result)
}

fn set_from_base64(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let (_, v) = this_uint8(cx, this, "setFromBase64")?;
    let s = string_arg(cx, args.get(cx, 0))?;
    let (url, handling) = base64_options(cx, args.get(cx, 1))?;
    let Some(len) = cx.view_elements(&v) else {
        return Err(cx.type_error("The typed array is detached or out of bounds"));
    };
    let decoded = from_base64_units(&s, url, handling, len);
    write_bytes(cx, &v, &decoded.bytes);
    if decoded.error {
        return Err(cx.syntax_error("Invalid base64 string"));
    }
    Ok(read_written(cx, decoded.read, decoded.bytes.len()))
}

fn set_from_hex(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let (_, v) = this_uint8(cx, this, "setFromHex")?;
    let s = string_arg(cx, args.get(cx, 0))?;
    let Some(len) = cx.view_elements(&v) else {
        return Err(cx.type_error("The typed array is detached or out of bounds"));
    };
    let decoded = from_hex_units(&s, len);
    write_bytes(cx, &v, &decoded.bytes);
    if decoded.error {
        return Err(cx.syntax_error("Invalid hex string"));
    }
    Ok(read_written(cx, decoded.read, decoded.bytes.len()))
}

fn to_base64(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let (_, v) = this_uint8(cx, this, "toBase64")?;
    let opts = options_object(cx, args.get(cx, 0))?;
    let url = string_option(cx, opts, "alphabet", &["base64", "base64url"])? == 1;
    let omit_padding = match opts {
        Some(o) => {
            let key = cx.key("omitPadding");
            let value = cx.get(o, key, Value::object(o))?;
            cx.to_boolean(value)
        }
        None => false,
    };
    let bytes = uint8_bytes(cx, &v)?;
    if bytes.len() / 3 * 4 > cx.agent.limits.max_string_length as usize {
        return Err(out_of_memory(cx));
    }
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = (u32::from(chunk[0]) << 16)
            | (u32::from(chunk.get(1).copied().unwrap_or(0)) << 8)
            | u32::from(chunk.get(2).copied().unwrap_or(0));
        let digits = [(n >> 18) & 63, (n >> 12) & 63, (n >> 6) & 63, n & 63];
        let used = chunk.len() + 1;
        for (i, &d) in digits.iter().enumerate() {
            if i < used {
                let mut c = BASE64[d as usize];
                if url {
                    c = match c {
                        b'+' => b'-',
                        b'/' => b'_',
                        other => other,
                    };
                }
                out.push(char::from(c));
            } else if !omit_padding {
                out.push('=');
            }
        }
    }
    Ok(cx.string(&out))
}

fn to_hex(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let (_, v) = this_uint8(cx, this, "toHex")?;
    let bytes = uint8_bytes(cx, &v)?;
    if bytes.len() * 2 > cx.agent.limits.max_string_length as usize {
        return Err(out_of_memory(cx));
    }
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push(char::from(b"0123456789abcdef"[usize::from(b >> 4)]));
        out.push(char::from(b"0123456789abcdef"[usize::from(b & 15)]));
    }
    Ok(cx.string(&out))
}

/// The element types, for `builtins::create`.
pub(super) fn type_of(id: Intrinsic) -> Option<ElemType> {
    ALL_TYPES
        .iter()
        .copied()
        .find(|ty| ty.constructor() == id || ty.prototype() == id)
}
