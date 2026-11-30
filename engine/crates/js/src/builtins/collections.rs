//! `Map`, `Set`, `WeakMap`, `WeakSet` and their iterators (ECMA-262 24.1–24.4,
//! ES2025 Set Methods, ES2026 Upsert `getOrInsert`/`getOrInsertComputed`).

use super::{define_tag, iter_result};
use crate::heap::collection::canonicalize_key;
use crate::heap::shape::ATTR_HIDDEN;
use crate::heap::{Kind, PropKey, WellKnown};
use crate::value::{ObjRef, Value};
use crate::vm::native::{Args, NativeSpec};
use crate::vm::{Cx, Intrinsic, JsResult, Termination};

/// 2^53 - 1, maximum index for `GroupBy`.
const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;

// ===== Shared helpers =====

static SPECIES: NativeSpec = NativeSpec::function("[Symbol.species]", 0, species);

fn species(_cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    Ok(this)
}

#[inline]
fn charge_skipped(cx: &mut Cx<'_>, skipped: u32) -> JsResult<()> {
    if skipped >= 64 {
        cx.agent.budget -= i64::from(skipped / 64);
        if cx.agent.budget <= 0 {
            cx.tick()?;
        }
    }
    Ok(())
}

#[inline]
fn check_poison(cx: &mut Cx<'_>) -> JsResult<()> {
    if let Some(why) = cx.agent.heap.poison() {
        return Err(cx.poisoned(why));
    }
    Ok(())
}

/// 24.1.1.2 `AddEntriesFromIterable ( target, iterable, adder )`.
fn add_entries_from_iterable(
    cx: &mut Cx<'_>,
    target: Value,
    iterable: Value,
    adder: Value,
) -> JsResult<Value> {
    cx.iterate(iterable, &mut |cx, entry| {
        let Some(pair) = entry.as_object() else {
            return Err(cx.type_error("Iterator value is not an entry object"));
        };
        let k = cx.get(pair, PropKey::Index(0), entry)?;
        cx.root(k);
        let v = cx.get(pair, PropKey::Index(1), entry)?;
        cx.call(adder, target, &[k, v])?;
        Ok(())
    })?;
    Ok(target)
}

// =========================================================================
// Map (24.1) & %MapIteratorPrototype% (24.1.5.2)
// =========================================================================

static MAP_CTOR: NativeSpec = NativeSpec::constructor("Map", 0, map_construct);
static MAP_STATICS: &[NativeSpec] = &[NativeSpec::function("groupBy", 2, map_group_by)];
static MAP_SIZE: NativeSpec = NativeSpec::function("size", 0, map_size);
static MAP_ENTRIES: NativeSpec = NativeSpec::function("entries", 0, map_entries);
static MAP_PROTOTYPE: &[NativeSpec] = &[
    NativeSpec::function("clear", 0, map_clear),
    NativeSpec::function("delete", 1, map_delete),
    NativeSpec::function("forEach", 1, map_for_each),
    NativeSpec::function("get", 1, map_get),
    NativeSpec::function("getOrInsert", 2, map_get_or_insert),
    NativeSpec::function("getOrInsertComputed", 2, map_get_or_insert_computed),
    NativeSpec::function("has", 1, map_has),
    NativeSpec::function("keys", 0, map_keys),
    NativeSpec::function("set", 2, map_set),
    NativeSpec::function("values", 0, map_values),
];
static MAP_ITER_NEXT: &[NativeSpec] = &[NativeSpec::function("next", 0, map_iterator_next)];

pub(super) fn create_map(cx: &mut Cx<'_>) {
    let proto = cx.new_object();
    cx.set_intrinsic(Intrinsic::MapPrototype, proto);
    let constructor = cx.make_constructor(&MAP_CTOR, proto);
    cx.set_intrinsic(Intrinsic::Map, constructor);
    cx.define_functions(constructor, MAP_STATICS);
    cx.define_accessor(constructor, WellKnown::Species.key(), Some(&SPECIES), None);

    cx.define_functions(proto, MAP_PROTOTYPE);
    let size_key = cx.key("size");
    cx.define_accessor(proto, size_key, Some(&MAP_SIZE), None);
    // 24.1.3.12 Map.prototype[@@iterator] is the same function object as Map.prototype.entries.
    let entries_fn = cx.native_function(&MAP_ENTRIES);
    cx.define_value(proto, "entries", Value::object(entries_fn), ATTR_HIDDEN);
    cx.define_direct(
        proto,
        WellKnown::Iterator.key(),
        Value::object(entries_fn),
        ATTR_HIDDEN,
    );
    define_tag(cx, proto, "Map");

    let iter_proto = cx.intrinsic(Intrinsic::IteratorPrototype);
    let map_iter_proto = cx.new_object_with_proto(Value::object(iter_proto));
    cx.define_functions(map_iter_proto, MAP_ITER_NEXT);
    define_tag(cx, map_iter_proto, "Map Iterator");
    cx.set_intrinsic(Intrinsic::MapIteratorPrototype, map_iter_proto);
}

#[inline]
fn require_map(cx: &mut Cx<'_>, this: Value, method: &str) -> JsResult<u32> {
    if let Some(obj) = this.as_object()
        && let Some(id) = cx.agent.heap.map_id(obj)
    {
        return Ok(id);
    }
    Err(cx.type_error(&format!(
        "Method Map.prototype.{method} called on incompatible receiver"
    )))
}

/// 24.1.1.1 `Map ( [ iterable ] )`.
fn map_construct(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    if !args.is_construct() {
        return Err(cx.type_error("Constructor Map requires 'new'"));
    }
    let proto = cx.prototype_from_constructor(args.new_target, Intrinsic::MapPrototype)?;
    let map = cx.agent.heap.alloc_map(Value::object(proto));
    check_poison(cx)?;
    let map_val = Value::object(map);
    let iterable = args.get(cx, 0);
    if iterable.is_nullish() {
        return Ok(map_val);
    }
    cx.root(map_val);
    let set_key = PropKey::Key(cx.agent.names.set);
    let adder = cx.get(map, set_key, map_val)?;
    if !cx.is_callable(adder) {
        return Err(cx.type_error("Map.prototype.set is not a function"));
    }
    cx.root(adder);
    add_entries_from_iterable(cx, map_val, iterable, adder)
}

/// 24.1.2.1 `Map.groupBy ( items, callback )` with 7.3.35 `GroupBy ( items, callback, collection )`.
fn map_group_by(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let items = args.get(cx, 0);
    if items.is_nullish() {
        return Err(cx.type_error("Map.groupBy called on null or undefined"));
    }
    let callback = args.get(cx, 1);
    if !cx.is_callable(callback) {
        return Err(cx.type_error("Map.groupBy: callback is not a function"));
    }
    let proto = cx.intrinsic(Intrinsic::MapPrototype);
    let result = cx.agent.heap.alloc_map(Value::object(proto));
    check_poison(cx)?;
    let Some(result_id) = cx.agent.heap.map_id(result) else {
        return Err(cx.terminate(Termination::OutOfMemory));
    };
    cx.root(Value::object(result));

    let mut k = 0u64;
    cx.iterate(items, &mut |cx, value| {
        if k >= MAX_SAFE_INTEGER {
            return Err(cx.type_error("Too many items"));
        }
        let key = cx.call(
            callback,
            Value::UNDEFINED,
            &[value, Value::number(k as f64)],
        )?;
        let key = canonicalize_key(key);
        cx.root(key);
        if let Some(existing) = cx.agent.heap.map_get(result_id, key)
            && let Some(group) = existing.as_object()
        {
            let length = cx.length_of(group)?;
            let index = cx.index_key(length);
            cx.create_data_property_or_throw(group, index, value)?;
        } else {
            let group = cx.array_from(&[value]);
            cx.agent.heap.map_set(result_id, key, Value::object(group));
            check_poison(cx)?;
        }
        k += 1;
        Ok(())
    })?;
    Ok(Value::object(result))
}

/// 24.1.3.10 `get Map.prototype.size`.
fn map_size(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let id = require_map(cx, this, "size")?;
    Ok(Value::from_usize(cx.agent.heap.map_size(id)))
}

/// 24.1.3.1 `Map.prototype.clear ( )`.
fn map_clear(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let id = require_map(cx, this, "clear")?;
    cx.agent.heap.map_clear(id);
    Ok(Value::UNDEFINED)
}

/// 24.1.3.3 `Map.prototype.delete ( key )`.
fn map_delete(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let id = require_map(cx, this, "delete")?;
    let removed = cx.agent.heap.map_delete(id, args.get(cx, 0));
    Ok(Value::boolean(removed))
}

/// 24.1.3.6 `Map.prototype.get ( key )`.
fn map_get(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let id = require_map(cx, this, "get")?;
    Ok(cx
        .agent
        .heap
        .map_get(id, args.get(cx, 0))
        .unwrap_or(Value::UNDEFINED))
}

/// 24.1.3.7 `Map.prototype.has ( key )`.
fn map_has(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let id = require_map(cx, this, "has")?;
    Ok(Value::boolean(cx.agent.heap.map_has(id, args.get(cx, 0))))
}

/// 24.1.3.9 `Map.prototype.set ( key, value )`.
fn map_set(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let id = require_map(cx, this, "set")?;
    cx.agent
        .heap
        .map_set(id, args.get(cx, 0), args.get(cx, 1));
    check_poison(cx)?;
    Ok(this)
}

/// ES2026 `Map.prototype.getOrInsert ( key, value )`.
fn map_get_or_insert(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let id = require_map(cx, this, "getOrInsert")?;
    let key = canonicalize_key(args.get(cx, 0));
    if let Some(existing) = cx.agent.heap.map_get(id, key) {
        return Ok(existing);
    }
    let value = args.get(cx, 1);
    cx.agent.heap.map_set(id, key, value);
    check_poison(cx)?;
    Ok(value)
}

/// ES2026 `Map.prototype.getOrInsertComputed ( key, callback )`.
fn map_get_or_insert_computed(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let id = require_map(cx, this, "getOrInsertComputed")?;
    let callback = args.get(cx, 1);
    if !cx.is_callable(callback) {
        return Err(cx.type_error("Map.prototype.getOrInsertComputed: callback is not a function"));
    }
    let key = canonicalize_key(args.get(cx, 0));
    if let Some(existing) = cx.agent.heap.map_get(id, key) {
        return Ok(existing);
    }
    let value = cx.call(callback, Value::UNDEFINED, &[key])?;
    cx.agent.heap.map_set(id, key, value);
    check_poison(cx)?;
    Ok(value)
}

/// 24.1.3.5 `Map.prototype.forEach ( callbackfn [ , thisArg ] )`.
fn map_for_each(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let id = require_map(cx, this, "forEach")?;
    let callback = args.get(cx, 0);
    if !cx.is_callable(callback) {
        return Err(cx.type_error("Map.prototype.forEach: callback is not a function"));
    }
    let this_arg = args.get(cx, 1);
    if !cx.agent.heap.map_push_foreach(id) {
        check_poison(cx)?;
        return Ok(Value::UNDEFINED);
    }
    let result = loop {
        let (next, skipped) = cx.agent.heap.map_step_foreach(id);
        if let Err(e) = charge_skipped(cx, skipped) {
            break Err(e);
        }
        let Some((k, v)) = next else {
            break Ok(Value::UNDEFINED);
        };
        if let Err(e) = cx.call(callback, this_arg, &[v, k, this]) {
            break Err(e);
        }
    };
    cx.agent.heap.map_pop_foreach(id);
    result
}

/// 24.1.5.1 `CreateMapIterator ( map, kind )`. `kind`: 0 keys, 1 values, 2 entries.
fn create_map_iterator(cx: &mut Cx<'_>, this: Value, kind: i32, method: &str) -> JsResult<Value> {
    let id = require_map(cx, this, method)?;
    let proto = cx.intrinsic(Intrinsic::MapIteratorPrototype);
    let iterator = cx.new_object_of(Kind::MapIterator, Value::object(proto), 3);
    check_poison(cx)?;
    let heap = &mut cx.agent.heap;
    heap.set_slot(iterator, 0, this);
    heap.set_slot(iterator, 1, Value::raw(0));
    heap.set_slot(iterator, 2, Value::int(kind));
    heap.map_register_iterator(id, iterator);
    check_poison(cx)?;
    Ok(Value::object(iterator))
}

fn map_keys(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    create_map_iterator(cx, this, 0, "keys")
}

fn map_values(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    create_map_iterator(cx, this, 1, "values")
}

fn map_entries(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    create_map_iterator(cx, this, 2, "entries")
}

/// 24.1.5.2.1 `%MapIteratorPrototype%.next ( )`.
fn map_iterator_next(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let iterator = match this.as_object() {
        Some(o) if cx.agent.heap.kind(o) == Kind::MapIterator => o,
        _ => {
            return Err(
                cx.type_error("Method Map Iterator.prototype.next called on incompatible receiver")
            );
        }
    };
    let target = cx.agent.heap.slot(iterator, 0);
    let Some(map_obj) = target.as_object() else {
        return Ok(iter_result(cx, Value::UNDEFINED, true));
    };
    let Some(id) = cx.agent.heap.map_id(map_obj) else {
        cx.agent.heap.set_slot(iterator, 0, Value::UNDEFINED);
        return Ok(iter_result(cx, Value::UNDEFINED, true));
    };
    let cursor = cx.agent.heap.slot(iterator, 1).as_raw().unwrap_or(0);
    let kind = cx.agent.heap.slot(iterator, 2).as_int().unwrap_or(2);
    let (next, skipped) = cx.agent.heap.map_next_entry(id, cursor);
    charge_skipped(cx, skipped)?;
    let Some((k, v, next_cursor)) = next else {
        cx.agent.heap.set_slot(iterator, 0, Value::UNDEFINED);
        cx.agent.heap.map_unregister_iterator(id, iterator);
        return Ok(iter_result(cx, Value::UNDEFINED, true));
    };
    cx.agent.heap.set_slot(iterator, 1, Value::raw(next_cursor));
    let out = match kind {
        0 => k,
        1 => v,
        _ => Value::object(cx.array_from(&[k, v])),
    };
    Ok(iter_result(cx, out, false))
}

// =========================================================================
// Set (24.2), ES2025 Set Methods, & %SetIteratorPrototype% (24.2.5.2)
// =========================================================================

static SET_CTOR: NativeSpec = NativeSpec::constructor("Set", 0, set_construct);
static SET_SIZE: NativeSpec = NativeSpec::function("size", 0, set_size);
static SET_VALUES: NativeSpec = NativeSpec::function("values", 0, set_values);
static SET_PROTOTYPE: &[NativeSpec] = &[
    NativeSpec::function("add", 1, set_add),
    NativeSpec::function("clear", 0, set_clear),
    NativeSpec::function("delete", 1, set_delete),
    NativeSpec::function("difference", 1, set_difference),
    NativeSpec::function("entries", 0, set_entries),
    NativeSpec::function("forEach", 1, set_for_each),
    NativeSpec::function("has", 1, set_has),
    NativeSpec::function("intersection", 1, set_intersection),
    NativeSpec::function("isDisjointFrom", 1, set_is_disjoint_from),
    NativeSpec::function("isSubsetOf", 1, set_is_subset_of),
    NativeSpec::function("isSupersetOf", 1, set_is_superset_of),
    NativeSpec::function("symmetricDifference", 1, set_symmetric_difference),
    NativeSpec::function("union", 1, set_union),
];
static SET_ITER_NEXT: &[NativeSpec] = &[NativeSpec::function("next", 0, set_iterator_next)];

pub(super) fn create_set(cx: &mut Cx<'_>) {
    let proto = cx.new_object();
    cx.set_intrinsic(Intrinsic::SetPrototype, proto);
    let constructor = cx.make_constructor(&SET_CTOR, proto);
    cx.set_intrinsic(Intrinsic::Set, constructor);
    cx.define_accessor(constructor, WellKnown::Species.key(), Some(&SPECIES), None);

    cx.define_functions(proto, SET_PROTOTYPE);
    let size_key = cx.key("size");
    cx.define_accessor(proto, size_key, Some(&SET_SIZE), None);
    // 24.2.4.11 / 24.2.4.19 / 24.2.4.20: keys, values, and [@@iterator] are the same function.
    let values_fn = cx.native_function(&SET_VALUES);
    cx.define_value(proto, "values", Value::object(values_fn), ATTR_HIDDEN);
    cx.define_value(proto, "keys", Value::object(values_fn), ATTR_HIDDEN);
    cx.define_direct(
        proto,
        WellKnown::Iterator.key(),
        Value::object(values_fn),
        ATTR_HIDDEN,
    );
    define_tag(cx, proto, "Set");

    let iter_proto = cx.intrinsic(Intrinsic::IteratorPrototype);
    let set_iter_proto = cx.new_object_with_proto(Value::object(iter_proto));
    cx.define_functions(set_iter_proto, SET_ITER_NEXT);
    define_tag(cx, set_iter_proto, "Set Iterator");
    cx.set_intrinsic(Intrinsic::SetIteratorPrototype, set_iter_proto);
}

#[inline]
fn require_set(cx: &mut Cx<'_>, this: Value, method: &str) -> JsResult<u32> {
    if let Some(obj) = this.as_object()
        && let Some(id) = cx.agent.heap.set_id(obj)
    {
        return Ok(id);
    }
    Err(cx.type_error(&format!(
        "Method Set.prototype.{method} called on incompatible receiver"
    )))
}

/// 24.2.1.1 `Set ( [ iterable ] )`.
fn set_construct(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    if !args.is_construct() {
        return Err(cx.type_error("Constructor Set requires 'new'"));
    }
    let proto = cx.prototype_from_constructor(args.new_target, Intrinsic::SetPrototype)?;
    let set = cx.agent.heap.alloc_set(Value::object(proto));
    check_poison(cx)?;
    let set_val = Value::object(set);
    let iterable = args.get(cx, 0);
    if iterable.is_nullish() {
        return Ok(set_val);
    }
    cx.root(set_val);
    let add_key = cx.key("add");
    let adder = cx.get(set, add_key, set_val)?;
    if !cx.is_callable(adder) {
        return Err(cx.type_error("Set.prototype.add is not a function"));
    }
    cx.root(adder);
    cx.iterate(iterable, &mut |cx, next_value| {
        cx.call(adder, set_val, &[next_value])?;
        Ok(())
    })?;
    Ok(set_val)
}

/// 24.2.4.16 `get Set.prototype.size`.
fn set_size(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let id = require_set(cx, this, "size")?;
    Ok(Value::from_usize(cx.agent.heap.set_size(id)))
}

/// 24.2.4.1 `Set.prototype.add ( value )`.
fn set_add(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let id = require_set(cx, this, "add")?;
    cx.agent.heap.set_add(id, args.get(cx, 0));
    check_poison(cx)?;
    Ok(this)
}

/// 24.2.4.2 `Set.prototype.clear ( )`.
fn set_clear(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let id = require_set(cx, this, "clear")?;
    cx.agent.heap.set_clear(id);
    Ok(Value::UNDEFINED)
}

/// 24.2.4.4 `Set.prototype.delete ( value )`.
fn set_delete(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let id = require_set(cx, this, "delete")?;
    let removed = cx.agent.heap.set_delete(id, args.get(cx, 0));
    Ok(Value::boolean(removed))
}

/// 24.2.4.8 `Set.prototype.has ( value )`.
fn set_has(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let id = require_set(cx, this, "has")?;
    Ok(Value::boolean(cx.agent.heap.set_has(id, args.get(cx, 0))))
}

/// 24.2.4.7 `Set.prototype.forEach ( callbackfn [ , thisArg ] )`.
fn set_for_each(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let id = require_set(cx, this, "forEach")?;
    let callback = args.get(cx, 0);
    if !cx.is_callable(callback) {
        return Err(cx.type_error("Set.prototype.forEach: callback is not a function"));
    }
    let this_arg = args.get(cx, 1);
    if !cx.agent.heap.set_push_foreach(id) {
        check_poison(cx)?;
        return Ok(Value::UNDEFINED);
    }
    let result = loop {
        let (next, skipped) = cx.agent.heap.set_step_foreach(id);
        if let Err(e) = charge_skipped(cx, skipped) {
            break Err(e);
        }
        let Some(v) = next else {
            break Ok(Value::UNDEFINED);
        };
        if let Err(e) = cx.call(callback, this_arg, &[v, v, this]) {
            break Err(e);
        }
    };
    cx.agent.heap.set_pop_foreach(id);
    result
}

/// 24.2.5.1 `CreateSetIterator ( set, kind )`. `kind`: 1 values, 2 entries.
fn create_set_iterator(cx: &mut Cx<'_>, this: Value, kind: i32, method: &str) -> JsResult<Value> {
    let id = require_set(cx, this, method)?;
    let proto = cx.intrinsic(Intrinsic::SetIteratorPrototype);
    let iterator = cx.new_object_of(Kind::SetIterator, Value::object(proto), 3);
    check_poison(cx)?;
    let heap = &mut cx.agent.heap;
    heap.set_slot(iterator, 0, this);
    heap.set_slot(iterator, 1, Value::raw(0));
    heap.set_slot(iterator, 2, Value::int(kind));
    heap.set_register_iterator(id, iterator);
    check_poison(cx)?;
    Ok(Value::object(iterator))
}

fn set_values(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    create_set_iterator(cx, this, 1, "values")
}

fn set_entries(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    create_set_iterator(cx, this, 2, "entries")
}

/// 24.2.5.2.1 `%SetIteratorPrototype%.next ( )`.
fn set_iterator_next(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let iterator = match this.as_object() {
        Some(o) if cx.agent.heap.kind(o) == Kind::SetIterator => o,
        _ => {
            return Err(
                cx.type_error("Method Set Iterator.prototype.next called on incompatible receiver")
            );
        }
    };
    let target = cx.agent.heap.slot(iterator, 0);
    let Some(set_obj) = target.as_object() else {
        return Ok(iter_result(cx, Value::UNDEFINED, true));
    };
    let Some(id) = cx.agent.heap.set_id(set_obj) else {
        cx.agent.heap.set_slot(iterator, 0, Value::UNDEFINED);
        return Ok(iter_result(cx, Value::UNDEFINED, true));
    };
    let cursor = cx.agent.heap.slot(iterator, 1).as_raw().unwrap_or(0);
    let kind = cx.agent.heap.slot(iterator, 2).as_int().unwrap_or(1);
    let (next, skipped) = cx.agent.heap.set_next_entry(id, cursor);
    charge_skipped(cx, skipped)?;
    let Some((v, next_cursor)) = next else {
        cx.agent.heap.set_slot(iterator, 0, Value::UNDEFINED);
        cx.agent.heap.set_unregister_iterator(id, iterator);
        return Ok(iter_result(cx, Value::UNDEFINED, true));
    };
    cx.agent.heap.set_slot(iterator, 1, Value::raw(next_cursor));
    let out = if kind == 1 {
        v
    } else {
        Value::object(cx.array_from(&[v, v]))
    };
    Ok(iter_result(cx, out, false))
}

// ----- ES2025 Set Methods (24.2.1.2 & 24.2.4.*) -----

struct SetRecord {
    set_object: ObjRef,
    size: f64,
    has: Value,
    keys: Value,
}

/// 24.2.1.2 `GetSetRecord ( obj )`.
fn get_set_record(cx: &mut Cx<'_>, obj: Value) -> JsResult<SetRecord> {
    let Some(set_object) = obj.as_object() else {
        return Err(cx.type_error("Set operation argument is not an object"));
    };
    let size_key = cx.key("size");
    let raw_size = cx.get(set_object, size_key, obj)?;
    let num_size = cx.to_number(raw_size)?;
    if num_size.is_nan() {
        return Err(cx.type_error("Set-like object size is NaN"));
    }
    let int_size = crate::value::to_integer_or_infinity(num_size);
    if int_size < 0.0 {
        return Err(cx.range_error("Set-like object size must be non-negative"));
    }
    let has_key = cx.key("has");
    let has = cx.get(set_object, has_key, obj)?;
    if !cx.is_callable(has) {
        return Err(cx.type_error("Set-like object has property is not callable"));
    }
    cx.root(has);
    let keys_key = cx.key("keys");
    let keys = cx.get(set_object, keys_key, obj)?;
    if !cx.is_callable(keys) {
        return Err(cx.type_error("Set-like object keys property is not callable"));
    }
    cx.root(keys);
    Ok(SetRecord {
        set_object,
        size: int_size,
        has,
        keys,
    })
}

/// 24.2.1.3 `GetKeysIterator ( setRecord )` (`GetIteratorFromMethod`).
fn get_keys_iterator(cx: &mut Cx<'_>, rec: &SetRecord) -> JsResult<Value> {
    cx.get_iterator_from_method(Value::object(rec.set_object), rec.keys)
}

/// Creates a fresh rooted `%Set%` instance, optionally snapshotting `copy_from`.
fn new_result_set(cx: &mut Cx<'_>, copy_from: Option<u32>) -> JsResult<(ObjRef, u32)> {
    let proto = cx.intrinsic(Intrinsic::SetPrototype);
    let result = cx.agent.heap.alloc_set(Value::object(proto));
    check_poison(cx)?;
    let Some(result_id) = cx.agent.heap.set_id(result) else {
        return Err(cx.terminate(Termination::OutOfMemory));
    };
    cx.root(Value::object(result));
    if let Some(src_id) = copy_from {
        let count = cx.agent.heap.set_size(src_id);
        if count >= 64 {
            cx.agent.budget -= (count / 64).min(i64::MAX as usize) as i64;
            if cx.agent.budget <= 0 {
                cx.tick()?;
            }
        }
        cx.agent.heap.set_copy_into(src_id, result_id);
        check_poison(cx)?;
    }
    Ok((result, result_id))
}

/// 24.2.4.18 `Set.prototype.union ( other )`.
fn set_union(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let this_id = require_set(cx, this, "union")?;
    let other_rec = get_set_record(cx, args.get(cx, 0))?;
    let keys_iter = get_keys_iterator(cx, &other_rec)?;
    cx.root(keys_iter);
    let (result, result_id) = new_result_set(cx, Some(this_id))?;
    loop {
        let mark = cx.roots_mark();
        let step = cx.iterator_step(keys_iter);
        let Some(next_val) = step? else {
            cx.reset_roots(mark);
            break;
        };
        let e = canonicalize_key(next_val);
        cx.agent.heap.set_add(result_id, e);
        cx.reset_roots(mark);
        check_poison(cx)?;
    }
    Ok(Value::object(result))
}

/// 24.2.4.9 `Set.prototype.intersection ( other )`.
fn set_intersection(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let this_id = require_set(cx, this, "intersection")?;
    let other_rec = get_set_record(cx, args.get(cx, 0))?;
    let (result, result_id) = new_result_set(cx, None)?;
    let this_size = cx.agent.heap.set_size(this_id) as f64;
    if this_size <= other_rec.size {
        if !cx.agent.heap.set_push_foreach(this_id) {
            check_poison(cx)?;
            return Ok(Value::object(result));
        }
        let status: JsResult<()> = loop {
            let (next, skipped) = cx.agent.heap.set_step_foreach(this_id);
            if let Err(e) = charge_skipped(cx, skipped) {
                break Err(e);
            }
            let Some(e) = next else {
                break Ok(());
            };
            let in_other = match cx.call(other_rec.has, Value::object(other_rec.set_object), &[e]) {
                Ok(v) => cx.to_boolean(v),
                Err(err) => break Err(err),
            };
            if in_other {
                cx.agent.heap.set_add(result_id, e);
                if let Err(err) = check_poison(cx) {
                    break Err(err);
                }
            }
        };
        cx.agent.heap.set_pop_foreach(this_id);
        status?;
    } else {
        let keys_iter = get_keys_iterator(cx, &other_rec)?;
        cx.root(keys_iter);
        loop {
            let mark = cx.roots_mark();
            let step = cx.iterator_step(keys_iter);
            let Some(next_val) = step? else {
                cx.reset_roots(mark);
                break;
            };
            let e = canonicalize_key(next_val);
            if cx.agent.heap.set_has(this_id, e) {
                cx.agent.heap.set_add(result_id, e);
            }
            cx.reset_roots(mark);
            check_poison(cx)?;
        }
    }
    Ok(Value::object(result))
}

/// 24.2.4.5 `Set.prototype.difference ( other )`.
fn set_difference(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let this_id = require_set(cx, this, "difference")?;
    let other_rec = get_set_record(cx, args.get(cx, 0))?;
    let (result, result_id) = new_result_set(cx, Some(this_id))?;
    let this_size = cx.agent.heap.set_size(result_id) as f64;
    if this_size <= other_rec.size {
        if !cx.agent.heap.set_push_foreach(result_id) {
            check_poison(cx)?;
            return Ok(Value::object(result));
        }
        let status: JsResult<()> = loop {
            let (next, skipped) = cx.agent.heap.set_step_foreach(result_id);
            if let Err(e) = charge_skipped(cx, skipped) {
                break Err(e);
            }
            let Some(e) = next else {
                break Ok(());
            };
            let in_other = match cx.call(other_rec.has, Value::object(other_rec.set_object), &[e]) {
                Ok(v) => cx.to_boolean(v),
                Err(err) => break Err(err),
            };
            if in_other {
                cx.agent.heap.set_delete(result_id, e);
            }
        };
        cx.agent.heap.set_pop_foreach(result_id);
        status?;
    } else {
        let keys_iter = get_keys_iterator(cx, &other_rec)?;
        cx.root(keys_iter);
        loop {
            let mark = cx.roots_mark();
            let step = cx.iterator_step(keys_iter);
            let Some(next_val) = step? else {
                cx.reset_roots(mark);
                break;
            };
            let e = canonicalize_key(next_val);
            cx.agent.heap.set_delete(result_id, e);
            cx.reset_roots(mark);
        }
    }
    Ok(Value::object(result))
}

/// 24.2.4.17 `Set.prototype.symmetricDifference ( other )`.
fn set_symmetric_difference(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let this_id = require_set(cx, this, "symmetricDifference")?;
    let other_rec = get_set_record(cx, args.get(cx, 0))?;
    let keys_iter = get_keys_iterator(cx, &other_rec)?;
    cx.root(keys_iter);
    let (result, result_id) = new_result_set(cx, Some(this_id))?;
    loop {
        let mark = cx.roots_mark();
        let step = cx.iterator_step(keys_iter);
        let Some(next_val) = step? else {
            cx.reset_roots(mark);
            break;
        };
        let e = canonicalize_key(next_val);
        let in_result = cx.agent.heap.set_has(result_id, e);
        if cx.agent.heap.set_has(this_id, e) {
            if in_result {
                cx.agent.heap.set_delete(result_id, e);
            }
        } else if !in_result {
            cx.agent.heap.set_add(result_id, e);
        }
        cx.reset_roots(mark);
        check_poison(cx)?;
    }
    Ok(Value::object(result))
}

/// 24.2.4.12 `Set.prototype.isSubsetOf ( other )`.
fn set_is_subset_of(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let this_id = require_set(cx, this, "isSubsetOf")?;
    let other_rec = get_set_record(cx, args.get(cx, 0))?;
    let this_size = cx.agent.heap.set_size(this_id) as f64;
    if this_size > other_rec.size {
        return Ok(Value::FALSE);
    }
    if !cx.agent.heap.set_push_foreach(this_id) {
        check_poison(cx)?;
        return Ok(Value::TRUE);
    }
    let result: JsResult<Value> = loop {
        let (next, skipped) = cx.agent.heap.set_step_foreach(this_id);
        if let Err(e) = charge_skipped(cx, skipped) {
            break Err(e);
        }
        let Some(e) = next else {
            break Ok(Value::TRUE);
        };
        let in_other = match cx.call(other_rec.has, Value::object(other_rec.set_object), &[e]) {
            Ok(v) => cx.to_boolean(v),
            Err(err) => break Err(err),
        };
        if !in_other {
            break Ok(Value::FALSE);
        }
    };
    cx.agent.heap.set_pop_foreach(this_id);
    result
}

/// 24.2.4.13 `Set.prototype.isSupersetOf ( other )`.
fn set_is_superset_of(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let this_id = require_set(cx, this, "isSupersetOf")?;
    let other_rec = get_set_record(cx, args.get(cx, 0))?;
    let this_size = cx.agent.heap.set_size(this_id) as f64;
    if this_size < other_rec.size {
        return Ok(Value::FALSE);
    }
    let keys_iter = get_keys_iterator(cx, &other_rec)?;
    cx.root(keys_iter);
    loop {
        let mark = cx.roots_mark();
        let step = cx.iterator_step(keys_iter);
        let Some(next_val) = step? else {
            cx.reset_roots(mark);
            break;
        };
        let e = canonicalize_key(next_val);
        let in_this = cx.agent.heap.set_has(this_id, e);
        cx.reset_roots(mark);
        if !in_this {
            cx.iterator_close(keys_iter, false)?;
            return Ok(Value::FALSE);
        }
    }
    Ok(Value::TRUE)
}

/// 24.2.4.10 `Set.prototype.isDisjointFrom ( other )`.
fn set_is_disjoint_from(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let this_id = require_set(cx, this, "isDisjointFrom")?;
    let other_rec = get_set_record(cx, args.get(cx, 0))?;
    let this_size = cx.agent.heap.set_size(this_id) as f64;
    if this_size <= other_rec.size {
        if !cx.agent.heap.set_push_foreach(this_id) {
            check_poison(cx)?;
            return Ok(Value::TRUE);
        }
        let result: JsResult<Value> = loop {
            let (next, skipped) = cx.agent.heap.set_step_foreach(this_id);
            if let Err(e) = charge_skipped(cx, skipped) {
                break Err(e);
            }
            let Some(e) = next else {
                break Ok(Value::TRUE);
            };
            let in_other = match cx.call(other_rec.has, Value::object(other_rec.set_object), &[e]) {
                Ok(v) => cx.to_boolean(v),
                Err(err) => break Err(err),
            };
            if in_other {
                break Ok(Value::FALSE);
            }
        };
        cx.agent.heap.set_pop_foreach(this_id);
        result
    } else {
        let keys_iter = get_keys_iterator(cx, &other_rec)?;
        cx.root(keys_iter);
        loop {
            let mark = cx.roots_mark();
            let step = cx.iterator_step(keys_iter);
            let Some(next_val) = step? else {
                cx.reset_roots(mark);
                break;
            };
            let e = canonicalize_key(next_val);
            let in_this = cx.agent.heap.set_has(this_id, e);
            cx.reset_roots(mark);
            if in_this {
                cx.iterator_close(keys_iter, false)?;
                return Ok(Value::FALSE);
            }
        }
        Ok(Value::TRUE)
    }
}

// =========================================================================
// WeakMap (24.3)
// =========================================================================

static WEAK_MAP_CTOR: NativeSpec = NativeSpec::constructor("WeakMap", 0, weak_map_construct);
static WEAK_MAP_PROTOTYPE: &[NativeSpec] = &[
    NativeSpec::function("delete", 1, weak_map_delete),
    NativeSpec::function("get", 1, weak_map_get),
    NativeSpec::function("getOrInsert", 2, weak_map_get_or_insert),
    NativeSpec::function("getOrInsertComputed", 2, weak_map_get_or_insert_computed),
    NativeSpec::function("has", 1, weak_map_has),
    NativeSpec::function("set", 2, weak_map_set),
];

pub(super) fn create_weak_map(cx: &mut Cx<'_>) {
    let proto = cx.new_object();
    cx.set_intrinsic(Intrinsic::WeakMapPrototype, proto);
    let constructor = cx.make_constructor(&WEAK_MAP_CTOR, proto);
    cx.set_intrinsic(Intrinsic::WeakMap, constructor);
    cx.define_functions(proto, WEAK_MAP_PROTOTYPE);
    define_tag(cx, proto, "WeakMap");
}

#[inline]
fn require_weak_map(cx: &mut Cx<'_>, this: Value, method: &str) -> JsResult<u32> {
    if let Some(obj) = this.as_object()
        && let Some(id) = cx.agent.heap.weak_map_id(obj)
    {
        return Ok(id);
    }
    Err(cx.type_error(&format!(
        "Method WeakMap.prototype.{method} called on incompatible receiver"
    )))
}

/// 24.3.1.1 `WeakMap ( [ iterable ] )`.
fn weak_map_construct(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    if !args.is_construct() {
        return Err(cx.type_error("Constructor WeakMap requires 'new'"));
    }
    let proto = cx.prototype_from_constructor(args.new_target, Intrinsic::WeakMapPrototype)?;
    let wm = cx.agent.heap.alloc_weak_map(Value::object(proto));
    check_poison(cx)?;
    let wm_val = Value::object(wm);
    let iterable = args.get(cx, 0);
    if iterable.is_nullish() {
        return Ok(wm_val);
    }
    cx.root(wm_val);
    let set_key = PropKey::Key(cx.agent.names.set);
    let adder = cx.get(wm, set_key, wm_val)?;
    if !cx.is_callable(adder) {
        return Err(cx.type_error("WeakMap.prototype.set is not a function"));
    }
    cx.root(adder);
    add_entries_from_iterable(cx, wm_val, iterable, adder)
}

/// 24.3.3.2 `WeakMap.prototype.delete ( key )`.
fn weak_map_delete(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let id = require_weak_map(cx, this, "delete")?;
    let key = args.get(cx, 0);
    if !cx.agent.heap.can_be_held_weakly(key) {
        return Ok(Value::FALSE);
    }
    Ok(Value::boolean(cx.agent.heap.weak_map_delete(id, key)))
}

/// 24.3.3.3 `WeakMap.prototype.get ( key )`.
fn weak_map_get(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let id = require_weak_map(cx, this, "get")?;
    let key = args.get(cx, 0);
    if !cx.agent.heap.can_be_held_weakly(key) {
        return Ok(Value::UNDEFINED);
    }
    Ok(cx
        .agent
        .heap
        .weak_map_get(id, key)
        .unwrap_or(Value::UNDEFINED))
}

/// 24.3.3.4 `WeakMap.prototype.has ( key )`.
fn weak_map_has(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let id = require_weak_map(cx, this, "has")?;
    let key = args.get(cx, 0);
    if !cx.agent.heap.can_be_held_weakly(key) {
        return Ok(Value::FALSE);
    }
    Ok(Value::boolean(cx.agent.heap.weak_map_has(id, key)))
}

/// 24.3.3.5 `WeakMap.prototype.set ( key, value )`.
fn weak_map_set(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let id = require_weak_map(cx, this, "set")?;
    let key = args.get(cx, 0);
    if !cx.agent.heap.can_be_held_weakly(key) {
        return Err(cx.type_error("Invalid value used as weak map key"));
    }
    cx.agent.heap.weak_map_set(id, key, args.get(cx, 1));
    check_poison(cx)?;
    Ok(this)
}

/// ES2026 `WeakMap.prototype.getOrInsert ( key, value )`.
fn weak_map_get_or_insert(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let id = require_weak_map(cx, this, "getOrInsert")?;
    let key = args.get(cx, 0);
    if !cx.agent.heap.can_be_held_weakly(key) {
        return Err(cx.type_error("Invalid value used as weak map key"));
    }
    if let Some(existing) = cx.agent.heap.weak_map_get(id, key) {
        return Ok(existing);
    }
    let value = args.get(cx, 1);
    cx.agent.heap.weak_map_set(id, key, value);
    check_poison(cx)?;
    Ok(value)
}

/// ES2026 `WeakMap.prototype.getOrInsertComputed ( key, callback )`.
fn weak_map_get_or_insert_computed(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let id = require_weak_map(cx, this, "getOrInsertComputed")?;
    let callback = args.get(cx, 1);
    if !cx.is_callable(callback) {
        return Err(
            cx.type_error("WeakMap.prototype.getOrInsertComputed: callback is not a function")
        );
    }
    let key = args.get(cx, 0);
    if !cx.agent.heap.can_be_held_weakly(key) {
        return Err(cx.type_error("Invalid value used as weak map key"));
    }
    if let Some(existing) = cx.agent.heap.weak_map_get(id, key) {
        return Ok(existing);
    }
    let value = cx.call(callback, Value::UNDEFINED, &[key])?;
    cx.agent.heap.weak_map_set(id, key, value);
    check_poison(cx)?;
    Ok(value)
}

// =========================================================================
// WeakSet (24.4)
// =========================================================================

static WEAK_SET_CTOR: NativeSpec = NativeSpec::constructor("WeakSet", 0, weak_set_construct);
static WEAK_SET_PROTOTYPE: &[NativeSpec] = &[
    NativeSpec::function("add", 1, weak_set_add),
    NativeSpec::function("delete", 1, weak_set_delete),
    NativeSpec::function("has", 1, weak_set_has),
];

pub(super) fn create_weak_set(cx: &mut Cx<'_>) {
    let proto = cx.new_object();
    cx.set_intrinsic(Intrinsic::WeakSetPrototype, proto);
    let constructor = cx.make_constructor(&WEAK_SET_CTOR, proto);
    cx.set_intrinsic(Intrinsic::WeakSet, constructor);
    cx.define_functions(proto, WEAK_SET_PROTOTYPE);
    define_tag(cx, proto, "WeakSet");
}

#[inline]
fn require_weak_set(cx: &mut Cx<'_>, this: Value, method: &str) -> JsResult<u32> {
    if let Some(obj) = this.as_object()
        && let Some(id) = cx.agent.heap.weak_set_id(obj)
    {
        return Ok(id);
    }
    Err(cx.type_error(&format!(
        "Method WeakSet.prototype.{method} called on incompatible receiver"
    )))
}

/// 24.4.1.1 `WeakSet ( [ iterable ] )`.
fn weak_set_construct(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    if !args.is_construct() {
        return Err(cx.type_error("Constructor WeakSet requires 'new'"));
    }
    let proto = cx.prototype_from_constructor(args.new_target, Intrinsic::WeakSetPrototype)?;
    let ws = cx.agent.heap.alloc_weak_set(Value::object(proto));
    check_poison(cx)?;
    let ws_val = Value::object(ws);
    let iterable = args.get(cx, 0);
    if iterable.is_nullish() {
        return Ok(ws_val);
    }
    cx.root(ws_val);
    let add_key = cx.key("add");
    let adder = cx.get(ws, add_key, ws_val)?;
    if !cx.is_callable(adder) {
        return Err(cx.type_error("WeakSet.prototype.add is not a function"));
    }
    cx.root(adder);
    cx.iterate(iterable, &mut |cx, next_value| {
        cx.call(adder, ws_val, &[next_value])?;
        Ok(())
    })?;
    Ok(ws_val)
}

/// 24.4.3.1 `WeakSet.prototype.add ( value )`.
fn weak_set_add(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let id = require_weak_set(cx, this, "add")?;
    let value = args.get(cx, 0);
    if !cx.agent.heap.can_be_held_weakly(value) {
        return Err(cx.type_error("Invalid value used in weak set"));
    }
    cx.agent.heap.weak_set_add(id, value);
    check_poison(cx)?;
    Ok(this)
}

/// 24.4.3.3 `WeakSet.prototype.delete ( value )`.
fn weak_set_delete(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let id = require_weak_set(cx, this, "delete")?;
    let value = args.get(cx, 0);
    if !cx.agent.heap.can_be_held_weakly(value) {
        return Ok(Value::FALSE);
    }
    Ok(Value::boolean(cx.agent.heap.weak_set_delete(id, value)))
}

/// 24.4.3.4 `WeakSet.prototype.has ( value )`.
fn weak_set_has(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let id = require_weak_set(cx, this, "has")?;
    let value = args.get(cx, 0);
    if !cx.agent.heap.can_be_held_weakly(value) {
        return Ok(Value::FALSE);
    }
    Ok(Value::boolean(cx.agent.heap.weak_set_has(id, value)))
}
