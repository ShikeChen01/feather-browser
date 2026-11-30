//! The `Atomics` object (ECMA-262 25.4).
//!
//! An agent runs on one thread and shares no memory with another, so
//! every operation is a plain read-modify-write of the buffer's bytes.
//! `Atomics.wait` on an agent that can block has nobody to wake it: it
//! answers "not-equal" or "timed-out" at once. `Atomics.waitAsync` queues
//! a waiter on the agent (`Agent::waiters`) that `Atomics.notify` resolves
//! with "ok"; a waiter with a finite timeout is never timed out, since
//! the engine has no timers (the host's).

use super::define_tag;
use crate::heap::shape::ATTR_DEFAULT;
use crate::value::{ObjRef, Value};
use crate::vm::native::{Args, NativeSpec};
use crate::vm::typed::{ElemType, Numeric, View, decode, encode, read_word, write_word};
use crate::vm::{Cx, Intrinsic, JsResult};

static ATOMICS: &[NativeSpec] = &[
    NativeSpec::function("add", 3, add),
    NativeSpec::function("and", 3, and),
    NativeSpec::function("compareExchange", 4, compare_exchange),
    NativeSpec::function("exchange", 3, exchange),
    NativeSpec::function("isLockFree", 1, is_lock_free),
    NativeSpec::function("load", 2, load),
    NativeSpec::function("notify", 3, notify),
    NativeSpec::function("or", 3, or),
    NativeSpec::function("pause", 0, pause),
    NativeSpec::function("store", 3, store),
    NativeSpec::function("sub", 3, sub),
    NativeSpec::function("wait", 4, wait),
    NativeSpec::function("waitAsync", 4, wait_async),
    NativeSpec::function("xor", 3, xor),
];

pub(super) fn create(cx: &mut Cx<'_>) {
    let atomics = cx.new_object();
    cx.define_functions(atomics, ATOMICS);
    define_tag(cx, atomics, "Atomics");
    cx.set_intrinsic(Intrinsic::Atomics, atomics);
}

/// 25.4.3.1 ValidateIntegerTypedArray.
fn validate_integer(cx: &mut Cx<'_>, value: Value, waitable: bool) -> JsResult<(ObjRef, View, usize)> {
    let Some(o) = value.as_object() else {
        return Err(cx.type_error("Atomics operation on a value that is not a typed array"));
    };
    let Some(v) = cx.ta_parts(o) else {
        return Err(cx.type_error("Atomics operation on an object that is not a typed array"));
    };
    let Some(len) = cx.view_elements(&v) else {
        return Err(cx.type_error("Atomics operation on a detached or out-of-bounds typed array"));
    };
    let ok = if waitable {
        matches!(v.ty, ElemType::Int32 | ElemType::BigInt64)
    } else {
        !matches!(
            v.ty,
            ElemType::Uint8C | ElemType::Float16 | ElemType::Float32 | ElemType::Float64
        )
    };
    if !ok {
        return Err(cx.type_error("Atomics operation on a typed array of the wrong type"));
    }
    Ok((o, v, len))
}

/// 25.4.3.2 ValidateAtomicAccess: the byte index in the buffer.
fn validate_access(cx: &mut Cx<'_>, v: &View, len: usize, index: Value) -> JsResult<usize> {
    let access = cx.to_index(index)?;
    if access >= len as u64 {
        return Err(cx.range_error("Atomics access index out of range"));
    }
    Ok(access as usize * v.ty.size() + v.offset)
}

/// 25.4.3.4 RevalidateAtomicAccess.
fn revalidate(cx: &mut Cx<'_>, o: ObjRef, byte_index: usize) -> JsResult<View> {
    let Some(v) = cx.ta_parts(o) else {
        return Err(cx.type_error("Not a typed array"));
    };
    if cx.view_elements(&v).is_none() {
        return Err(cx.type_error("Atomics operation on a detached or out-of-bounds typed array"));
    }
    let buffer_len = cx.buffer_len(v.buffer).unwrap_or(0);
    if byte_index >= buffer_len {
        return Err(cx.range_error("Atomics access index out of range"));
    }
    Ok(v)
}

/// The operand of an atomic operation: ToBigInt, or
/// 𝔽(ToIntegerOrInfinity(value)).
fn operand(cx: &mut Cx<'_>, ty: ElemType, value: Value) -> JsResult<(Numeric, Value)> {
    if ty.is_bigint() {
        let b = cx.to_bigint(value)?;
        let bits = cx.agent.heap.bigint(b).to_u64();
        Ok((Numeric::Big(bits), Value::bigint(b)))
    } else {
        let n = cx.to_integer_or_infinity(value)?;
        Ok((Numeric::Num(n), Value::number(n)))
    }
}

/// Reads the word at `byte_index`, stores `op(old)` there and returns the
/// old element.
fn modify(cx: &mut Cx<'_>, v: &View, byte_index: usize, op: impl Fn(u64) -> Option<u64>) -> Value {
    let size = v.ty.size();
    let heap = &mut cx.agent.heap;
    let mut old = 0u64;
    if let Some(id) = heap.buffer_id(v.buffer)
        && let Some(b) = heap.buffer_mut(id)
        && let Some(w) = read_word(&b.bytes, byte_index, size, true)
    {
        old = w;
        if let Some(new) = op(w) {
            write_word(&mut b.bytes, byte_index, size, new, true);
        }
    }
    cx.elem_value(decode(v.ty, old))
}

/// 25.4.3.17 AtomicReadModifyWrite.
fn read_modify_write(cx: &mut Cx<'_>, args: Args, op: fn(u64, u64) -> u64) -> JsResult<Value> {
    let (o, v, len) = validate_integer(cx, args.get(cx, 0), false)?;
    let byte_index = validate_access(cx, &v, len, args.get(cx, 1))?;
    let (n, _) = operand(cx, v.ty, args.get(cx, 2))?;
    let v = revalidate(cx, o, byte_index)?;
    let operand = encode(v.ty, n);
    Ok(modify(cx, &v, byte_index, |old| Some(op(old, operand))))
}

fn add(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    read_modify_write(cx, args, u64::wrapping_add)
}

fn sub(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    read_modify_write(cx, args, u64::wrapping_sub)
}

fn and(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    read_modify_write(cx, args, |a, b| a & b)
}

fn or(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    read_modify_write(cx, args, |a, b| a | b)
}

fn xor(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    read_modify_write(cx, args, |a, b| a ^ b)
}

fn exchange(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    read_modify_write(cx, args, |_, b| b)
}

/// The low `size` bytes of a word.
fn masked(w: u64, size: usize) -> u64 {
    if size >= 8 { w } else { w & ((1u64 << (8 * size)) - 1) }
}

/// 25.4.6 Atomics.compareExchange.
fn compare_exchange(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let (o, v, len) = validate_integer(cx, args.get(cx, 0), false)?;
    let byte_index = validate_access(cx, &v, len, args.get(cx, 1))?;
    let (expected, _) = operand(cx, v.ty, args.get(cx, 2))?;
    let (replacement, _) = operand(cx, v.ty, args.get(cx, 3))?;
    let v = revalidate(cx, o, byte_index)?;
    let size = v.ty.size();
    let expected = masked(encode(v.ty, expected), size);
    let replacement = encode(v.ty, replacement);
    Ok(modify(cx, &v, byte_index, |old| {
        (masked(old, size) == expected).then_some(replacement)
    }))
}

/// 25.4.9 Atomics.load.
fn load(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let (o, v, len) = validate_integer(cx, args.get(cx, 0), false)?;
    let byte_index = validate_access(cx, &v, len, args.get(cx, 1))?;
    let v = revalidate(cx, o, byte_index)?;
    Ok(cx.read_buffer(v.buffer, byte_index, v.ty, true))
}

/// 25.4.12 Atomics.store.
fn store(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let (o, v, len) = validate_integer(cx, args.get(cx, 0), false)?;
    let byte_index = validate_access(cx, &v, len, args.get(cx, 1))?;
    let (n, result) = operand(cx, v.ty, args.get(cx, 2))?;
    cx.root(result);
    let v = revalidate(cx, o, byte_index)?;
    cx.write_buffer(v.buffer, byte_index, v.ty, n, true);
    Ok(result)
}

/// 25.4.8 Atomics.isLockFree.
fn is_lock_free(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let n = cx.to_integer_or_infinity(args.get(cx, 0))?;
    Ok(Value::boolean(n == 1.0 || n == 2.0 || n == 4.0 || n == 8.0))
}

/// Atomics.pause ( [ N ] ).
fn pause(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let n = args.get(cx, 0);
    if !n.is_undefined() {
        match n.as_number() {
            Some(x) if x.is_finite() && x.fract() == 0.0 => {}
            _ => return Err(cx.type_error("Atomics.pause: the argument must be an integral Number")),
        }
    }
    Ok(Value::UNDEFINED)
}

/// What DoWait found before suspending: the arguments checked and
/// converted, and whether the value was there.
struct Wait {
    buffer: ObjRef,
    byte_index: usize,
    equal: bool,
    timeout: f64,
}

/// 25.4.3.14 DoWait, the steps before the agent would suspend.
fn do_wait(cx: &mut Cx<'_>, args: Args, sync: bool) -> JsResult<Wait> {
    let (_, v, len) = validate_integer(cx, args.get(cx, 0), true)?;
    if !cx.agent.heap.is_shared_buffer(v.buffer) {
        return Err(cx.type_error("Atomics.wait on a typed array that is not shared"));
    }
    let byte_index = validate_access(cx, &v, len, args.get(cx, 1))?;
    let value = args.get(cx, 2);
    let expected = if v.ty == ElemType::BigInt64 {
        let b = cx.to_bigint(value)?;
        cx.agent.heap.bigint(b).to_u64()
    } else {
        u64::from(cx.to_int32(value)? as u32)
    };
    let q = cx.to_number(args.get(cx, 3))?;
    let timeout = if q.is_nan() || q == f64::INFINITY {
        f64::INFINITY
    } else if q == f64::NEG_INFINITY {
        0.0
    } else {
        q.max(0.0)
    };
    if sync && !cx.agent.can_block {
        return Err(cx.type_error("Atomics.wait cannot be called in this context"));
    }
    let size = v.ty.size();
    let current = cx
        .agent
        .heap
        .buffer_of(v.buffer)
        .and_then(|b| read_word(&b.bytes, byte_index, size, true))
        .unwrap_or(0);
    Ok(Wait {
        buffer: v.buffer,
        byte_index,
        equal: masked(current, size) == masked(expected, size),
        timeout,
    })
}

/// 25.4.13 Atomics.wait.
fn wait(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let w = do_wait(cx, args, true)?;
    Ok(cx.string(if w.equal { "timed-out" } else { "not-equal" }))
}

/// `{ async, value }`.
fn wait_result(cx: &mut Cx<'_>, is_async: bool, value: Value) -> Value {
    let result = cx.new_object();
    let async_key = cx.key("async");
    cx.define_direct(result, async_key, Value::boolean(is_async), ATTR_DEFAULT);
    let value_key = cx.key("value");
    cx.define_direct(result, value_key, value, ATTR_DEFAULT);
    Value::object(result)
}

/// 25.4.14 Atomics.waitAsync.
fn wait_async(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let w = do_wait(cx, args, false)?;
    if !w.equal {
        let text = cx.string("not-equal");
        return Ok(wait_result(cx, false, text));
    }
    if w.timeout == 0.0 {
        let text = cx.string("timed-out");
        return Ok(wait_result(cx, false, text));
    }
    let realm = cx.agent.realm;
    let promise = cx.new_promise_in(realm);
    if cx.agent.waiters.try_reserve(1).is_err() {
        return Err(cx.terminate(crate::vm::Termination::OutOfMemory));
    }
    cx.agent
        .waiters
        .push((Value::object(w.buffer), w.byte_index, Value::object(promise)));
    Ok(wait_result(cx, true, Value::object(promise)))
}

/// 25.4.11 Atomics.notify.
fn notify(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let (_, v, len) = validate_integer(cx, args.get(cx, 0), true)?;
    let byte_index = validate_access(cx, &v, len, args.get(cx, 1))?;
    let count = args.get(cx, 2);
    let count = if count.is_undefined() {
        f64::INFINITY
    } else {
        cx.to_integer_or_infinity(count)?.max(0.0)
    };
    if !cx.agent.heap.is_shared_buffer(v.buffer) {
        return Ok(Value::int(0));
    }
    let buffer = Value::object(v.buffer);
    let mut woken = Vec::new();
    let mut kept = Vec::new();
    for waiter in std::mem::take(&mut cx.agent.waiters) {
        if (woken.len() as f64) < count && waiter.0 == buffer && waiter.1 == byte_index {
            woken.push(waiter.2);
        } else {
            kept.push(waiter);
        }
    }
    cx.agent.waiters = kept;
    let n = woken.len();
    let ok = cx.string("ok");
    cx.root(ok);
    for promise in woken {
        cx.root(promise);
        if let Some(p) = promise.as_object() {
            cx.resolve_promise(p, ok)?;
        }
    }
    Ok(Value::from_usize(n))
}
