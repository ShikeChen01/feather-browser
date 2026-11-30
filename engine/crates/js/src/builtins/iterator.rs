//! `Iterator`, `%IteratorPrototype%`, `%WrapForValidIteratorPrototype%`, and
//! `%IteratorHelperPrototype%` (ECMA-262 27.1, ES2025 Iterator Helpers,
//! ES2026 `Iterator.concat`).

use super::{define_tag, iter_result, setter_that_ignores_prototype_properties};
use crate::heap::{Kind, PropKey, WellKnown};
use crate::value::{ObjRef, Value};
use crate::vm::native::{Args, NativeSpec};
use crate::vm::{Cx, Intrinsic, JsResult, Termination, Thrown};

/// 2^53 - 1 (`Number.MAX_SAFE_INTEGER`).
const MAX_SAFE_INTEGER: f64 = 9_007_199_254_740_991.0;

// ----- IteratorHelper internal slot layout -----
//
// `Kind::IteratorHelper` reserves 7 internal slots (all GC-traced):
//   0: `meta`            (`Value::raw((op << 4) | state)`)
//   1: `underlying_iter` (`[[Iterator]]` object, or `undefined` for `concat`)
//   2: `underlying_next` (`[[NextMethod]]`, or `undefined` for `concat`)
//   3: `aux`             (callback for map/filter/flatMap; `Kind::List` of
//                         `[item, method, ...]` for concat; else `undefined`)
//   4: `counter`         (`f64` counter/remaining, or `Value::raw(cursor)` for concat)
//   5: `inner_iter`      (active inner `[[Iterator]]` for flatMap/concat, or `undefined`)
//   6: `inner_next`      (active inner `[[NextMethod]]` for flatMap/concat, or `undefined`)

const HELPER_SLOTS: usize = 7;
const SLOT_META: usize = 0;
const SLOT_UNDERLYING_ITER: usize = 1;
const SLOT_UNDERLYING_NEXT: usize = 2;
const SLOT_AUX: usize = 3;
const SLOT_COUNTER: usize = 4;
const SLOT_INNER_ITER: usize = 5;
const SLOT_INNER_NEXT: usize = 6;

const STATE_MASK: u32 = 0xF;
const STATE_SUSPENDED_START: u32 = 0;
const STATE_SUSPENDED_YIELD: u32 = 1;
const STATE_EXECUTING: u32 = 2;
const STATE_COMPLETED: u32 = 3;

const OP_SHIFT: u32 = 4;
const OP_MAP: u32 = 0;
const OP_FILTER: u32 = 1;
const OP_TAKE: u32 = 2;
const OP_DROP: u32 = 3;
const OP_FLAT_MAP: u32 = 4;
const OP_CONCAT: u32 = 5;

#[derive(Clone, Copy, PartialEq, Eq)]
enum PrimitiveHandling {
    IterateStringPrimitives,
    RejectPrimitives,
}

// ----- NativeSpecs -----

static CONSTRUCTOR: NativeSpec = NativeSpec::constructor("Iterator", 0, construct);

static STATICS: &[NativeSpec] = &[
    NativeSpec::function("from", 1, iterator_from),
    NativeSpec::function("concat", 0, iterator_concat),
];

static ITERATOR_SELF: NativeSpec = NativeSpec::function("[Symbol.iterator]", 0, iterator_self);
static CTOR_GET: NativeSpec = NativeSpec::function("constructor", 0, proto_constructor_get);
static CTOR_SET: NativeSpec = NativeSpec::function("constructor", 1, proto_constructor_set);
static TAG_GET: NativeSpec = NativeSpec::function("[Symbol.toStringTag]", 0, proto_tag_get);
static TAG_SET: NativeSpec = NativeSpec::function("[Symbol.toStringTag]", 1, proto_tag_set);

static PROTOTYPE: &[NativeSpec] = &[
    NativeSpec::function("map", 1, proto_map),
    NativeSpec::function("filter", 1, proto_filter),
    NativeSpec::function("take", 1, proto_take),
    NativeSpec::function("drop", 1, proto_drop),
    NativeSpec::function("flatMap", 1, proto_flat_map),
    NativeSpec::function("reduce", 1, proto_reduce),
    NativeSpec::function("toArray", 0, proto_to_array),
    NativeSpec::function("forEach", 1, proto_for_each),
    NativeSpec::function("some", 1, proto_some),
    NativeSpec::function("every", 1, proto_every),
    NativeSpec::function("find", 1, proto_find),
];

static WRAP_PROTOTYPE: &[NativeSpec] = &[
    NativeSpec::function("next", 0, wrap_next),
    NativeSpec::function("return", 0, wrap_return),
];

static HELPER_PROTOTYPE: &[NativeSpec] = &[
    NativeSpec::function("next", 0, helper_next),
    NativeSpec::function("return", 0, helper_return),
];

pub(super) fn create(cx: &mut Cx<'_>) {
    // %Iterator.prototype% (27.1.4)
    let iterator_proto = cx.new_object();
    cx.set_intrinsic(Intrinsic::IteratorPrototype, iterator_proto);

    // %Iterator% (27.1.3)
    let constructor = cx.native_function(&CONSTRUCTOR);
    cx.set_intrinsic(Intrinsic::Iterator, constructor);
    let proto_key = PropKey::Key(cx.agent.names.prototype);
    cx.define_direct(constructor, proto_key, Value::object(iterator_proto), 0);
    cx.define_functions(constructor, STATICS);

    // %Iterator.prototype% accessors and methods
    let ctor_key = PropKey::Key(cx.agent.names.constructor);
    cx.define_accessor(iterator_proto, ctor_key, Some(&CTOR_GET), Some(&CTOR_SET));
    cx.define_functions(iterator_proto, PROTOTYPE);
    cx.define_function(iterator_proto, WellKnown::Iterator.key(), &ITERATOR_SELF);
    cx.define_function(
        iterator_proto,
        WellKnown::Dispose.key(),
        &super::disposable::ITERATOR_DISPOSE,
    );
    cx.define_accessor(
        iterator_proto,
        WellKnown::ToStringTag.key(),
        Some(&TAG_GET),
        Some(&TAG_SET),
    );

    // %WrapForValidIteratorPrototype% (27.1.3.2.1)
    let wrap_proto = cx.new_object_with_proto(Value::object(iterator_proto));
    cx.define_functions(wrap_proto, WRAP_PROTOTYPE);
    cx.set_intrinsic(Intrinsic::WrapForValidIteratorPrototype, wrap_proto);

    // %IteratorHelperPrototype% (27.1.2.1)
    let helper_proto = cx.new_object_with_proto(Value::object(iterator_proto));
    cx.define_functions(helper_proto, HELPER_PROTOTYPE);
    define_tag(cx, helper_proto, "Iterator Helper");
    cx.set_intrinsic(Intrinsic::IteratorHelperPrototype, helper_proto);
}

// =========================================================================
// Low-level spec helpers
// =========================================================================

#[inline]
fn check_poison(cx: &mut Cx<'_>) -> JsResult<()> {
    if let Some(why) = cx.agent.heap.poison() {
        return Err(cx.poisoned(why));
    }
    Ok(())
}

#[inline]
fn require_object(cx: &mut Cx<'_>, value: Value, method: &str) -> JsResult<ObjRef> {
    match value.as_object() {
        Some(obj) => Ok(obj),
        None => Err(cx.type_error(&format!("{method} called on non-object"))),
    }
}

/// 7.4.5 `GetIteratorDirect ( obj )` — reads `obj.next` once without checking callability.
fn get_iterator_direct(cx: &mut Cx<'_>, obj: ObjRef) -> JsResult<Value> {
    let next_key = PropKey::Key(cx.agent.names.next);
    cx.get(obj, next_key, Value::object(obj))
}

/// 7.4.6 `GetIteratorFlattenable ( obj, primitiveHandling )`.
fn get_iterator_flattenable(
    cx: &mut Cx<'_>,
    obj: Value,
    handling: PrimitiveHandling,
) -> JsResult<(ObjRef, Value)> {
    if !obj.is_object() {
        match handling {
            PrimitiveHandling::RejectPrimitives => {
                return Err(cx.type_error("Value is not an object"));
            }
            PrimitiveHandling::IterateStringPrimitives => {
                if !obj.is_string() {
                    return Err(cx.type_error("Iterator.from requires an object or string"));
                }
            }
        }
    }
    let method = cx.get_method(obj, WellKnown::Iterator.key())?;
    let iterator = if method.is_undefined() {
        obj
    } else {
        cx.call(method, obj, &[])?
    };
    let Some(iter_obj) = iterator.as_object() else {
        return Err(cx.type_error("Iterator must be an object"));
    };
    cx.root(iterator);
    let next_key = PropKey::Key(cx.agent.names.next);
    let next_method = cx.get(iter_obj, next_key, iterator)?;
    Ok((iter_obj, next_method))
}

/// 7.4.7 `IteratorStep ( iteratorRecord )` — returns `Ok(false)` when done,
/// `Ok(true)` when not done, WITHOUT reading `.value`.
fn iterator_step_only(cx: &mut Cx<'_>, iterator: Value, next_method: Value) -> JsResult<bool> {
    let result = cx.call(next_method, iterator, &[])?;
    let Some(res_obj) = result.as_object() else {
        return Err(cx.type_error("Iterator result is not an object"));
    };
    cx.root(result);
    let done_key = PropKey::Key(cx.agent.names.done);
    let done = cx.get(res_obj, done_key, result)?;
    Ok(!cx.to_boolean(done))
}

/// 7.4.8 `IteratorStepValue ( iteratorRecord )` — returns `Ok(None)` when done,
/// `Ok(Some(value))` when not done. Does NOT close the iterator on throw.
fn iterator_step_value(
    cx: &mut Cx<'_>,
    iterator: Value,
    next_method: Value,
) -> JsResult<Option<Value>> {
    let result = cx.call(next_method, iterator, &[])?;
    let Some(res_obj) = result.as_object() else {
        return Err(cx.type_error("Iterator result is not an object"));
    };
    cx.root(result);
    let done_key = PropKey::Key(cx.agent.names.done);
    let done = cx.get(res_obj, done_key, result)?;
    if cx.to_boolean(done) {
        return Ok(None);
    }
    let value_key = PropKey::Key(cx.agent.names.value);
    Ok(Some(cx.get(res_obj, value_key, result)?))
}

/// 7.4.11 `IteratorClose ( iteratorRecord, NormalCompletion(unused) )` /
/// `IteratorClose ( iteratorRecord, ReturnCompletion(undefined) )`.
fn iterator_close_normal(cx: &mut Cx<'_>, iterator: Value) -> JsResult<()> {
    let return_key = PropKey::Key(cx.agent.names.return_);
    let return_method = cx.get_method(iterator, return_key)?;
    if return_method.is_undefined() {
        return Ok(());
    }
    let inner_result = cx.call(return_method, iterator, &[])?;
    if !inner_result.is_object() {
        return Err(cx.type_error("Iterator return() result is not an object"));
    }
    Ok(())
}

/// 7.4.11 `IteratorClose ( iteratorRecord, ThrowCompletion(...) )` — preserves
/// the original exception (unless a `Termination` occurs).
fn iterator_close_abrupt<T>(cx: &mut Cx<'_>, iterator: Value, err: Thrown) -> JsResult<T> {
    if err == Thrown::Terminate {
        return Err(Thrown::Terminate);
    }
    let pending = cx.take_exception();
    cx.root(pending);
    let return_key = PropKey::Key(cx.agent.names.return_);
    let res = match cx.get_method(iterator, return_key) {
        Ok(method) if method.is_undefined() => Ok(Value::UNDEFINED),
        Ok(method) => cx.call(method, iterator, &[]),
        Err(e) => Err(e),
    };
    match res {
        Err(Thrown::Terminate) => Err(Thrown::Terminate),
        Err(Thrown::Exception) => {
            cx.take_exception();
            Err(cx.throw(pending))
        }
        Ok(_) => Err(cx.throw(pending)),
    }
}

/// Validates a callable argument for `Iterator.prototype.*`, closing `obj`
/// abruptly with `TypeError` on failure (before reading `obj.next`).
fn validate_callable(cx: &mut Cx<'_>, obj: ObjRef, callback: Value, what: &str) -> JsResult<()> {
    if cx.is_callable(callback) {
        return Ok(());
    }
    let err = cx.type_error(&format!("{what} is not a function"));
    iterator_close_abrupt(cx, Value::object(obj), err)
}

/// Validates the `limit` argument for `Iterator.prototype.{take,drop}`, closing
/// `obj` abruptly on `ToNumber` failure or `RangeError` (before reading `obj.next`).
fn validate_limit(cx: &mut Cx<'_>, obj: ObjRef, limit: Value) -> JsResult<f64> {
    let iter_val = Value::object(obj);
    let num_limit = match cx.to_number(limit) {
        Ok(n) => n,
        Err(e) => return iterator_close_abrupt(cx, iter_val, e),
    };
    if num_limit.is_nan() {
        let err = cx.range_error("Iterator limit must not be NaN");
        return iterator_close_abrupt(cx, iter_val, err);
    }
    if num_limit.is_finite() && num_limit > MAX_SAFE_INTEGER {
        let err = cx.range_error("Iterator limit exceeds MAX_SAFE_INTEGER");
        return iterator_close_abrupt(cx, iter_val, err);
    }
    let integer_limit = crate::value::to_integer_or_infinity(num_limit);
    if integer_limit < 0.0 {
        let err = cx.range_error("Iterator limit must be non-negative");
        return iterator_close_abrupt(cx, iter_val, err);
    }
    Ok(integer_limit)
}

// =========================================================================
// IteratorHelper state helpers
// =========================================================================

fn new_helper(
    cx: &mut Cx<'_>,
    op: u32,
    underlying_iter: Value,
    underlying_next: Value,
    aux: Value,
    counter: Value,
) -> JsResult<ObjRef> {
    let proto = cx.intrinsic(Intrinsic::IteratorHelperPrototype);
    let helper = cx.new_object_of(Kind::IteratorHelper, Value::object(proto), HELPER_SLOTS);
    check_poison(cx)?;
    let heap = &mut cx.agent.heap;
    let meta = (op << OP_SHIFT) | STATE_SUSPENDED_START;
    heap.set_slot(helper, SLOT_META, Value::raw(meta));
    heap.set_slot(helper, SLOT_UNDERLYING_ITER, underlying_iter);
    heap.set_slot(helper, SLOT_UNDERLYING_NEXT, underlying_next);
    heap.set_slot(helper, SLOT_AUX, aux);
    heap.set_slot(helper, SLOT_COUNTER, counter);
    heap.set_slot(helper, SLOT_INNER_ITER, Value::UNDEFINED);
    heap.set_slot(helper, SLOT_INNER_NEXT, Value::UNDEFINED);
    Ok(helper)
}

#[inline]
fn helper_meta(cx: &Cx<'_>, helper: ObjRef) -> (u32, u32) {
    let bits = cx.agent.heap.slot(helper, SLOT_META).as_raw().unwrap_or(0);
    (bits >> OP_SHIFT, bits & STATE_MASK)
}

#[inline]
fn set_helper_state(cx: &mut Cx<'_>, helper: ObjRef, op: u32, state: u32) {
    cx.agent
        .heap
        .set_slot(helper, SLOT_META, Value::raw((op << OP_SHIFT) | state));
}

/// Marks `helper` as `Completed` and releases all referenced objects for GC.
fn complete_helper(cx: &mut Cx<'_>, helper: ObjRef, op: u32) {
    let heap = &mut cx.agent.heap;
    heap.set_slot(
        helper,
        SLOT_META,
        Value::raw((op << OP_SHIFT) | STATE_COMPLETED),
    );
    heap.set_slot(helper, SLOT_UNDERLYING_ITER, Value::UNDEFINED);
    heap.set_slot(helper, SLOT_UNDERLYING_NEXT, Value::UNDEFINED);
    heap.set_slot(helper, SLOT_AUX, Value::UNDEFINED);
    heap.set_slot(helper, SLOT_INNER_ITER, Value::UNDEFINED);
    heap.set_slot(helper, SLOT_INNER_NEXT, Value::UNDEFINED);
}

#[inline]
fn require_helper(cx: &mut Cx<'_>, this: Value, method: &str) -> JsResult<(ObjRef, u32, u32)> {
    let Some(obj) = this.as_object() else {
        return Err(cx.type_error(&format!(
            "Method Iterator Helper.{method} called on incompatible receiver"
        )));
    };
    if cx.agent.heap.kind(obj) != Kind::IteratorHelper {
        return Err(cx.type_error(&format!(
            "Method Iterator Helper.{method} called on incompatible receiver"
        )));
    }
    let (op, state) = helper_meta(cx, obj);
    if state == STATE_EXECUTING {
        return Err(cx.type_error("Iterator helper is already running"));
    }
    Ok((obj, op, state))
}

// =========================================================================
// Iterator constructor & static methods
// =========================================================================

/// 27.1.3.1 `Iterator ( )`.
fn construct(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    if !args.is_construct() || args.new_target == Value::object(args.callee) {
        return Err(cx.type_error("Abstract class Iterator cannot be directly constructed"));
    }
    let proto = cx.prototype_from_constructor(args.new_target, Intrinsic::IteratorPrototype)?;
    Ok(Value::object(cx.new_object_with_proto(Value::object(proto))))
}

/// 27.1.3.2 `Iterator.from ( O )`.
fn iterator_from(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let o = args.get(cx, 0);
    let (iter_obj, next_method) =
        get_iterator_flattenable(cx, o, PrimitiveHandling::IterateStringPrimitives)?;
    let iter_val = Value::object(iter_obj);
    cx.root(iter_val);
    cx.root(next_method);
    let iterator_ctor = Value::object(cx.intrinsic(Intrinsic::Iterator));
    if cx.ordinary_has_instance(iterator_ctor, iter_val)? {
        return Ok(iter_val);
    }
    let wrap_proto = cx.intrinsic(Intrinsic::WrapForValidIteratorPrototype);
    let wrapper = cx.new_object_of(Kind::WrapForValidIterator, Value::object(wrap_proto), 2);
    check_poison(cx)?;
    let heap = &mut cx.agent.heap;
    heap.set_slot(wrapper, 0, iter_val);
    heap.set_slot(wrapper, 1, next_method);
    Ok(Value::object(wrapper))
}

/// ES2026 `Iterator.concat ( ...items )`.
fn iterator_concat(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let list = cx.new_list(&[]);
    check_poison(cx)?;
    cx.root(Value::object(list));
    let mut pos: u32 = 0;
    for i in 0..args.len() {
        cx.tick()?;
        let item = args.get(cx, i);
        if !item.is_object() {
            return Err(cx.type_error("Iterator.concat requires object arguments"));
        }
        let method = cx.get_method(item, WellKnown::Iterator.key())?;
        if method.is_undefined() {
            return Err(cx.type_error("Iterator.concat argument is not iterable"));
        }
        let heap = &mut cx.agent.heap;
        let li = heap.idx(list);
        if !heap.dense_set(li, pos, item) || !heap.dense_set(li, pos + 1, method) {
            check_poison(cx)?;
            return Err(cx.terminate(Termination::OutOfMemory));
        }
        check_poison(cx)?;
        pos += 2;
    }
    let helper = new_helper(
        cx,
        OP_CONCAT,
        Value::UNDEFINED,
        Value::UNDEFINED,
        Value::object(list),
        Value::raw(0),
    )?;
    Ok(Value::object(helper))
}

// =========================================================================
// %WrapForValidIteratorPrototype%
// =========================================================================

fn require_wrapper(cx: &mut Cx<'_>, this: Value, method: &str) -> JsResult<ObjRef> {
    let Some(obj) = this.as_object() else {
        return Err(cx.type_error(&format!(
            "Method WrapForValidIterator.{method} called on incompatible receiver"
        )));
    };
    if cx.agent.heap.kind(obj) != Kind::WrapForValidIterator {
        return Err(cx.type_error(&format!(
            "Method WrapForValidIterator.{method} called on incompatible receiver"
        )));
    }
    Ok(obj)
}

/// 27.1.3.2.1.1 `%WrapForValidIteratorPrototype%.next ( )`.
fn wrap_next(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let obj = require_wrapper(cx, this, "next")?;
    let heap = &cx.agent.heap;
    let iterator = heap.slot(obj, 0);
    let next_method = heap.slot(obj, 1);
    cx.call(next_method, iterator, &[])
}

/// 27.1.3.2.1.2 `%WrapForValidIteratorPrototype%.return ( )`.
fn wrap_return(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let obj = require_wrapper(cx, this, "return")?;
    let iterator = cx.agent.heap.slot(obj, 0);
    let return_key = PropKey::Key(cx.agent.names.return_);
    let return_method = cx.get_method(iterator, return_key)?;
    if return_method.is_undefined() {
        return Ok(iter_result(cx, Value::UNDEFINED, true));
    }
    cx.call(return_method, iterator, &[])
}

// =========================================================================
// %IteratorHelperPrototype%
// =========================================================================

/// 27.1.2.1.1 `%IteratorHelperPrototype%.next ( )`.
fn helper_next(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let (helper, op, state) = require_helper(cx, this, "next")?;
    if state == STATE_COMPLETED {
        return Ok(iter_result(cx, Value::UNDEFINED, true));
    }
    set_helper_state(cx, helper, op, STATE_EXECUTING);
    match op {
        OP_MAP => helper_next_map(cx, helper),
        OP_FILTER => helper_next_filter(cx, helper),
        OP_TAKE => helper_next_take(cx, helper),
        OP_DROP => helper_next_drop(cx, helper),
        OP_FLAT_MAP => helper_next_flat_map(cx, helper),
        OP_CONCAT => helper_next_concat(cx, helper),
        _ => {
            complete_helper(cx, helper, op);
            Ok(iter_result(cx, Value::UNDEFINED, true))
        }
    }
}

fn helper_next_map(cx: &mut Cx<'_>, helper: ObjRef) -> JsResult<Value> {
    let (iter, next, mapper, counter) = {
        let h = &cx.agent.heap;
        (
            h.slot(helper, SLOT_UNDERLYING_ITER),
            h.slot(helper, SLOT_UNDERLYING_NEXT),
            h.slot(helper, SLOT_AUX),
            h.slot(helper, SLOT_COUNTER).as_number().unwrap_or(0.0),
        )
    };
    let val = match iterator_step_value(cx, iter, next) {
        Ok(Some(v)) => v,
        Ok(None) => {
            complete_helper(cx, helper, OP_MAP);
            return Ok(iter_result(cx, Value::UNDEFINED, true));
        }
        Err(e) => {
            complete_helper(cx, helper, OP_MAP);
            return Err(e);
        }
    };
    cx.agent
        .heap
        .set_slot(helper, SLOT_COUNTER, Value::number(counter + 1.0));
    match cx.call(mapper, Value::UNDEFINED, &[val, Value::number(counter)]) {
        Ok(mapped) => {
            set_helper_state(cx, helper, OP_MAP, STATE_SUSPENDED_YIELD);
            Ok(iter_result(cx, mapped, false))
        }
        Err(e) => {
            let res = iterator_close_abrupt(cx, iter, e);
            complete_helper(cx, helper, OP_MAP);
            res
        }
    }
}

fn helper_next_filter(cx: &mut Cx<'_>, helper: ObjRef) -> JsResult<Value> {
    let (iter, next, predicate) = {
        let h = &cx.agent.heap;
        (
            h.slot(helper, SLOT_UNDERLYING_ITER),
            h.slot(helper, SLOT_UNDERLYING_NEXT),
            h.slot(helper, SLOT_AUX),
        )
    };
    let loop_mark = cx.roots_mark();
    loop {
        cx.reset_roots(loop_mark);
        cx.tick()?;
        let val = match iterator_step_value(cx, iter, next) {
            Ok(Some(v)) => v,
            Ok(None) => {
                cx.reset_roots(loop_mark);
                complete_helper(cx, helper, OP_FILTER);
                return Ok(iter_result(cx, Value::UNDEFINED, true));
            }
            Err(e) => {
                cx.reset_roots(loop_mark);
                complete_helper(cx, helper, OP_FILTER);
                return Err(e);
            }
        };
        cx.root(val);
        let counter = cx
            .agent
            .heap
            .slot(helper, SLOT_COUNTER)
            .as_number()
            .unwrap_or(0.0);
        cx.agent
            .heap
            .set_slot(helper, SLOT_COUNTER, Value::number(counter + 1.0));
        let selected = match cx.call(predicate, Value::UNDEFINED, &[val, Value::number(counter)]) {
            Ok(v) => v,
            Err(e) => {
                cx.reset_roots(loop_mark);
                let res = iterator_close_abrupt(cx, iter, e);
                complete_helper(cx, helper, OP_FILTER);
                return res;
            }
        };
        if cx.to_boolean(selected) {
            set_helper_state(cx, helper, OP_FILTER, STATE_SUSPENDED_YIELD);
            let out = iter_result(cx, val, false);
            cx.reset_roots(loop_mark);
            return Ok(out);
        }
    }
}

fn helper_next_take(cx: &mut Cx<'_>, helper: ObjRef) -> JsResult<Value> {
    let (iter, next, remaining) = {
        let h = &cx.agent.heap;
        (
            h.slot(helper, SLOT_UNDERLYING_ITER),
            h.slot(helper, SLOT_UNDERLYING_NEXT),
            h.slot(helper, SLOT_COUNTER).as_number().unwrap_or(0.0),
        )
    };
    if remaining == 0.0 {
        let close_res = iterator_close_normal(cx, iter);
        complete_helper(cx, helper, OP_TAKE);
        close_res?;
        return Ok(iter_result(cx, Value::UNDEFINED, true));
    }
    if remaining.is_finite() {
        cx.agent
            .heap
            .set_slot(helper, SLOT_COUNTER, Value::number(remaining - 1.0));
    }
    match iterator_step_value(cx, iter, next) {
        Ok(Some(v)) => {
            set_helper_state(cx, helper, OP_TAKE, STATE_SUSPENDED_YIELD);
            Ok(iter_result(cx, v, false))
        }
        Ok(None) => {
            complete_helper(cx, helper, OP_TAKE);
            Ok(iter_result(cx, Value::UNDEFINED, true))
        }
        Err(e) => {
            complete_helper(cx, helper, OP_TAKE);
            Err(e)
        }
    }
}

fn helper_next_drop(cx: &mut Cx<'_>, helper: ObjRef) -> JsResult<Value> {
    let (iter, next, mut remaining) = {
        let h = &cx.agent.heap;
        (
            h.slot(helper, SLOT_UNDERLYING_ITER),
            h.slot(helper, SLOT_UNDERLYING_NEXT),
            h.slot(helper, SLOT_COUNTER).as_number().unwrap_or(0.0),
        )
    };
    let loop_mark = cx.roots_mark();
    while remaining > 0.0 {
        cx.reset_roots(loop_mark);
        cx.tick()?;
        if remaining.is_finite() {
            remaining -= 1.0;
            cx.agent
                .heap
                .set_slot(helper, SLOT_COUNTER, Value::number(remaining));
        }
        match iterator_step_only(cx, iter, next) {
            Ok(true) => {}
            Ok(false) => {
                cx.reset_roots(loop_mark);
                complete_helper(cx, helper, OP_DROP);
                return Ok(iter_result(cx, Value::UNDEFINED, true));
            }
            Err(e) => {
                cx.reset_roots(loop_mark);
                complete_helper(cx, helper, OP_DROP);
                return Err(e);
            }
        }
    }
    cx.reset_roots(loop_mark);
    match iterator_step_value(cx, iter, next) {
        Ok(Some(v)) => {
            set_helper_state(cx, helper, OP_DROP, STATE_SUSPENDED_YIELD);
            Ok(iter_result(cx, v, false))
        }
        Ok(None) => {
            complete_helper(cx, helper, OP_DROP);
            Ok(iter_result(cx, Value::UNDEFINED, true))
        }
        Err(e) => {
            complete_helper(cx, helper, OP_DROP);
            Err(e)
        }
    }
}

fn helper_next_flat_map(cx: &mut Cx<'_>, helper: ObjRef) -> JsResult<Value> {
    let (outer_iter, outer_next, mapper) = {
        let h = &cx.agent.heap;
        (
            h.slot(helper, SLOT_UNDERLYING_ITER),
            h.slot(helper, SLOT_UNDERLYING_NEXT),
            h.slot(helper, SLOT_AUX),
        )
    };
    let loop_mark = cx.roots_mark();
    loop {
        cx.reset_roots(loop_mark);
        cx.tick()?;
        let (inner_iter, inner_next) = {
            let h = &cx.agent.heap;
            (
                h.slot(helper, SLOT_INNER_ITER),
                h.slot(helper, SLOT_INNER_NEXT),
            )
        };
        if !inner_iter.is_undefined() {
            match iterator_step_value(cx, inner_iter, inner_next) {
                Ok(Some(v)) => {
                    set_helper_state(cx, helper, OP_FLAT_MAP, STATE_SUSPENDED_YIELD);
                    let out = iter_result(cx, v, false);
                    cx.reset_roots(loop_mark);
                    return Ok(out);
                }
                Ok(None) => {
                    let h = &mut cx.agent.heap;
                    h.set_slot(helper, SLOT_INNER_ITER, Value::UNDEFINED);
                    h.set_slot(helper, SLOT_INNER_NEXT, Value::UNDEFINED);
                    continue;
                }
                Err(e) => {
                    // Inner step threw: do NOT close inner; close outer abruptly.
                    let h = &mut cx.agent.heap;
                    h.set_slot(helper, SLOT_INNER_ITER, Value::UNDEFINED);
                    h.set_slot(helper, SLOT_INNER_NEXT, Value::UNDEFINED);
                    cx.reset_roots(loop_mark);
                    let res = iterator_close_abrupt(cx, outer_iter, e);
                    complete_helper(cx, helper, OP_FLAT_MAP);
                    return res;
                }
            }
        }
        let val = match iterator_step_value(cx, outer_iter, outer_next) {
            Ok(Some(v)) => v,
            Ok(None) => {
                cx.reset_roots(loop_mark);
                complete_helper(cx, helper, OP_FLAT_MAP);
                return Ok(iter_result(cx, Value::UNDEFINED, true));
            }
            Err(e) => {
                cx.reset_roots(loop_mark);
                complete_helper(cx, helper, OP_FLAT_MAP);
                return Err(e);
            }
        };
        let counter = cx
            .agent
            .heap
            .slot(helper, SLOT_COUNTER)
            .as_number()
            .unwrap_or(0.0);
        cx.agent
            .heap
            .set_slot(helper, SLOT_COUNTER, Value::number(counter + 1.0));
        let mapped = match cx.call(mapper, Value::UNDEFINED, &[val, Value::number(counter)]) {
            Ok(v) => v,
            Err(e) => {
                cx.reset_roots(loop_mark);
                let res = iterator_close_abrupt(cx, outer_iter, e);
                complete_helper(cx, helper, OP_FLAT_MAP);
                return res;
            }
        };
        cx.root(mapped);
        let (inner_obj, next_fn) =
            match get_iterator_flattenable(cx, mapped, PrimitiveHandling::RejectPrimitives) {
                Ok(pair) => pair,
                Err(e) => {
                    cx.reset_roots(loop_mark);
                    let res = iterator_close_abrupt(cx, outer_iter, e);
                    complete_helper(cx, helper, OP_FLAT_MAP);
                    return res;
                }
            };
        let h = &mut cx.agent.heap;
        h.set_slot(helper, SLOT_INNER_ITER, Value::object(inner_obj));
        h.set_slot(helper, SLOT_INNER_NEXT, next_fn);
    }
}

fn helper_next_concat(cx: &mut Cx<'_>, helper: ObjRef) -> JsResult<Value> {
    let loop_mark = cx.roots_mark();
    loop {
        cx.reset_roots(loop_mark);
        cx.tick()?;
        let (inner_iter, inner_next) = {
            let h = &cx.agent.heap;
            (
                h.slot(helper, SLOT_INNER_ITER),
                h.slot(helper, SLOT_INNER_NEXT),
            )
        };
        if !inner_iter.is_undefined() {
            match iterator_step_value(cx, inner_iter, inner_next) {
                Ok(Some(v)) => {
                    set_helper_state(cx, helper, OP_CONCAT, STATE_SUSPENDED_YIELD);
                    let out = iter_result(cx, v, false);
                    cx.reset_roots(loop_mark);
                    return Ok(out);
                }
                Ok(None) => {
                    let h = &mut cx.agent.heap;
                    h.set_slot(helper, SLOT_INNER_ITER, Value::UNDEFINED);
                    h.set_slot(helper, SLOT_INNER_NEXT, Value::UNDEFINED);
                    continue;
                }
                Err(e) => {
                    cx.reset_roots(loop_mark);
                    complete_helper(cx, helper, OP_CONCAT);
                    return Err(e);
                }
            }
        }
        let next_pair = {
            let h = &cx.agent.heap;
            let list_val = h.slot(helper, SLOT_AUX);
            let cursor = h.slot(helper, SLOT_COUNTER).as_raw().unwrap_or(0);
            list_val.as_object().and_then(|list_obj| {
                let li = h.idx(list_obj);
                let len = h.dense_len(li);
                if cursor + 1 < len {
                    Some((
                        cursor,
                        h.dense_get(li, cursor),
                        h.dense_get(li, cursor + 1),
                    ))
                } else {
                    None
                }
            })
        };
        let Some((cursor, item, method)) = next_pair else {
            cx.reset_roots(loop_mark);
            complete_helper(cx, helper, OP_CONCAT);
            return Ok(iter_result(cx, Value::UNDEFINED, true));
        };
        cx.agent
            .heap
            .set_slot(helper, SLOT_COUNTER, Value::raw(cursor + 2));
        let opened = (|| -> JsResult<(ObjRef, Value)> {
            let iterator = cx.call(method, item, &[])?;
            let Some(iter_obj) = iterator.as_object() else {
                return Err(cx.type_error("Result of the Symbol.iterator method is not an object"));
            };
            cx.root(iterator);
            let next_key = PropKey::Key(cx.agent.names.next);
            let next_method = cx.get(iter_obj, next_key, iterator)?;
            Ok((iter_obj, next_method))
        })();
        match opened {
            Ok((iter_obj, next_method)) => {
                let h = &mut cx.agent.heap;
                h.set_slot(helper, SLOT_INNER_ITER, Value::object(iter_obj));
                h.set_slot(helper, SLOT_INNER_NEXT, next_method);
            }
            Err(e) => {
                cx.reset_roots(loop_mark);
                complete_helper(cx, helper, OP_CONCAT);
                return Err(e);
            }
        }
    }
}

/// 27.1.2.1.2 `%IteratorHelperPrototype%.return ( )`.
fn helper_return(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let (helper, op, state) = require_helper(cx, this, "return")?;
    match state {
        STATE_COMPLETED => Ok(iter_result(cx, Value::UNDEFINED, true)),
        STATE_SUSPENDED_START => {
            // Step 4: transition to completed BEFORE closing underlying iterators.
            let underlying = cx.agent.heap.slot(helper, SLOT_UNDERLYING_ITER);
            cx.root(underlying);
            complete_helper(cx, helper, op);
            if !underlying.is_undefined() {
                iterator_close_normal(cx, underlying)?;
            }
            Ok(iter_result(cx, Value::UNDEFINED, true))
        }
        STATE_SUSPENDED_YIELD => {
            // Step 6: GeneratorResumeAbrupt sets state to executing while closing.
            set_helper_state(cx, helper, op, STATE_EXECUTING);
            let (underlying, inner) = {
                let h = &cx.agent.heap;
                (
                    h.slot(helper, SLOT_UNDERLYING_ITER),
                    h.slot(helper, SLOT_INNER_ITER),
                )
            };
            let res = match op {
                OP_CONCAT => {
                    if !inner.is_undefined() {
                        iterator_close_normal(cx, inner)
                    } else {
                        Ok(())
                    }
                }
                OP_FLAT_MAP => {
                    let inner_res = if !inner.is_undefined() {
                        iterator_close_normal(cx, inner)
                    } else {
                        Ok(())
                    };
                    match inner_res {
                        Ok(()) => iterator_close_normal(cx, underlying),
                        Err(e) => iterator_close_abrupt(cx, underlying, e),
                    }
                }
                _ => iterator_close_normal(cx, underlying),
            };
            complete_helper(cx, helper, op);
            res?;
            Ok(iter_result(cx, Value::UNDEFINED, true))
        }
        _ => Err(cx.type_error("Iterator helper is already running")),
    }
}

// =========================================================================
// %Iterator.prototype% accessors & methods
// =========================================================================

fn iterator_self(_cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    Ok(this)
}

/// 27.1.4.1 `get Iterator.prototype.constructor`.
fn proto_constructor_get(cx: &mut Cx<'_>, _this: Value, _args: Args) -> JsResult<Value> {
    Ok(Value::object(cx.intrinsic(Intrinsic::Iterator)))
}

/// 27.1.4.1 `set Iterator.prototype.constructor`.
fn proto_constructor_set(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let home = cx.intrinsic(Intrinsic::IteratorPrototype);
    let key = PropKey::Key(cx.agent.names.constructor);
    let value = args.get(cx, 0);
    setter_that_ignores_prototype_properties(cx, this, home, key, value)?;
    Ok(Value::UNDEFINED)
}

/// 27.1.4.14 `get Iterator.prototype [ @@toStringTag ]`.
fn proto_tag_get(cx: &mut Cx<'_>, _this: Value, _args: Args) -> JsResult<Value> {
    Ok(cx.string("Iterator"))
}

/// 27.1.4.14 `set Iterator.prototype [ @@toStringTag ]`.
fn proto_tag_set(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let home = cx.intrinsic(Intrinsic::IteratorPrototype);
    let key = WellKnown::ToStringTag.key();
    let value = args.get(cx, 0);
    setter_that_ignores_prototype_properties(cx, this, home, key, value)?;
    Ok(Value::UNDEFINED)
}

/// 27.1.4.8 `Iterator.prototype.map ( mapper )`.
fn proto_map(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let obj = require_object(cx, this, "Iterator.prototype.map")?;
    let mapper = args.get(cx, 0);
    validate_callable(cx, obj, mapper, "mapper")?;
    let next_method = get_iterator_direct(cx, obj)?;
    let helper = new_helper(
        cx,
        OP_MAP,
        Value::object(obj),
        next_method,
        mapper,
        Value::int(0),
    )?;
    Ok(Value::object(helper))
}

/// 27.1.4.4 `Iterator.prototype.filter ( predicate )`.
fn proto_filter(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let obj = require_object(cx, this, "Iterator.prototype.filter")?;
    let predicate = args.get(cx, 0);
    validate_callable(cx, obj, predicate, "predicate")?;
    let next_method = get_iterator_direct(cx, obj)?;
    let helper = new_helper(
        cx,
        OP_FILTER,
        Value::object(obj),
        next_method,
        predicate,
        Value::int(0),
    )?;
    Ok(Value::object(helper))
}

/// 27.1.4.11 `Iterator.prototype.take ( limit )`.
fn proto_take(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let obj = require_object(cx, this, "Iterator.prototype.take")?;
    let limit = validate_limit(cx, obj, args.get(cx, 0))?;
    let next_method = get_iterator_direct(cx, obj)?;
    let helper = new_helper(
        cx,
        OP_TAKE,
        Value::object(obj),
        next_method,
        Value::UNDEFINED,
        Value::number(limit),
    )?;
    Ok(Value::object(helper))
}

/// 27.1.4.2 `Iterator.prototype.drop ( limit )`.
fn proto_drop(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let obj = require_object(cx, this, "Iterator.prototype.drop")?;
    let limit = validate_limit(cx, obj, args.get(cx, 0))?;
    let next_method = get_iterator_direct(cx, obj)?;
    let helper = new_helper(
        cx,
        OP_DROP,
        Value::object(obj),
        next_method,
        Value::UNDEFINED,
        Value::number(limit),
    )?;
    Ok(Value::object(helper))
}

/// 27.1.4.6 `Iterator.prototype.flatMap ( mapper )`.
fn proto_flat_map(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let obj = require_object(cx, this, "Iterator.prototype.flatMap")?;
    let mapper = args.get(cx, 0);
    validate_callable(cx, obj, mapper, "mapper")?;
    let next_method = get_iterator_direct(cx, obj)?;
    let helper = new_helper(
        cx,
        OP_FLAT_MAP,
        Value::object(obj),
        next_method,
        mapper,
        Value::int(0),
    )?;
    Ok(Value::object(helper))
}

/// 27.1.4.9 `Iterator.prototype.reduce ( reducer [ , initialValue ] )`.
fn proto_reduce(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let obj = require_object(cx, this, "Iterator.prototype.reduce")?;
    let reducer = args.get(cx, 0);
    validate_callable(cx, obj, reducer, "reducer")?;
    let next_method = get_iterator_direct(cx, obj)?;
    cx.root(next_method);
    let iter_val = Value::object(obj);
    let (mut acc, mut counter) = if args.len() < 2 {
        let Some(first) = iterator_step_value(cx, iter_val, next_method)? else {
            return Err(cx.type_error("Reduce of empty iterator with no initial value"));
        };
        (first, 1.0f64)
    } else {
        (args.get(cx, 1), 0.0f64)
    };
    let loop_mark = cx.roots_mark();
    loop {
        cx.reset_roots(loop_mark);
        cx.root(acc);
        cx.tick()?;
        let Some(val) = iterator_step_value(cx, iter_val, next_method)? else {
            return Ok(acc);
        };
        match cx.call(
            reducer,
            Value::UNDEFINED,
            &[acc, val, Value::number(counter)],
        ) {
            Ok(next_acc) => {
                acc = next_acc;
                counter += 1.0;
            }
            Err(e) => return iterator_close_abrupt(cx, iter_val, e),
        }
    }
}

/// 27.1.4.12 `Iterator.prototype.toArray ( )`.
fn proto_to_array(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let obj = require_object(cx, this, "Iterator.prototype.toArray")?;
    let next_method = get_iterator_direct(cx, obj)?;
    cx.root(next_method);
    let array = cx.new_array(0);
    check_poison(cx)?;
    cx.root(Value::object(array));
    let iter_val = Value::object(obj);
    let loop_mark = cx.roots_mark();
    let mut index: u32 = 0;
    loop {
        cx.reset_roots(loop_mark);
        cx.tick()?;
        let Some(val) = iterator_step_value(cx, iter_val, next_method)? else {
            return Ok(Value::object(array));
        };
        if index == u32::MAX {
            return Err(cx.range_error("Invalid array length"));
        }
        let heap = &mut cx.agent.heap;
        let ai = heap.idx(array);
        if !heap.dense_set(ai, index, val) {
            check_poison(cx)?;
            return Err(cx.terminate(Termination::OutOfMemory));
        }
        check_poison(cx)?;
        index += 1;
    }
}

/// 27.1.4.7 `Iterator.prototype.forEach ( procedure )`.
fn proto_for_each(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let obj = require_object(cx, this, "Iterator.prototype.forEach")?;
    let procedure = args.get(cx, 0);
    validate_callable(cx, obj, procedure, "procedure")?;
    let next_method = get_iterator_direct(cx, obj)?;
    cx.root(next_method);
    let iter_val = Value::object(obj);
    let loop_mark = cx.roots_mark();
    let mut counter: f64 = 0.0;
    loop {
        cx.reset_roots(loop_mark);
        cx.tick()?;
        let Some(val) = iterator_step_value(cx, iter_val, next_method)? else {
            return Ok(Value::UNDEFINED);
        };
        if let Err(e) = cx.call(procedure, Value::UNDEFINED, &[val, Value::number(counter)]) {
            return iterator_close_abrupt(cx, iter_val, e);
        }
        counter += 1.0;
    }
}

/// 27.1.4.10 `Iterator.prototype.some ( predicate )`.
fn proto_some(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let obj = require_object(cx, this, "Iterator.prototype.some")?;
    let predicate = args.get(cx, 0);
    validate_callable(cx, obj, predicate, "predicate")?;
    let next_method = get_iterator_direct(cx, obj)?;
    cx.root(next_method);
    let iter_val = Value::object(obj);
    let loop_mark = cx.roots_mark();
    let mut counter: f64 = 0.0;
    loop {
        cx.reset_roots(loop_mark);
        cx.tick()?;
        let Some(val) = iterator_step_value(cx, iter_val, next_method)? else {
            return Ok(Value::FALSE);
        };
        let selected = match cx.call(predicate, Value::UNDEFINED, &[val, Value::number(counter)]) {
            Ok(v) => v,
            Err(e) => return iterator_close_abrupt(cx, iter_val, e),
        };
        if cx.to_boolean(selected) {
            iterator_close_normal(cx, iter_val)?;
            return Ok(Value::TRUE);
        }
        counter += 1.0;
    }
}

/// 27.1.4.3 `Iterator.prototype.every ( predicate )`.
fn proto_every(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let obj = require_object(cx, this, "Iterator.prototype.every")?;
    let predicate = args.get(cx, 0);
    validate_callable(cx, obj, predicate, "predicate")?;
    let next_method = get_iterator_direct(cx, obj)?;
    cx.root(next_method);
    let iter_val = Value::object(obj);
    let loop_mark = cx.roots_mark();
    let mut counter: f64 = 0.0;
    loop {
        cx.reset_roots(loop_mark);
        cx.tick()?;
        let Some(val) = iterator_step_value(cx, iter_val, next_method)? else {
            return Ok(Value::TRUE);
        };
        let selected = match cx.call(predicate, Value::UNDEFINED, &[val, Value::number(counter)]) {
            Ok(v) => v,
            Err(e) => return iterator_close_abrupt(cx, iter_val, e),
        };
        if !cx.to_boolean(selected) {
            iterator_close_normal(cx, iter_val)?;
            return Ok(Value::FALSE);
        }
        counter += 1.0;
    }
}

/// 27.1.4.5 `Iterator.prototype.find ( predicate )`.
fn proto_find(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let obj = require_object(cx, this, "Iterator.prototype.find")?;
    let predicate = args.get(cx, 0);
    validate_callable(cx, obj, predicate, "predicate")?;
    let next_method = get_iterator_direct(cx, obj)?;
    cx.root(next_method);
    let iter_val = Value::object(obj);
    let loop_mark = cx.roots_mark();
    let mut counter: f64 = 0.0;
    loop {
        cx.reset_roots(loop_mark);
        cx.tick()?;
        let Some(val) = iterator_step_value(cx, iter_val, next_method)? else {
            return Ok(Value::UNDEFINED);
        };
        cx.root(val);
        let selected = match cx.call(predicate, Value::UNDEFINED, &[val, Value::number(counter)]) {
            Ok(v) => v,
            Err(e) => return iterator_close_abrupt(cx, iter_val, e),
        };
        if cx.to_boolean(selected) {
            iterator_close_normal(cx, iter_val)?;
            return Ok(val);
        }
        counter += 1.0;
    }
}
