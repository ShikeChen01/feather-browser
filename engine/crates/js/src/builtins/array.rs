//! `Array`, `Array.prototype` and the array iterator (23.1), as far as
//! the language tests and their harness need them. The rest of the library
//! belongs to stage 1b.
//!
//! The generic algorithms work on any object through `get`/`set`; where
//! `this` is a true array with plain dense elements a shortcut is taken
//! only when it cannot be observed.

use super::{define_tag, iter_result};
use crate::heap::shape::ATTR_HIDDEN;
use crate::heap::{F_SPARSE, Kind, PropKey, WellKnown};
use crate::value::{ObjRef, Value};
use crate::vm::native::{Args, NativeSpec};
use crate::vm::{Cx, Intrinsic, JsResult};

static CONSTRUCTOR: NativeSpec = NativeSpec::constructor("Array", 1, construct);

static STATICS: &[NativeSpec] = &[
    NativeSpec::function("isArray", 1, is_array),
    NativeSpec::function("of", 0, of),
];

static SPECIES: NativeSpec = NativeSpec::function("[Symbol.species]", 0, species);

static PROTOTYPE: &[NativeSpec] = &[
    NativeSpec::function("concat", 1, concat),
    NativeSpec::function("entries", 0, entries),
    NativeSpec::function("every", 1, every),
    NativeSpec::function("filter", 1, filter),
    NativeSpec::function("forEach", 1, for_each),
    NativeSpec::function("includes", 1, includes),
    NativeSpec::function("indexOf", 1, index_of),
    NativeSpec::function("join", 1, join),
    NativeSpec::function("keys", 0, keys),
    NativeSpec::function("lastIndexOf", 1, last_index_of),
    NativeSpec::function("map", 1, map),
    NativeSpec::function("pop", 0, pop),
    NativeSpec::function("push", 1, push),
    NativeSpec::function("reduce", 1, reduce),
    NativeSpec::function("reverse", 0, reverse),
    NativeSpec::function("shift", 0, shift),
    NativeSpec::function("slice", 2, slice),
    NativeSpec::function("some", 1, some),
    NativeSpec::function("toString", 0, to_string),
    NativeSpec::function("unshift", 1, unshift),
];

static VALUES: NativeSpec = NativeSpec::function("values", 0, values);
static ITERATOR_SELF: NativeSpec = NativeSpec::function("[Symbol.iterator]", 0, iterator_self);
static ITERATOR_NEXT: &[NativeSpec] = &[NativeSpec::function("next", 0, iterator_next)];

pub(super) fn create(cx: &mut Cx<'_>) {
    let object_proto = cx.intrinsic(Intrinsic::ObjectPrototype);
    // %Array.prototype% is itself an array.
    let proto = cx.new_object_of(Kind::Array, Value::object(object_proto), 0);
    cx.set_intrinsic(Intrinsic::ArrayPrototype, proto);
    let constructor = cx.make_constructor(&CONSTRUCTOR, proto);
    cx.set_intrinsic(Intrinsic::Array, constructor);
    cx.define_functions(constructor, STATICS);
    cx.define_accessor(constructor, WellKnown::Species.key(), Some(&SPECIES), None);
    cx.define_functions(proto, PROTOTYPE);
    // `values` and `[Symbol.iterator]` are one function.
    let values = cx.native_function(&VALUES);
    cx.set_intrinsic(Intrinsic::ArrayProtoValues, values);
    cx.define_value(proto, "values", Value::object(values), ATTR_HIDDEN);
    cx.define_direct(
        proto,
        WellKnown::Iterator.key(),
        Value::object(values),
        ATTR_HIDDEN,
    );
}

pub(super) fn create_iterators(cx: &mut Cx<'_>) {
    let iterator_proto = cx.new_object();
    cx.define_function(iterator_proto, WellKnown::Iterator.key(), &ITERATOR_SELF);
    cx.set_intrinsic(Intrinsic::IteratorPrototype, iterator_proto);
    let array_iterator = cx.new_object_with_proto(Value::object(iterator_proto));
    cx.define_functions(array_iterator, ITERATOR_NEXT);
    define_tag(cx, array_iterator, "Array Iterator");
    cx.set_intrinsic(Intrinsic::ArrayIteratorPrototype, array_iterator);
    // The string iterator is made with `String`.
    let string_iterator = cx.new_object_with_proto(Value::object(iterator_proto));
    cx.set_intrinsic(Intrinsic::StringIteratorPrototype, string_iterator);
    super::primitives::init_string_iterator(cx, string_iterator);
}

fn species(_cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    Ok(this)
}

fn iterator_self(_cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    Ok(this)
}

/// 23.1.1.1 Array ( ...values ).
fn construct(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let new_target = if args.is_construct() {
        args.new_target
    } else {
        Value::object(args.callee)
    };
    let proto = cx.prototype_from_constructor(new_target, Intrinsic::ArrayPrototype)?;
    let array = cx.new_array(0);
    let default_proto = cx.intrinsic(Intrinsic::ArrayPrototype);
    if proto != default_proto {
        let heap = &mut cx.agent.heap;
        let i = heap.idx(array);
        heap.set_prototype(i, Value::object(proto));
    }
    let result = Value::object(array);
    if args.len() == 1 {
        let length = args.get(cx, 0);
        if let Some(n) = length.as_number() {
            let int_len = crate::value::to_uint32(n);
            if f64::from(int_len) != n {
                return Err(cx.range_error("Invalid array length"));
            }
            set_length(cx, array, u64::from(int_len))?;
        } else {
            cx.create_data_property_or_throw(array, PropKey::Index(0), length)?;
        }
        return Ok(result);
    }
    let values = args.rest(cx, 0);
    let heap = &mut cx.agent.heap;
    let i = heap.idx(array);
    if !values.is_empty() && heap.dense_set_len(i, values.len() as u32) {
        heap.dense_mut(i).copy_from_slice(&values);
    }
    Ok(result)
}

fn is_array(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    Ok(Value::boolean(cx.is_array(args.get(cx, 0))))
}

fn of(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let values = args.rest(cx, 0);
    let length = Value::from_usize(values.len());
    let target = if cx.is_constructor(this) {
        let created = cx.construct(this, &[length], this)?;
        match created.as_object() {
            Some(o) => o,
            None => return Err(cx.type_error("Constructor did not return an object")),
        }
    } else {
        cx.new_array(values.len())
    };
    cx.root(Value::object(target));
    for (index, value) in values.iter().enumerate() {
        cx.create_data_property_or_throw(target, PropKey::Index(index as u32), *value)?;
    }
    set_length(cx, target, values.len() as u64)?;
    Ok(Value::object(target))
}

// ----- helpers -----

/// `Set(o, "length", n, true)`.
fn set_length(cx: &mut Cx<'_>, object: ObjRef, length: u64) -> JsResult<()> {
    let key = PropKey::Key(cx.agent.names.length);
    cx.set_or_throw(object, key, Value::number(length as f64))
}

/// The elements of `object` if it is an array whose elements can be read
/// without anyone noticing: dense, no holes.
fn plain_elements(cx: &Cx<'_>, object: ObjRef) -> Option<Vec<Value>> {
    let heap = &cx.agent.heap;
    let i = heap.idx(object);
    let rec = heap.objects[i];
    if rec.kind() != Kind::Array || rec.has(F_SPARSE) {
        return None;
    }
    let elements = heap.dense(i);
    if elements.iter().any(|v| v.is_hole()) {
        return None;
    }
    Some(elements.to_vec())
}

/// 10.4.2.2 ArrayCreate with a length check.
fn array_create(cx: &mut Cx<'_>, length: u64) -> JsResult<ObjRef> {
    if length > u64::from(u32::MAX) {
        return Err(cx.range_error("Invalid array length"));
    }
    let array = cx.new_array(0);
    if length > 0 {
        set_length(cx, array, length)?;
    }
    Ok(array)
}

/// 23.1.3.2.1 ArraySpeciesCreate.
fn array_species_create(cx: &mut Cx<'_>, original: ObjRef, length: u64) -> JsResult<ObjRef> {
    if !cx.is_array(Value::object(original)) {
        return array_create(cx, length);
    }
    let constructor_key = PropKey::Key(cx.agent.names.constructor);
    let mut constructor = cx.get_of(original, constructor_key)?;
    if let Some(c) = constructor.as_object() {
        if cx.is_constructor(constructor) {
            // The Array of another realm counts as no constructor at all.
            let realm = cx.function_realm(c);
            if realm != cx.current_realm().0 {
                let theirs = cx.intrinsic_in(realm, Intrinsic::Array);
                if theirs == c {
                    constructor = Value::UNDEFINED;
                }
            }
        }
        if constructor.is_object() {
            cx.root(constructor);
            constructor = cx.get(c, WellKnown::Species.key(), constructor)?;
            if constructor.is_null() {
                constructor = Value::UNDEFINED;
            }
        }
    }
    if constructor.is_undefined() {
        return array_create(cx, length);
    }
    if !cx.is_constructor(constructor) {
        return Err(cx.type_error("object.constructor[Symbol.species] is not a constructor"));
    }
    let created = cx.construct(constructor, &[Value::number(length as f64)], constructor)?;
    match created.as_object() {
        Some(o) => Ok(o),
        None => Err(cx.type_error("Species constructor did not return an object")),
    }
}

fn callback(cx: &mut Cx<'_>, args: Args) -> JsResult<Value> {
    let function = args.get(cx, 0);
    if !cx.is_callable(function) {
        let what = cx.display(function);
        return Err(cx.type_error(&format!("{what} is not a function")));
    }
    Ok(function)
}

// ----- Array.prototype -----

fn push(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let object = cx.to_object(this)?;
    cx.root(Value::object(object));
    let length = cx.length_of(object)?;
    let count = args.len() as u64;
    if length + count > 9_007_199_254_740_991 {
        return Err(cx.type_error("Pushing elements past 2^53 - 1"));
    }
    for index in 0..args.len() {
        let key = cx.index_key(length + index as u64);
        let value = args.get(cx, index);
        cx.set_or_throw(object, key, value)?;
    }
    set_length(cx, object, length + count)?;
    Ok(Value::number((length + count) as f64))
}

fn pop(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let object = cx.to_object(this)?;
    cx.root(Value::object(object));
    let length = cx.length_of(object)?;
    if length == 0 {
        set_length(cx, object, 0)?;
        return Ok(Value::UNDEFINED);
    }
    let key = cx.index_key(length - 1);
    let element = cx.get_of(object, key)?;
    cx.root(element);
    cx.delete_or_throw(object, key)?;
    set_length(cx, object, length - 1)?;
    Ok(element)
}

fn shift(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let object = cx.to_object(this)?;
    cx.root(Value::object(object));
    let length = cx.length_of(object)?;
    if length == 0 {
        set_length(cx, object, 0)?;
        return Ok(Value::UNDEFINED);
    }
    let first = cx.get_of(object, PropKey::Index(0))?;
    cx.root(first);
    for index in 1..length {
        cx.tick()?;
        let from = cx.index_key(index);
        let to = cx.index_key(index - 1);
        if cx.has_property(object, from)? {
            let value = cx.get_of(object, from)?;
            cx.set_or_throw(object, to, value)?;
        } else {
            cx.delete_or_throw(object, to)?;
        }
    }
    let last = cx.index_key(length - 1);
    cx.delete_or_throw(object, last)?;
    set_length(cx, object, length - 1)?;
    Ok(first)
}

fn unshift(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let object = cx.to_object(this)?;
    cx.root(Value::object(object));
    let length = cx.length_of(object)?;
    let count = args.len() as u64;
    if count > 0 {
        if length + count > 9_007_199_254_740_991 {
            return Err(cx.type_error("Array length past 2^53 - 1"));
        }
        let mut index = length;
        while index > 0 {
            cx.tick()?;
            let from = cx.index_key(index - 1);
            let to = cx.index_key(index + count - 1);
            if cx.has_property(object, from)? {
                let value = cx.get_of(object, from)?;
                cx.set_or_throw(object, to, value)?;
            } else {
                cx.delete_or_throw(object, to)?;
            }
            index -= 1;
        }
        for index in 0..args.len() {
            let value = args.get(cx, index);
            cx.set_or_throw(object, PropKey::Index(index as u32), value)?;
        }
    }
    set_length(cx, object, length + count)?;
    Ok(Value::number((length + count) as f64))
}

fn reverse(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let object = cx.to_object(this)?;
    cx.root(Value::object(object));
    let length = cx.length_of(object)?;
    let middle = length / 2;
    for lower in 0..middle {
        cx.tick()?;
        let mark = cx.roots_mark();
        let upper = length - lower - 1;
        let (lower_key, upper_key) = (cx.index_key(lower), cx.index_key(upper));
        let lower_exists = cx.has_property(object, lower_key)?;
        let lower_value = if lower_exists {
            let v = cx.get_of(object, lower_key)?;
            cx.root(v)
        } else {
            Value::UNDEFINED
        };
        let upper_exists = cx.has_property(object, upper_key)?;
        let upper_value = if upper_exists {
            let v = cx.get_of(object, upper_key)?;
            cx.root(v)
        } else {
            Value::UNDEFINED
        };
        if upper_exists {
            cx.set_or_throw(object, lower_key, upper_value)?;
        } else {
            cx.delete_or_throw(object, lower_key)?;
        }
        if lower_exists {
            cx.set_or_throw(object, upper_key, lower_value)?;
        } else if upper_exists {
            cx.delete_or_throw(object, upper_key)?;
        }
        cx.reset_roots(mark);
    }
    Ok(Value::object(object))
}

/// 23.1.3.18 Array.prototype.join.
pub(super) fn join(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let object = cx.to_object(this)?;
    cx.root(Value::object(object));
    let length = cx.length_of(object)?;
    let separator = args.get(cx, 0);
    let separator: Vec<u16> = if separator.is_undefined() {
        vec![u16::from(b',')]
    } else {
        let s = cx.to_string(separator)?;
        cx.string_units(s)
    };
    let limit = cx.agent.limits.max_string_length as usize;
    let mut out: Vec<u16> = Vec::new();
    for index in 0..length {
        cx.tick()?;
        if index > 0 {
            out.extend_from_slice(&separator);
        }
        let key = cx.index_key(index);
        let element = cx.get_of(object, key)?;
        if !element.is_nullish() {
            let s = cx.to_string(element)?;
            out.extend(cx.string_units(s));
        }
        if out.len() > limit {
            return Err(cx.range_error("Invalid string length"));
        }
    }
    Ok(cx.string_from_units(&out))
}

fn to_string(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let object = cx.to_object(this)?;
    let join_key = PropKey::Key(cx.agent.names.join);
    let function = cx.get_of(object, join_key)?;
    if cx.is_callable(function) {
        return cx.call(function, Value::object(object), &[]);
    }
    super::object::to_string(cx, Value::object(object), args)
}

fn slice(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let object = cx.to_object(this)?;
    cx.root(Value::object(object));
    let length = cx.length_of(object)?;
    let start = cx.to_relative_index(args.get(cx, 0), length, 0)?;
    let end = cx.to_relative_index(args.get(cx, 1), length, length)?;
    let count = end.saturating_sub(start);
    let result = array_species_create(cx, object, count)?;
    cx.root(Value::object(result));
    let mut n = 0u64;
    for index in start..end {
        cx.tick()?;
        let from = cx.index_key(index);
        if cx.has_property(object, from)? {
            let value = cx.get_of(object, from)?;
            let to = cx.index_key(n);
            cx.create_data_property_or_throw(result, to, value)?;
        }
        n += 1;
    }
    set_length(cx, result, n)?;
    Ok(Value::object(result))
}

/// 23.1.3.2.2 IsConcatSpreadable.
fn is_concat_spreadable(cx: &mut Cx<'_>, value: Value) -> JsResult<bool> {
    let Some(object) = value.as_object() else {
        return Ok(false);
    };
    let spreadable = cx.get(object, WellKnown::IsConcatSpreadable.key(), value)?;
    if !spreadable.is_undefined() {
        return Ok(cx.to_boolean(spreadable));
    }
    Ok(cx.is_array(value))
}

fn concat(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let object = cx.to_object(this)?;
    cx.root(Value::object(object));
    let result = array_species_create(cx, object, 0)?;
    cx.root(Value::object(result));
    let mut n = 0u64;
    for item_index in 0..=args.len() {
        let item = if item_index == 0 {
            Value::object(object)
        } else {
            args.get(cx, item_index - 1)
        };
        if is_concat_spreadable(cx, item)? {
            let Some(source) = item.as_object() else {
                continue;
            };
            let length = cx.length_of(source)?;
            if n + length > 9_007_199_254_740_991 {
                return Err(cx.type_error("Array length past 2^53 - 1"));
            }
            for index in 0..length {
                cx.tick()?;
                let from = cx.index_key(index);
                if cx.has_property(source, from)? {
                    let value = cx.get(source, from, item)?;
                    let to = cx.index_key(n + index);
                    cx.create_data_property_or_throw(result, to, value)?;
                }
            }
            n += length;
        } else {
            if n >= 9_007_199_254_740_991 {
                return Err(cx.type_error("Array length past 2^53 - 1"));
            }
            let to = cx.index_key(n);
            cx.create_data_property_or_throw(result, to, item)?;
            n += 1;
        }
    }
    set_length(cx, result, n)?;
    Ok(Value::object(result))
}

/// `indexOf` (strict equality) and `includes` (SameValueZero).
fn search(cx: &mut Cx<'_>, this: Value, args: Args, includes: bool) -> JsResult<Option<u64>> {
    let object = cx.to_object(this)?;
    cx.root(Value::object(object));
    let length = cx.length_of(object)?;
    if length == 0 {
        return Ok(None);
    }
    let target = args.get(cx, 0);
    let n = cx.to_integer_or_infinity(args.get(cx, 1))?;
    if n == f64::INFINITY {
        return Ok(None);
    }
    let start = if n >= 0.0 {
        n as u64
    } else {
        let from_end = length as f64 + n;
        if from_end < 0.0 { 0 } else { from_end as u64 }
    };
    for index in start..length {
        cx.tick()?;
        let key = cx.index_key(index);
        if includes {
            let element = cx.get_of(object, key)?;
            if cx.same_value_zero(element, target) {
                return Ok(Some(index));
            }
        } else if cx.has_property(object, key)? {
            let element = cx.get_of(object, key)?;
            if cx.strict_equals(element, target) {
                return Ok(Some(index));
            }
        }
    }
    Ok(None)
}

fn index_of(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    Ok(match search(cx, this, args, false)? {
        Some(index) => Value::number(index as f64),
        None => Value::int(-1),
    })
}

fn includes(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    Ok(Value::boolean(search(cx, this, args, true)?.is_some()))
}

fn last_index_of(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let object = cx.to_object(this)?;
    cx.root(Value::object(object));
    let length = cx.length_of(object)?;
    if length == 0 {
        return Ok(Value::int(-1));
    }
    let target = args.get(cx, 0);
    let n = if args.len() > 1 {
        cx.to_integer_or_infinity(args.get(cx, 1))?
    } else {
        length as f64 - 1.0
    };
    if n == f64::NEG_INFINITY {
        return Ok(Value::int(-1));
    }
    let start = if n >= 0.0 {
        n.min(length as f64 - 1.0)
    } else {
        length as f64 + n
    };
    if start < 0.0 {
        return Ok(Value::int(-1));
    }
    let mut index = start as u64;
    loop {
        cx.tick()?;
        let key = cx.index_key(index);
        if cx.has_property(object, key)? {
            let element = cx.get_of(object, key)?;
            if cx.strict_equals(element, target) {
                return Ok(Value::number(index as f64));
            }
        }
        if index == 0 {
            return Ok(Value::int(-1));
        }
        index -= 1;
    }
}

/// What the callback-taking methods do with each result.
#[derive(Clone, Copy, PartialEq)]
enum Each {
    ForEach,
    Map,
    Filter,
    Some,
    Every,
}

fn each(cx: &mut Cx<'_>, this: Value, args: Args, mode: Each) -> JsResult<Value> {
    let object = cx.to_object(this)?;
    let object_value = Value::object(object);
    cx.root(object_value);
    let length = cx.length_of(object)?;
    let function = callback(cx, args)?;
    let this_arg = args.get(cx, 1);
    let result = match mode {
        Each::Map => Some(array_species_create(cx, object, length)?),
        Each::Filter => Some(array_species_create(cx, object, 0)?),
        _ => None,
    };
    if let Some(r) = result {
        cx.root(Value::object(r));
    }
    let mut kept = 0u64;
    for index in 0..length {
        let key = cx.index_key(index);
        if !cx.has_property(object, key)? {
            cx.tick()?;
            continue;
        }
        let mark = cx.roots_mark();
        let element = cx.get_of(object, key)?;
        cx.root(element);
        let returned = cx.call(
            function,
            this_arg,
            &[element, Value::number(index as f64), object_value],
        )?;
        match (mode, result) {
            (Each::Map, Some(r)) => cx.create_data_property_or_throw(r, key, returned)?,
            (Each::Filter, Some(r)) => {
                if cx.to_boolean(returned) {
                    let to = cx.index_key(kept);
                    cx.create_data_property_or_throw(r, to, element)?;
                    kept += 1;
                }
            }
            (Each::Some, _) => {
                if cx.to_boolean(returned) {
                    return Ok(Value::TRUE);
                }
            }
            (Each::Every, _) => {
                if !cx.to_boolean(returned) {
                    return Ok(Value::FALSE);
                }
            }
            _ => {}
        }
        cx.reset_roots(mark);
    }
    Ok(match (mode, result) {
        (Each::Map | Each::Filter, Some(r)) => Value::object(r),
        (Each::Some, _) => Value::FALSE,
        (Each::Every, _) => Value::TRUE,
        _ => Value::UNDEFINED,
    })
}

fn for_each(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    each(cx, this, args, Each::ForEach)
}

fn map(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    each(cx, this, args, Each::Map)
}

fn filter(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    each(cx, this, args, Each::Filter)
}

fn some(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    each(cx, this, args, Each::Some)
}

fn every(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    each(cx, this, args, Each::Every)
}

fn reduce(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let object = cx.to_object(this)?;
    let object_value = Value::object(object);
    cx.root(object_value);
    let length = cx.length_of(object)?;
    let function = callback(cx, args)?;
    let mut index = 0;
    let mut accumulator = Value::UNDEFINED;
    if args.len() >= 2 {
        accumulator = args.get(cx, 1);
    } else {
        let mut found = false;
        while index < length && !found {
            cx.tick()?;
            let key = cx.index_key(index);
            if cx.has_property(object, key)? {
                accumulator = cx.get_of(object, key)?;
                found = true;
            }
            index += 1;
        }
        if !found {
            return Err(cx.type_error("Reduce of empty array with no initial value"));
        }
    }
    while index < length {
        let mark = cx.roots_mark();
        cx.root(accumulator);
        let key = cx.index_key(index);
        if cx.has_property(object, key)? {
            let element = cx.get_of(object, key)?;
            accumulator = cx.call(
                function,
                Value::UNDEFINED,
                &[
                    accumulator,
                    element,
                    Value::number(index as f64),
                    object_value,
                ],
            )?;
        } else {
            cx.tick()?;
        }
        cx.reset_roots(mark);
        index += 1;
    }
    Ok(accumulator)
}

// ----- iterators -----

/// 23.1.5.1 CreateArrayIterator. `kind`: 0 keys, 1 values, 2 entries.
fn create_iterator(cx: &mut Cx<'_>, this: Value, kind: i32) -> JsResult<Value> {
    let object = cx.to_object(this)?;
    let proto = cx.intrinsic(Intrinsic::ArrayIteratorPrototype);
    let iterator = cx.new_object_of(Kind::ArrayIterator, Value::object(proto), 3);
    let heap = &mut cx.agent.heap;
    heap.set_slot(iterator, 0, Value::object(object));
    heap.set_slot(iterator, 1, Value::int(0));
    heap.set_slot(iterator, 2, Value::int(kind));
    Ok(Value::object(iterator))
}

fn keys(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    create_iterator(cx, this, 0)
}

fn values(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    create_iterator(cx, this, 1)
}

fn entries(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    create_iterator(cx, this, 2)
}

/// 23.1.5.2.1 %ArrayIteratorPrototype%.next.
fn iterator_next(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let iterator = match this.as_object() {
        Some(o) if cx.agent.heap.kind(o) == Kind::ArrayIterator => o,
        _ => return Err(cx.type_error("next method called on an incompatible receiver")),
    };
    let heap = &cx.agent.heap;
    let target = heap.slot(iterator, 0);
    let Some(object) = target.as_object() else {
        // Exhausted earlier.
        return Ok(iter_result(cx, Value::UNDEFINED, true));
    };
    let index = heap.slot(iterator, 1).as_number().unwrap_or(0.0) as u64;
    let kind = heap.slot(iterator, 2).as_int().unwrap_or(1);
    let length = cx.length_of(object)?;
    if index >= length {
        cx.agent.heap.set_slot(iterator, 0, Value::UNDEFINED);
        return Ok(iter_result(cx, Value::UNDEFINED, true));
    }
    cx.agent
        .heap
        .set_slot(iterator, 1, Value::number((index + 1) as f64));
    let index_value = Value::number(index as f64);
    if kind == 0 {
        return Ok(iter_result(cx, index_value, false));
    }
    let key = cx.index_key(index);
    let element = cx.get(object, key, target)?;
    if kind == 1 {
        return Ok(iter_result(cx, element, false));
    }
    let pair = cx.array_from(&[index_value, element]);
    Ok(iter_result(cx, Value::object(pair), false))
}

/// Used by the tests of the element shortcut.
#[allow(dead_code)]
pub(crate) fn is_plain_array(cx: &Cx<'_>, object: ObjRef) -> bool {
    plain_elements(cx, object).is_some()
}
