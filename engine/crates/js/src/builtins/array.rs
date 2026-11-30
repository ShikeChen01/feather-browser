//! `Array`, `Array.prototype` and the array iterator (23.1).
//!
//! The generic algorithms work on any object through `get`/`set`; where
//! `this` is a true array with plain dense elements a shortcut is taken
//! only when it cannot be observed.

use super::{define_tag, iter_result};
use crate::heap::shape::{ATTR_CONFIGURABLE, ATTR_DEFAULT, ATTR_HIDDEN};
use crate::heap::{F_K1, F_NONEXT, F_SPARSE, Kind, PropKey, WellKnown};
use crate::value::{ObjRef, Value};
use crate::vm::native::{Args, NativeSpec};
use crate::vm::object::Prop;
use crate::vm::{Cx, Intrinsic, JsResult, Termination, Thrown};
use std::cmp::Ordering;

static CONSTRUCTOR: NativeSpec = NativeSpec::constructor("Array", 1, construct);

static STATICS: &[NativeSpec] = &[
    NativeSpec::function("from", 1, from),
    NativeSpec::function("fromAsync", 1, super::array_async::from_async),
    NativeSpec::function("isArray", 1, is_array),
    NativeSpec::function("of", 0, of),
];

static SPECIES: NativeSpec = NativeSpec::function("[Symbol.species]", 0, species);

static PROTOTYPE: &[NativeSpec] = &[
    NativeSpec::function("at", 1, at),
    NativeSpec::function("concat", 1, concat),
    NativeSpec::function("copyWithin", 2, copy_within),
    NativeSpec::function("entries", 0, entries),
    NativeSpec::function("every", 1, every),
    NativeSpec::function("fill", 1, fill),
    NativeSpec::function("filter", 1, filter),
    NativeSpec::function("find", 1, find),
    NativeSpec::function("findIndex", 1, find_index),
    NativeSpec::function("findLast", 1, find_last),
    NativeSpec::function("findLastIndex", 1, find_last_index),
    NativeSpec::function("flat", 0, flat),
    NativeSpec::function("flatMap", 1, flat_map),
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
    NativeSpec::function("reduceRight", 1, reduce_right),
    NativeSpec::function("reverse", 0, reverse),
    NativeSpec::function("shift", 0, shift),
    NativeSpec::function("slice", 2, slice),
    NativeSpec::function("some", 1, some),
    NativeSpec::function("sort", 1, sort),
    NativeSpec::function("splice", 2, splice),
    NativeSpec::function("toLocaleString", 0, to_locale_string),
    NativeSpec::function("toReversed", 0, to_reversed),
    NativeSpec::function("toSorted", 1, to_sorted),
    NativeSpec::function("toSpliced", 2, to_spliced),
    NativeSpec::function("toString", 0, to_string),
    NativeSpec::function("unshift", 1, unshift),
    NativeSpec::function("with", 2, with),
];

/// 23.1.3.38 Array.prototype [ @@unscopables ]: the names `with` hides.
const UNSCOPABLES: &[&str] = &[
    "at",
    "copyWithin",
    "entries",
    "fill",
    "find",
    "findIndex",
    "findLast",
    "findLastIndex",
    "flat",
    "flatMap",
    "includes",
    "keys",
    "toReversed",
    "toSorted",
    "toSpliced",
    "values",
];

/// 2^53 - 1, the largest length an array-like object can have.
const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;

static VALUES: NativeSpec = NativeSpec::function("values", 0, values);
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
    let unscopables = cx.new_object_with_proto(Value::NULL);
    for name in UNSCOPABLES {
        cx.define_value(unscopables, name, Value::TRUE, ATTR_DEFAULT);
    }
    cx.define_direct(
        proto,
        WellKnown::Unscopables.key(),
        Value::object(unscopables),
        ATTR_CONFIGURABLE,
    );
}

pub(super) fn create_iterators(cx: &mut Cx<'_>) {
    let iterator_proto = cx.intrinsic(Intrinsic::IteratorPrototype);
    let array_iterator = cx.new_object_with_proto(Value::object(iterator_proto));
    cx.define_functions(array_iterator, ITERATOR_NEXT);
    define_tag(cx, array_iterator, "Array Iterator");
    cx.set_intrinsic(Intrinsic::ArrayIteratorPrototype, array_iterator);
    // The original `next`, so that a native caller can tell when iterating
    // an array is unobservable.
    let next_key = PropKey::Key(cx.agent.names.next);
    if let Some(Prop::Data { value, .. }) = cx.get_own_property_ordinary(array_iterator, next_key)
        && let Some(next) = value.as_object()
    {
        cx.set_intrinsic(Intrinsic::ArrayIteratorNext, next);
    }
    // The string iterator is made with `String`.
    let string_iterator = cx.new_object_with_proto(Value::object(iterator_proto));
    cx.set_intrinsic(Intrinsic::StringIteratorPrototype, string_iterator);
    super::string::init_iterator(cx, string_iterator);
}

fn species(_cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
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
            // Holes in a dense block while that is not large (`new
            // Array(n)` is mostly filled next); the general path makes a
            // long empty array sparse.
            let heap = &mut cx.agent.heap;
            let i = heap.idx(array);
            if int_len > 1 << 18 || !heap.dense_set_len(i, int_len) {
                set_length(cx, array, u64::from(int_len))?;
            }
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
    Ok(Value::boolean(cx.is_array(args.get(cx, 0))?))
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

/// 23.1.2.1 Array.from ( items [ , mapper [ , thisArg ] ] ).
fn from(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let items = args.get(cx, 0);
    let mapper = args.get(cx, 1);
    let this_arg = args.get(cx, 2);
    let mapping = !mapper.is_undefined();
    if mapping && !cx.is_callable(mapper) {
        let what = cx.display(mapper);
        return Err(cx.type_error(&format!("{what} is not a function")));
    }
    let using_iterator = cx.get_method(items, WellKnown::Iterator.key())?;
    if !using_iterator.is_undefined() {
        cx.root(using_iterator);
        let target = if cx.is_constructor(this) {
            let created = cx.construct(this, &[], this)?;
            match created.as_object() {
                Some(o) => o,
                None => return Err(cx.type_error("Constructor did not return an object")),
            }
        } else {
            cx.new_array(0)
        };
        cx.root(Value::object(target));
        let record = cx.get_iterator_from_method(items, using_iterator)?;
        cx.root(record);
        let mut k = 0u64;
        loop {
            let mark = cx.roots_mark();
            if k >= MAX_SAFE_INTEGER {
                let error = cx.type_error("Array length past 2^53 - 1");
                return Err(close_iterator(cx, record, error));
            }
            let Some(next) = cx.iterator_step(record)? else {
                cx.reset_roots(mark);
                set_length(cx, target, k)?;
                return Ok(Value::object(target));
            };
            cx.root(next);
            let key = key_at(cx, k);
            let mapped = if mapping {
                cx.call(mapper, this_arg, &[next, Value::number(k as f64)])
            } else {
                Ok(next)
            };
            let defined = match mapped {
                Ok(value) => cx.create_data_property_or_throw(target, key, value),
                Err(error) => Err(error),
            };
            if let Err(error) = defined {
                return Err(close_iterator(cx, record, error));
            }
            cx.reset_roots(mark);
            k += 1;
        }
    }
    // Not iterable: an array-like object.
    let array_like = cx.to_object(items)?;
    cx.root(Value::object(array_like));
    let length = cx.length_of(array_like)?;
    let target = if cx.is_constructor(this) {
        let created = cx.construct(this, &[Value::number(length as f64)], this)?;
        match created.as_object() {
            Some(o) => o,
            None => return Err(cx.type_error("Constructor did not return an object")),
        }
    } else {
        array_create(cx, length)?
    };
    cx.root(Value::object(target));
    for k in 0..length {
        cx.tick()?;
        let mark = cx.roots_mark();
        let key = key_at(cx, k);
        let mut value = cx.get_of(array_like, key)?;
        if mapping {
            value = cx.call(mapper, this_arg, &[value, Value::number(k as f64)])?;
        }
        cx.create_data_property_or_throw(target, key, value)?;
        cx.reset_roots(mark);
    }
    set_length(cx, target, length)?;
    Ok(Value::object(target))
}

// ----- helpers -----

/// `Set(o, "length", n, true)`.
fn set_length(cx: &mut Cx<'_>, object: ObjRef, length: u64) -> JsResult<()> {
    let key = PropKey::Key(cx.agent.names.length);
    cx.set_or_throw(object, key, Value::number(length as f64))
}

/// The key of index `index`, safe to hold while script runs. An index
/// past 2^32 - 2 is an interned string that nothing else may refer to, so
/// it is rooted; a loop that makes one per iteration resets the roots
/// (`roots_mark`, `reset_roots`).
#[inline]
fn key_at(cx: &mut Cx<'_>, index: u64) -> PropKey {
    if index < u64::from(u32::MAX) {
        return PropKey::Index(index as u32);
    }
    rooted_key(cx, index)
}

#[cold]
fn rooted_key(cx: &mut Cx<'_>, index: u64) -> PropKey {
    let key = cx.index_key(index);
    let value = cx.key_value(key);
    cx.root(value);
    key
}

/// A relative index argument (`at`, `with`): the index it names, if that
/// is inside `0..length`.
fn relative_index(cx: &mut Cx<'_>, value: Value, length: u64) -> JsResult<Option<u64>> {
    let relative = cx.to_integer_or_infinity(value)?;
    let actual = if relative >= 0.0 {
        relative
    } else {
        length as f64 + relative
    };
    if actual < 0.0 || actual >= length as f64 {
        return Ok(None);
    }
    Ok(Some(actual as u64))
}

/// 10.4.2.2 ArrayCreate with a length check.
fn array_create(cx: &mut Cx<'_>, length: u64) -> JsResult<ObjRef> {
    if length > u64::from(u32::MAX) {
        return Err(cx.range_error("Invalid array length"));
    }
    let array = cx.new_array(0);
    if length > 0 {
        // Holes in a dense block while that is small; the general path
        // makes a long empty array sparse.
        let heap = &mut cx.agent.heap;
        let i = heap.idx(array);
        if length > 1 << 18 || !heap.dense_set_len(i, length as u32) {
            set_length(cx, array, length)?;
        }
    }
    Ok(array)
}

/// ArrayCreate(length) for a result that is then filled from index 0 up
/// without a gap (`toSorted`, `toSpliced`, ...): the array starts empty
/// and grows as it is filled, which ends with the same array.
fn array_create_filled(cx: &mut Cx<'_>, length: u64) -> JsResult<ObjRef> {
    if length > u64::from(u32::MAX) {
        return Err(cx.range_error("Invalid array length"));
    }
    Ok(cx.new_array(length.min(1 << 16) as usize))
}

/// The script cannot go on: the heap refused to grow.
fn out_of_memory(cx: &mut Cx<'_>) -> Thrown {
    match cx.agent.heap.poison() {
        Some(why) => cx.poisoned(why),
        None => cx.terminate(Termination::OutOfMemory),
    }
}

/// Appends to a list of the engine (`Cx::new_list`).
fn list_push(cx: &mut Cx<'_>, list: ObjRef, value: Value) -> JsResult<()> {
    let heap = &mut cx.agent.heap;
    let i = heap.idx(list);
    let length = heap.dense_len(i);
    if length == u32::MAX || !heap.dense_set(i, length, value) {
        return Err(out_of_memory(cx));
    }
    Ok(())
}

fn list_len(cx: &Cx<'_>, list: ObjRef) -> u32 {
    let heap = &cx.agent.heap;
    heap.dense_len(heap.idx(list))
}

fn list_get(cx: &Cx<'_>, list: ObjRef, index: u32) -> Value {
    let heap = &cx.agent.heap;
    let value = heap.dense_get(heap.idx(list), index);
    if value.is_hole() {
        Value::UNDEFINED
    } else {
        value
    }
}

/// IfAbruptCloseIterator: closes the iterator of `record` because `error`
/// is on its way, and gives the error to return.
fn close_iterator(cx: &mut Cx<'_>, record: Value, error: Thrown) -> Thrown {
    if error != Thrown::Exception {
        return error;
    }
    let pending = cx.take_exception();
    cx.root(pending);
    match cx.iterator_close(record, true) {
        Ok(()) => cx.throw(pending),
        Err(stopped) => stopped,
    }
}

/// 23.1.3.2.1 ArraySpeciesCreate.
fn array_species_create(cx: &mut Cx<'_>, original: ObjRef, length: u64) -> JsResult<ObjRef> {
    if !cx.is_array(Value::object(original))? {
        return array_create(cx, length);
    }
    let constructor_key = PropKey::Key(cx.agent.names.constructor);
    let mut constructor = cx.get_of(original, constructor_key)?;
    if let Some(c) = constructor.as_object() {
        if cx.is_constructor(constructor) {
            // The Array of another realm counts as no constructor at all.
            let realm = cx.function_realm(c)?;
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

// ----- dense shortcuts -----

/// The record of `o` when it is an array whose elements are dense and
/// plain (its `length` is their count, holes included) and nothing on its
/// prototype chain has elements or is exotic: reading, adding and
/// removing its elements then cannot be seen by script, and holes read as
/// `undefined`. With `extend`, it must also take new elements.
fn plain_dense(cx: &Cx<'_>, o: ObjRef, extend: bool) -> Option<usize> {
    let heap = &cx.agent.heap;
    let i = heap.idx(o);
    let rec = &heap.objects[i];
    if i == 0 || rec.kind() != Kind::Array || rec.has(F_SPARSE) {
        return None;
    }
    if extend && (rec.has(F_K1) || rec.has(F_NONEXT)) {
        return None;
    }
    let mut proto = heap.prototype(i);
    for _ in 0..64 {
        let Some(p) = proto.as_object() else {
            return Some(i);
        };
        let pi = heap.idx(p);
        let pr = &heap.objects[pi];
        if pi == 0
            || pr.elems != 0
            || pr.has(F_SPARSE)
            || !matches!(pr.kind(), Kind::Ordinary | Kind::Array)
        {
            return None;
        }
        proto = heap.prototype(pi);
    }
    None
}

/// `indexOf` / `includes` over a plain dense array with a numeric (or no)
/// start: nothing the search does can be seen, so it reads the block.
fn search_dense(
    cx: &mut Cx<'_>,
    this: Value,
    args: Args,
    includes: bool,
) -> Option<JsResult<Option<u64>>> {
    let o = this.as_object()?;
    let from = if args.len() > 1 {
        args.get(cx, 1).as_number()?
    } else {
        0.0
    };
    let i = plain_dense(cx, o, false)?;
    let target = args.get(cx, 0);
    let len = cx.agent.heap.dense_len(i);
    let n = if from.is_nan() { 0.0 } else { from.trunc() };
    let start = if n >= 0.0 {
        if n >= f64::from(len) {
            return Some(Ok(None));
        }
        n as u32
    } else {
        let from_end = f64::from(len) + n;
        if from_end < 0.0 { 0 } else { from_end as u32 }
    };
    // Objects, booleans, null and undefined are equal only to themselves.
    let by_bits = target.is_object() || target.is_boolean() || target.is_nullish();
    for index in start..len {
        if index & 0xFFF == 0
            && let Err(stopped) = cx.tick()
        {
            return Some(Err(stopped));
        }
        let element = cx.agent.heap.dense_get(i, index);
        let found = if element.is_hole() {
            includes && target.is_undefined()
        } else if by_bits {
            element.bits() == target.bits()
        } else if includes {
            cx.same_value_zero(element, target)
        } else {
            cx.strict_equals(element, target)
        };
        if found {
            return Some(Ok(Some(u64::from(index))));
        }
    }
    Some(Ok(None))
}

/// `splice` on a plain dense array once the array of the removed elements
/// is made: the moves are one copy within the block. None when the
/// shortcut does not apply (nothing was done).
fn splice_dense(
    cx: &mut Cx<'_>,
    object: ObjRef,
    removed: ObjRef,
    (start, delete_count, length): (u64, u64, u64),
    args: Args,
) -> Option<JsResult<Value>> {
    let item_count = args.len().saturating_sub(2) as u64;
    let new_len = length - delete_count + item_count;
    if object == removed || new_len >= u64::from(u32::MAX) {
        return None;
    }
    let i = plain_dense(cx, object, item_count > delete_count)?;
    let heap = &cx.agent.heap;
    let r = heap.idx(removed);
    let rrec = &heap.objects[r];
    if heap.objects[i].has(F_K1)
        || u64::from(heap.dense_len(i)) != length
        || r == 0
        || rrec.kind() != Kind::Array
        || rrec.has(F_SPARSE)
        || rrec.has(F_K1)
        || (delete_count > 0 && rrec.has(F_NONEXT))
        || heap.array_len(r) != 0
    {
        return None;
    }
    let (start, del, len, items) = (
        start as usize,
        delete_count as usize,
        length as usize,
        item_count as usize,
    );
    let taken: Vec<Value> = heap.dense(i).get(start..start + del)?.to_vec();
    let heap = &mut cx.agent.heap;
    if del > 0 {
        if !heap.dense_set_len(r, del as u32) || heap.dense_mut(r).len() != del {
            return Some(Err(out_of_memory(cx)));
        }
        heap.dense_mut(r).copy_from_slice(&taken);
    }
    if items > del && !heap.dense_set_len(i, new_len as u32) {
        return Some(Err(out_of_memory(cx)));
    }
    let block = heap.dense_mut(i);
    if block.len() < len.max(new_len as usize) {
        return Some(Err(out_of_memory(cx)));
    }
    block.copy_within(start + del..len, start + items);
    if items < del {
        heap.dense_set_len(i, new_len as u32);
    }
    for k in 0..items {
        let value = args.get(cx, k + 2);
        cx.agent.heap.dense_set(i, (start + k) as u32, value);
    }
    Some(Ok(Value::object(removed)))
}

// ----- Array.prototype -----

fn push(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    if let Some(o) = this.as_object()
        && let Some(i) = plain_dense(cx, o, true)
    {
        let length = cx.agent.heap.dense_len(i);
        if u64::from(length) + (args.len() as u64) < u64::from(u32::MAX) {
            for index in 0..args.len() {
                let value = args.get(cx, index);
                if !cx.agent.heap.dense_set(i, length + index as u32, value) {
                    return Err(out_of_memory(cx));
                }
            }
            return Ok(Value::from_u32(length + args.len() as u32));
        }
    }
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
    if let Some(o) = this.as_object()
        && let Some(i) = plain_dense(cx, o, false)
        && !cx.agent.heap.objects[i].has(F_K1)
    {
        let heap = &mut cx.agent.heap;
        let length = heap.dense_len(i);
        if length == 0 {
            return Ok(Value::UNDEFINED);
        }
        let last = heap.dense_get(i, length - 1);
        heap.dense_set_len(i, length - 1);
        return Ok(if last.is_hole() { Value::UNDEFINED } else { last });
    }
    let object = cx.to_object(this)?;
    cx.root(Value::object(object));
    let length = cx.length_of(object)?;
    if length == 0 {
        set_length(cx, object, 0)?;
        return Ok(Value::UNDEFINED);
    }
    let key = key_at(cx, length - 1);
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
        let mark = cx.roots_mark();
        let from = key_at(cx, index);
        let to = key_at(cx, index - 1);
        if cx.has_property(object, from)? {
            let value = cx.get_of(object, from)?;
            cx.set_or_throw(object, to, value)?;
        } else {
            cx.delete_or_throw(object, to)?;
        }
        cx.reset_roots(mark);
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
            let mark = cx.roots_mark();
            let from = key_at(cx, index - 1);
            let to = key_at(cx, index + count - 1);
            if cx.has_property(object, from)? {
                let value = cx.get_of(object, from)?;
                cx.set_or_throw(object, to, value)?;
            } else {
                cx.delete_or_throw(object, to)?;
            }
            cx.reset_roots(mark);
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
        let (lower_key, upper_key) = (key_at(cx, lower), key_at(cx, upper));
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
        match (lower_exists, upper_exists) {
            (true, true) => {
                cx.set_or_throw(object, lower_key, upper_value)?;
                cx.set_or_throw(object, upper_key, lower_value)?;
            }
            (false, true) => {
                cx.set_or_throw(object, lower_key, upper_value)?;
                cx.delete_or_throw(object, upper_key)?;
            }
            (true, false) => {
                cx.delete_or_throw(object, lower_key)?;
                cx.set_or_throw(object, upper_key, lower_value)?;
            }
            (false, false) => {}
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
    cx.is_array(value)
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
    if let Some(found) = search_dense(cx, this, args, includes) {
        return found;
    }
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
    Visit,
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
        let mark = cx.roots_mark();
        let key = key_at(cx, index);
        if !cx.has_property(object, key)? {
            cx.tick()?;
            cx.reset_roots(mark);
            continue;
        }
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
    each(cx, this, args, Each::Visit)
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

/// 23.1.3.25 Array.prototype.reduceRight.
fn reduce_right(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let object = cx.to_object(this)?;
    let object_value = Value::object(object);
    cx.root(object_value);
    let length = cx.length_of(object)?;
    let function = callback(cx, args)?;
    // The next index to visit is `remaining - 1`.
    let mut remaining = length;
    let mut accumulator = Value::UNDEFINED;
    if args.len() >= 2 {
        accumulator = args.get(cx, 1);
    } else {
        let mut found = false;
        while remaining > 0 && !found {
            cx.tick()?;
            remaining -= 1;
            let key = cx.index_key(remaining);
            if cx.has_property(object, key)? {
                accumulator = cx.get_of(object, key)?;
                found = true;
            }
        }
        if !found {
            return Err(cx.type_error("Reduce of empty array with no initial value"));
        }
    }
    while remaining > 0 {
        remaining -= 1;
        let mark = cx.roots_mark();
        cx.root(accumulator);
        let key = cx.index_key(remaining);
        if cx.has_property(object, key)? {
            let element = cx.get_of(object, key)?;
            accumulator = cx.call(
                function,
                Value::UNDEFINED,
                &[
                    accumulator,
                    element,
                    Value::number(remaining as f64),
                    object_value,
                ],
            )?;
        } else {
            cx.tick()?;
        }
        cx.reset_roots(mark);
    }
    Ok(accumulator)
}

/// 23.1.3.1 Array.prototype.at.
fn at(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let object = cx.to_object(this)?;
    cx.root(Value::object(object));
    let length = cx.length_of(object)?;
    match relative_index(cx, args.get(cx, 0), length)? {
        Some(index) => {
            let key = cx.index_key(index);
            cx.get_of(object, key)
        }
        None => Ok(Value::UNDEFINED),
    }
}

/// 23.1.3.4 Array.prototype.copyWithin.
fn copy_within(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let object = cx.to_object(this)?;
    cx.root(Value::object(object));
    let length = cx.length_of(object)?;
    let to = cx.to_relative_index(args.get(cx, 0), length, 0)?;
    let from = cx.to_relative_index(args.get(cx, 1), length, 0)?;
    let end = cx.to_relative_index(args.get(cx, 2), length, length)?;
    let mut count = end.saturating_sub(from).min(length - to);
    // Overlapping with the target ahead: copy from the top down.
    let backward = from < to && to < from + count;
    let (mut from, mut to) = if backward && count > 0 {
        (from + count - 1, to + count - 1)
    } else {
        (from, to)
    };
    while count > 0 {
        cx.tick()?;
        let mark = cx.roots_mark();
        let from_key = key_at(cx, from);
        let to_key = key_at(cx, to);
        if cx.has_property(object, from_key)? {
            let value = cx.get_of(object, from_key)?;
            cx.set_or_throw(object, to_key, value)?;
        } else {
            cx.delete_or_throw(object, to_key)?;
        }
        cx.reset_roots(mark);
        count -= 1;
        if backward {
            // After the last element these are not used again.
            from = from.wrapping_sub(1);
            to = to.wrapping_sub(1);
        } else {
            from += 1;
            to += 1;
        }
    }
    Ok(Value::object(object))
}

/// 23.1.3.7 Array.prototype.fill.
fn fill(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let object = cx.to_object(this)?;
    cx.root(Value::object(object));
    let length = cx.length_of(object)?;
    let value = args.get(cx, 0);
    let start = cx.to_relative_index(args.get(cx, 1), length, 0)?;
    let end = cx.to_relative_index(args.get(cx, 2), length, length)?;
    for index in start..end {
        cx.tick()?;
        let key = cx.index_key(index);
        cx.set_or_throw(object, key, value)?;
    }
    Ok(Value::object(object))
}

/// 23.1.3.9 to 23.1.3.12: `find`, `findIndex`, `findLast` and
/// `findLastIndex` (23.1.3.12.1 FindViaPredicate).
fn find_via_predicate(
    cx: &mut Cx<'_>,
    this: Value,
    args: Args,
    from_end: bool,
    want_index: bool,
) -> JsResult<Value> {
    let object = cx.to_object(this)?;
    let object_value = Value::object(object);
    cx.root(object_value);
    let length = cx.length_of(object)?;
    let predicate = callback(cx, args)?;
    let this_arg = args.get(cx, 1);
    for step in 0..length {
        let index = if from_end { length - 1 - step } else { step };
        let mark = cx.roots_mark();
        let key = cx.index_key(index);
        let element = cx.get_of(object, key)?;
        cx.root(element);
        let index_value = Value::number(index as f64);
        let result = cx.call(predicate, this_arg, &[element, index_value, object_value])?;
        if cx.to_boolean(result) {
            return Ok(if want_index { index_value } else { element });
        }
        cx.reset_roots(mark);
    }
    Ok(if want_index {
        Value::int(-1)
    } else {
        Value::UNDEFINED
    })
}

fn find(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    find_via_predicate(cx, this, args, false, false)
}

fn find_index(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    find_via_predicate(cx, this, args, false, true)
}

fn find_last(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    find_via_predicate(cx, this, args, true, false)
}

fn find_last_index(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    find_via_predicate(cx, this, args, true, true)
}

/// 23.1.3.13.1 FlattenIntoArray. `source` and `target` are kept alive by
/// the caller; `mapper` is the function of `flatMap` with its `this`.
fn flatten_into(
    cx: &mut Cx<'_>,
    target: ObjRef,
    source: ObjRef,
    source_length: u64,
    start: u64,
    depth: f64,
    mapper: Option<(Value, Value)>,
) -> JsResult<u64> {
    cx.check_stack()?;
    let mut target_index = start;
    for source_index in 0..source_length {
        cx.tick()?;
        let mark = cx.roots_mark();
        let key = key_at(cx, source_index);
        if cx.has_property(source, key)? {
            let mut element = cx.get_of(source, key)?;
            if let Some((function, this_arg)) = mapper {
                element = cx.call(
                    function,
                    this_arg,
                    &[
                        element,
                        Value::number(source_index as f64),
                        Value::object(source),
                    ],
                )?;
            }
            let should_flatten = depth > 0.0 && cx.is_array(element)?;
            if should_flatten && let Some(inner) = element.as_object() {
                cx.root(element);
                let inner_length = cx.length_of(inner)?;
                // Infinity stays infinity.
                target_index = flatten_into(
                    cx,
                    target,
                    inner,
                    inner_length,
                    target_index,
                    depth - 1.0,
                    None,
                )?;
            } else {
                if target_index >= MAX_SAFE_INTEGER {
                    return Err(cx.type_error("Array length past 2^53 - 1"));
                }
                let to = cx.index_key(target_index);
                cx.create_data_property_or_throw(target, to, element)?;
                target_index += 1;
            }
        }
        cx.reset_roots(mark);
    }
    Ok(target_index)
}

/// 23.1.3.13 Array.prototype.flat.
fn flat(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let object = cx.to_object(this)?;
    cx.root(Value::object(object));
    let length = cx.length_of(object)?;
    let depth = args.get(cx, 0);
    let depth = if depth.is_undefined() {
        1.0
    } else {
        cx.to_integer_or_infinity(depth)?.max(0.0)
    };
    let result = array_species_create(cx, object, 0)?;
    cx.root(Value::object(result));
    flatten_into(cx, result, object, length, 0, depth, None)?;
    Ok(Value::object(result))
}

/// 23.1.3.14 Array.prototype.flatMap.
fn flat_map(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let object = cx.to_object(this)?;
    cx.root(Value::object(object));
    let length = cx.length_of(object)?;
    let function = callback(cx, args)?;
    let this_arg = args.get(cx, 1);
    let result = array_species_create(cx, object, 0)?;
    cx.root(Value::object(result));
    flatten_into(
        cx,
        result,
        object,
        length,
        0,
        1.0,
        Some((function, this_arg)),
    )?;
    Ok(Value::object(result))
}

/// The start and the count of deleted (skipped) elements of `splice` and
/// `toSpliced`, from their first two arguments (steps 3 to 10 of
/// 23.1.3.31).
fn splice_range(cx: &mut Cx<'_>, args: Args, length: u64) -> JsResult<(u64, u64)> {
    let start = cx.to_relative_index(args.get(cx, 0), length, 0)?;
    let count = match args.len() {
        0 => 0,
        1 => length - start,
        _ => {
            let wanted = cx.to_integer_or_infinity(args.get(cx, 1))?;
            let most = length - start;
            if wanted <= 0.0 {
                0
            } else if wanted >= most as f64 {
                most
            } else {
                wanted as u64
            }
        }
    };
    Ok((start, count))
}

/// 23.1.3.31 Array.prototype.splice.
fn splice(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let object = cx.to_object(this)?;
    cx.root(Value::object(object));
    let length = cx.length_of(object)?;
    let (start, delete_count) = splice_range(cx, args, length)?;
    let item_count = args.len().saturating_sub(2) as u64;
    if length - delete_count + item_count > MAX_SAFE_INTEGER {
        return Err(cx.type_error("Array length past 2^53 - 1"));
    }
    let removed = array_species_create(cx, object, delete_count)?;
    cx.root(Value::object(removed));
    if let Some(done) = splice_dense(cx, object, removed, (start, delete_count, length), args) {
        return done;
    }
    for k in 0..delete_count {
        cx.tick()?;
        let mark = cx.roots_mark();
        let from = key_at(cx, start + k);
        if cx.has_property(object, from)? {
            let value = cx.get_of(object, from)?;
            let to = cx.index_key(k);
            cx.create_data_property_or_throw(removed, to, value)?;
        }
        cx.reset_roots(mark);
    }
    set_length(cx, removed, delete_count)?;
    if item_count < delete_count {
        // The tail moves down.
        for k in start..length - delete_count {
            cx.tick()?;
            let mark = cx.roots_mark();
            let from = key_at(cx, k + delete_count);
            let to = key_at(cx, k + item_count);
            if cx.has_property(object, from)? {
                let value = cx.get_of(object, from)?;
                cx.set_or_throw(object, to, value)?;
            } else {
                cx.delete_or_throw(object, to)?;
            }
            cx.reset_roots(mark);
        }
        let mut k = length;
        while k > length - delete_count + item_count {
            cx.tick()?;
            let key = cx.index_key(k - 1);
            cx.delete_or_throw(object, key)?;
            k -= 1;
        }
    } else if item_count > delete_count {
        // The tail moves up, from the top down.
        let mut k = length - delete_count;
        while k > start {
            cx.tick()?;
            let mark = cx.roots_mark();
            let from = key_at(cx, k + delete_count - 1);
            let to = key_at(cx, k + item_count - 1);
            if cx.has_property(object, from)? {
                let value = cx.get_of(object, from)?;
                cx.set_or_throw(object, to, value)?;
            } else {
                cx.delete_or_throw(object, to)?;
            }
            cx.reset_roots(mark);
            k -= 1;
        }
    }
    for index in 2..args.len() {
        let key = cx.index_key(start + (index - 2) as u64);
        let value = args.get(cx, index);
        cx.set_or_throw(object, key, value)?;
    }
    set_length(cx, object, length - delete_count + item_count)?;
    Ok(Value::object(removed))
}

/// 23.1.3.35 Array.prototype.toSpliced.
fn to_spliced(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let object = cx.to_object(this)?;
    cx.root(Value::object(object));
    let length = cx.length_of(object)?;
    let (start, skip_count) = splice_range(cx, args, length)?;
    let insert_count = args.len().saturating_sub(2) as u64;
    let new_length = length - skip_count + insert_count;
    if new_length > MAX_SAFE_INTEGER {
        return Err(cx.type_error("Array length past 2^53 - 1"));
    }
    let result = array_create_filled(cx, new_length)?;
    cx.root(Value::object(result));
    // From here on every index is below 2^32 - 1, except those read
    // from the source.
    let mut i = 0u64;
    while i < start {
        cx.tick()?;
        let key = cx.index_key(i);
        let value = cx.get_of(object, key)?;
        cx.create_data_property_or_throw(result, key, value)?;
        i += 1;
    }
    for index in 2..args.len() {
        let key = cx.index_key(i);
        let value = args.get(cx, index);
        cx.create_data_property_or_throw(result, key, value)?;
        i += 1;
    }
    let mut r = start + skip_count;
    while i < new_length {
        cx.tick()?;
        let from = cx.index_key(r);
        let value = cx.get_of(object, from)?;
        let key = cx.index_key(i);
        cx.create_data_property_or_throw(result, key, value)?;
        i += 1;
        r += 1;
    }
    Ok(Value::object(result))
}

/// 23.1.3.33 Array.prototype.toReversed.
fn to_reversed(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let object = cx.to_object(this)?;
    cx.root(Value::object(object));
    let length = cx.length_of(object)?;
    let result = array_create_filled(cx, length)?;
    cx.root(Value::object(result));
    for k in 0..length {
        cx.tick()?;
        let from = cx.index_key(length - k - 1);
        let value = cx.get_of(object, from)?;
        let key = cx.index_key(k);
        cx.create_data_property_or_throw(result, key, value)?;
    }
    Ok(Value::object(result))
}

/// 23.1.3.39 Array.prototype.with.
fn with(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let object = cx.to_object(this)?;
    cx.root(Value::object(object));
    let length = cx.length_of(object)?;
    let Some(index) = relative_index(cx, args.get(cx, 0), length)? else {
        return Err(cx.range_error("Invalid index"));
    };
    let result = array_create_filled(cx, length)?;
    cx.root(Value::object(result));
    let replacement = args.get(cx, 1);
    for k in 0..length {
        cx.tick()?;
        let key = cx.index_key(k);
        let value = if k == index {
            replacement
        } else {
            cx.get_of(object, key)?
        };
        cx.create_data_property_or_throw(result, key, value)?;
    }
    Ok(Value::object(result))
}

/// 23.1.3.32 Array.prototype.toLocaleString (ECMA-402 19.5.1: the
/// locales and options go to each element's `toLocaleString`).
fn to_locale_string(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let locales = args.get(cx, 0);
    let options = args.get(cx, 1);
    let object = cx.to_object(this)?;
    cx.root(Value::object(object));
    let length = cx.length_of(object)?;
    let method = cx.key("toLocaleString");
    let method_name = cx.key_value(method);
    cx.root(method_name);
    let limit = cx.agent.limits.max_string_length as usize;
    let mut out: Vec<u16> = Vec::new();
    for index in 0..length {
        cx.tick()?;
        if index > 0 {
            out.push(u16::from(b','));
        }
        let key = cx.index_key(index);
        let element = cx.get_of(object, key)?;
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

// ----- sorting -----

/// 23.1.3.30.1 SortIndexedProperties, the collecting part: the values of
/// the elements below `length` (those that exist, with `skip_holes`), in
/// a list of the engine that the caller's roots keep alive, without the
/// undefined ones, which are counted. SortCompare puts undefined after
/// everything else without asking the comparator, so they need no
/// sorting.
fn collect_sort_items(
    cx: &mut Cx<'_>,
    object: ObjRef,
    length: u64,
    skip_holes: bool,
) -> JsResult<(ObjRef, u64)> {
    let items = cx.new_list(&[]);
    cx.root(Value::object(items));
    let mut undefined = 0u64;
    for index in 0..length {
        cx.tick()?;
        let key = cx.index_key(index);
        if skip_holes && !cx.has_property(object, key)? {
            continue;
        }
        let value = cx.get_of(object, key)?;
        if value.is_undefined() {
            undefined += 1;
        } else {
            list_push(cx, items, value)?;
        }
    }
    Ok((items, undefined))
}

/// How the items of a sort are compared.
#[derive(Clone, Copy)]
enum SortBy {
    /// By the function given to `sort`.
    Comparator(Value),
    /// By their strings. The list has the string of every item whose
    /// string can be known without running script; the others (objects,
    /// and symbols, which throw) are converted at each comparison.
    Strings(ObjRef),
}

/// The string an item is sorted by when there is no comparator.
fn sort_string(cx: &mut Cx<'_>, items: ObjRef, strings: ObjRef, index: u32) -> JsResult<Value> {
    let known = list_get(cx, strings, index);
    if known.is_string() {
        return Ok(known);
    }
    let item = list_get(cx, items, index);
    Ok(Value::string(cx.to_string(item)?))
}

/// 23.1.3.30.2 CompareArrayElements for two items that are not
/// undefined: must `a` come after `b`?
fn sorts_after(cx: &mut Cx<'_>, items: ObjRef, by: SortBy, a: u32, b: u32) -> JsResult<bool> {
    match by {
        SortBy::Comparator(function) => {
            let (x, y) = (list_get(cx, items, a), list_get(cx, items, b));
            let result = cx.call(function, Value::UNDEFINED, &[x, y])?;
            // NaN compares as equal.
            Ok(cx.to_number(result)? > 0.0)
        }
        SortBy::Strings(strings) => {
            cx.tick()?;
            let mark = cx.roots_mark();
            let x = sort_string(cx, items, strings, a)?;
            cx.root(x);
            let y = sort_string(cx, items, strings, b)?;
            cx.root(y);
            let order = cx.compare(x, y)?;
            cx.reset_roots(mark);
            Ok(order == Some(Ordering::Greater))
        }
    }
}

/// Sorts the items of the list: the order to read them in. A stable merge
/// sort over indices. Whatever the comparator answers (it may be
/// inconsistent, and it may change the array being sorted, which is not
/// looked at again until the sort is over), every step is bounded by the
/// number of items; an error of the comparator ends the sort at once.
fn sorted_order(cx: &mut Cx<'_>, items: ObjRef, comparator: Value) -> JsResult<Vec<u32>> {
    let count = list_len(cx, items);
    let n = count as usize;
    let mut order: Vec<u32> = Vec::new();
    let mut other: Vec<u32> = Vec::new();
    if order.try_reserve_exact(n).is_err() || other.try_reserve_exact(n).is_err() {
        return Err(out_of_memory(cx));
    }
    order.extend(0..count);
    if n < 2 {
        return Ok(order);
    }
    other.resize(n, 0);
    let by = if comparator.is_undefined() {
        let strings = cx.new_list(&[]);
        cx.root(Value::object(strings));
        for index in 0..count {
            cx.tick()?;
            let item = list_get(cx, items, index);
            let known = if item.is_string() {
                item
            } else if item.is_object() || item.as_symbol().is_some() {
                Value::UNDEFINED
            } else {
                Value::string(cx.to_string(item)?)
            };
            list_push(cx, strings, known)?;
        }
        SortBy::Strings(strings)
    } else {
        SortBy::Comparator(comparator)
    };
    let mut width = 1usize;
    while width < n {
        let mut start = 0usize;
        while start < n {
            let middle = start.saturating_add(width).min(n);
            let end = middle.saturating_add(width).min(n);
            merge_runs(cx, items, by, &order, &mut other, (start, middle, end))?;
            start = end;
        }
        std::mem::swap(&mut order, &mut other);
        width = width.saturating_mul(2);
    }
    Ok(order)
}

/// Merges the sorted runs `start..middle` and `middle..end` of `from`
/// into `to`. On equal items the left run goes first, which keeps the
/// sort stable.
fn merge_runs(
    cx: &mut Cx<'_>,
    items: ObjRef,
    by: SortBy,
    from: &[u32],
    to: &mut [u32],
    (start, middle, end): (usize, usize, usize),
) -> JsResult<()> {
    let (Some(left), Some(right), Some(out)) = (
        from.get(start..middle),
        from.get(middle..end),
        to.get_mut(start..end),
    ) else {
        return Ok(());
    };
    // Already in order (sorted input, mostly): one comparison instead of
    // a merge.
    if let (Some(&last), Some(&first)) = (left.last(), right.first())
        && !sorts_after(cx, items, by, last, first)?
    {
        for (slot, &index) in out.iter_mut().zip(left.iter().chain(right)) {
            *slot = index;
        }
        return Ok(());
    }
    let (mut i, mut j) = (0usize, 0usize);
    for slot in out.iter_mut() {
        *slot = match (left.get(i), right.get(j)) {
            (Some(&a), Some(&b)) => {
                if sorts_after(cx, items, by, a, b)? {
                    j += 1;
                    b
                } else {
                    i += 1;
                    a
                }
            }
            (Some(&a), None) => {
                i += 1;
                a
            }
            (None, Some(&b)) => {
                j += 1;
                b
            }
            (None, None) => break,
        };
    }
    Ok(())
}

fn sort_comparator(cx: &mut Cx<'_>, args: Args) -> JsResult<Value> {
    let comparator = args.get(cx, 0);
    if !comparator.is_undefined() && !cx.is_callable(comparator) {
        return Err(cx.type_error("The comparison function must be either a function or undefined"));
    }
    Ok(comparator)
}

/// 23.1.3.30 Array.prototype.sort.
fn sort(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let comparator = sort_comparator(cx, args)?;
    let object = cx.to_object(this)?;
    cx.root(Value::object(object));
    let length = cx.length_of(object)?;
    let (items, undefined) = collect_sort_items(cx, object, length, true)?;
    let order = sorted_order(cx, items, comparator)?;
    let mut j = 0u64;
    for &index in &order {
        let value = list_get(cx, items, index);
        let key = cx.index_key(j);
        cx.set_or_throw(object, key, value)?;
        j += 1;
    }
    for _ in 0..undefined {
        cx.tick()?;
        let key = cx.index_key(j);
        cx.set_or_throw(object, key, Value::UNDEFINED)?;
        j += 1;
    }
    // As many holes as there were, at the end.
    while j < length {
        cx.tick()?;
        let key = cx.index_key(j);
        if cx.has_property(object, key)? {
            cx.delete_or_throw(object, key)?;
        }
        j += 1;
    }
    Ok(Value::object(object))
}

/// 23.1.3.34 Array.prototype.toSorted.
fn to_sorted(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let comparator = sort_comparator(cx, args)?;
    let object = cx.to_object(this)?;
    cx.root(Value::object(object));
    let length = cx.length_of(object)?;
    let result = array_create_filled(cx, length)?;
    cx.root(Value::object(result));
    let (items, undefined) = collect_sort_items(cx, object, length, false)?;
    let order = sorted_order(cx, items, comparator)?;
    let mut j = 0u64;
    for &index in &order {
        let value = list_get(cx, items, index);
        let key = cx.index_key(j);
        cx.create_data_property_or_throw(result, key, value)?;
        j += 1;
    }
    for _ in 0..undefined {
        cx.tick()?;
        let key = cx.index_key(j);
        cx.create_data_property_or_throw(result, key, Value::UNDEFINED)?;
        j += 1;
    }
    Ok(Value::object(result))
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
    match array_iterator_step(cx, iterator)? {
        Some(value) => Ok(iter_result(cx, value, false)),
        None => Ok(iter_result(cx, Value::UNDEFINED, true)),
    }
}

/// One step of an array iterator: the value `next` would put in its
/// result, or `None` when done. `Cx::iterator_step` calls it directly for
/// the original `next`, which saves the result object (unobservable: a
/// fresh result has only own data properties).
pub(crate) fn array_iterator_step(cx: &mut Cx<'_>, iterator: ObjRef) -> JsResult<Option<Value>> {
    let heap = &cx.agent.heap;
    let target = heap.slot(iterator, 0);
    let Some(object) = target.as_object() else {
        // Exhausted earlier.
        return Ok(None);
    };
    let index = heap.slot(iterator, 1).as_number().unwrap_or(0.0) as u64;
    let kind = heap.slot(iterator, 2).as_int().unwrap_or(1);
    // 23.1.5.1 step 2.b.ii: a typed array's length, or an error when it
    // is detached or out of bounds.
    let length = if heap.kind(object) == Kind::TypedArray {
        match cx.ta_length(object) {
            Some(len) => len as u64,
            None => {
                return Err(cx.type_error("Cannot iterate a detached or out-of-bounds typed array"));
            }
        }
    } else {
        cx.length_of(object)?
    };
    if index >= length {
        cx.agent.heap.set_slot(iterator, 0, Value::UNDEFINED);
        return Ok(None);
    }
    cx.agent
        .heap
        .set_slot(iterator, 1, Value::number((index + 1) as f64));
    let index_value = Value::number(index as f64);
    if kind == 0 {
        return Ok(Some(index_value));
    }
    let key = cx.index_key(index);
    let element = cx.get(object, key, target)?;
    if kind == 1 {
        return Ok(Some(element));
    }
    let pair = cx.array_from(&[index_value, element]);
    Ok(Some(Value::object(pair)))
}
