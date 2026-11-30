//! `Array.fromAsync` (ES2026, 23.1.2.2).
//!
//! Its steps are those of an async function (`AsyncFunctionStart` of an
//! abstract closure that awaits), so they are written as one: a small
//! self-hosted async function, compiled once per realm when
//! `Array.fromAsync` is first called and kept as the intrinsic
//! `ArrayFromAsyncBody`. The body reads no global and no property of its
//! own: every abstract operation it needs comes from one native helper,
//! `H(op, ...)`, so nothing a script does to the global object or to the
//! prototypes can change what it does. The body is never visible to script.

use crate::heap::{PropKey, WellKnown};
use crate::value::Value;
use crate::vm::native::{Args, NativeSpec};
use crate::vm::{Cx, ErrorKind, Intrinsic, JsResult};

static HELPER: NativeSpec = NativeSpec::function("", 5, helper);

/// The self-hosted steps. `H` is [`helper`]; the numbers are its operations.
const SOURCE: &str = r#"(function (H) {
  'use strict';
  return async function (C, items, mapfn, thisArg) {
    var mapping = false;
    if (mapfn !== void 0) {
      if (!H(9, mapfn)) throw H(18, 'Array.fromAsync: the mapper is not a function');
      mapping = true;
    }
    var usingAsync = H(0, items);
    var usingSync = void 0;
    if (usingAsync === void 0) usingSync = H(1, items);
    var record = void 0;
    if (usingAsync !== void 0) record = H(2, items, usingAsync);
    else if (usingSync !== void 0) record = H(3, H(2, items, usingSync));
    var A, k, value, method;
    if (record !== void 0) {
      A = H(4, C) ? H(5, C) : H(7, 0);
      k = 0;
      while (true) {
        try {
          if (k >= 9007199254740991) throw H(18, 'Array.fromAsync: too many elements');
        } catch (error) {
          try { method = H(17, record); } catch (ignored) { throw error; }
          if (method !== void 0) {
            try { await H(8, method, H(21, record)); } catch (ignored) {}
          }
          throw error;
        }
        var next = await H(19, record);
        if (!H(10, next)) throw H(18, 'Array.fromAsync: the iterator result is not an object');
        if (H(15, next)) {
          H(12, A, k);
          return A;
        }
        value = H(16, next);
        try {
          if (mapping) value = await H(8, mapfn, thisArg, value, k);
          H(11, A, k, value);
        } catch (error) {
          // AsyncIteratorClose(iteratorRecord, ThrowCompletion(error)).
          try { method = H(17, record); } catch (ignored) { throw error; }
          if (method !== void 0) {
            try { await H(8, method, H(21, record)); } catch (ignored) {}
          }
          throw error;
        }
        k = k + 1;
      }
    }
    var arrayLike = H(13, items);
    var len = H(14, arrayLike);
    A = H(4, C) ? H(6, C, len) : H(7, len);
    k = 0;
    while (k < len) {
      value = await H(20, arrayLike, k);
      if (mapping) value = await H(8, mapfn, thisArg, value, k);
      H(11, A, k, value);
      k = k + 1;
    }
    H(12, A, len);
    return A;
  };
})"#;

/// 23.1.2.2 Array.fromAsync ( asyncItems [ , mapper [ , thisArg ] ] ).
pub(super) fn from_async(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let body = match cx.intrinsic_if_created(Intrinsic::ArrayFromAsyncBody) {
        Some(body) => Value::object(body),
        None => {
            let realm = cx.current_realm();
            let factory = cx.eval_script_nested(SOURCE, realm)?;
            cx.root(factory);
            let helper = Value::object(cx.native_function(&HELPER));
            cx.root(helper);
            let body = cx.call(factory, Value::UNDEFINED, &[helper])?;
            match body.as_object() {
                Some(b) => cx.set_intrinsic(Intrinsic::ArrayFromAsyncBody, b),
                None => return Err(cx.internal("Array.fromAsync body is not a function")),
            }
            body
        }
    };
    let (items, mapper, this_arg) = (args.get(cx, 0), args.get(cx, 1), args.get(cx, 2));
    cx.call(body, Value::UNDEFINED, &[this, items, mapper, this_arg])
}

/// The abstract operations of the self-hosted body.
fn helper(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let op = args.get(cx, 0).as_int().unwrap_or(-1);
    let (a, b) = (args.get(cx, 1), args.get(cx, 2));
    match op {
        // GetMethod(items, @@asyncIterator), GetMethod(items, @@iterator).
        0 => cx.get_method(a, WellKnown::AsyncIterator.key()),
        1 => cx.get_method(a, WellKnown::Iterator.key()),
        // GetIteratorFromMethod(items, method).
        2 => cx.get_iterator_from_method(a, b),
        // CreateAsyncFromSyncIterator(record).
        3 => cx.create_async_from_sync_iterator(a),
        4 => Ok(Value::boolean(cx.is_constructor(a))),
        5 => cx.construct(a, &[], a),
        6 => cx.construct(a, &[b], a),
        // ArrayCreate(len).
        7 => {
            let length = cx.to_number(a)?;
            if length > f64::from(u32::MAX) {
                return Err(cx.range_error("Invalid array length"));
            }
            let array = cx.new_array(0);
            let key = PropKey::Key(cx.agent.names.length);
            cx.set_or_throw(array, key, Value::number(length))?;
            Ok(Value::object(array))
        }
        // Call(f, thisArg, « value, k »).
        8 => {
            if args.len() <= 3 {
                cx.call(a, b, &[])
            } else {
                let (value, k) = (args.get(cx, 3), args.get(cx, 4));
                cx.call(a, b, &[value, k])
            }
        }
        9 => Ok(Value::boolean(cx.is_callable(a))),
        10 => Ok(Value::boolean(a.is_object())),
        // CreateDataPropertyOrThrow(A, ToString(k), value).
        11 => {
            let Some(array) = a.as_object() else {
                return Err(cx.type_error("Array.fromAsync: not an object"));
            };
            let key = cx.to_property_key(b)?;
            let value = args.get(cx, 3);
            cx.create_data_property_or_throw(array, key, value)?;
            Ok(Value::UNDEFINED)
        }
        // Set(A, "length", len, true).
        12 => {
            let Some(array) = a.as_object() else {
                return Err(cx.type_error("Array.fromAsync: not an object"));
            };
            let key = PropKey::Key(cx.agent.names.length);
            cx.set_or_throw(array, key, b)?;
            Ok(Value::UNDEFINED)
        }
        13 => Ok(Value::object(cx.to_object(a)?)),
        // LengthOfArrayLike(arrayLike).
        14 => {
            let Some(object) = a.as_object() else {
                return Err(cx.type_error("Array.fromAsync: not an object"));
            };
            let length = cx.length_of(object)?;
            Ok(Value::number(length as f64))
        }
        // IteratorComplete(result), IteratorValue(result).
        15 | 16 => {
            let Some(object) = a.as_object() else {
                return Err(cx.type_error("Iterator result is not an object"));
            };
            if op == 15 {
                let key = PropKey::Key(cx.agent.names.done);
                let done = cx.get(object, key, a)?;
                Ok(Value::boolean(cx.to_boolean(done)))
            } else {
                let key = PropKey::Key(cx.agent.names.value);
                cx.get(object, key, a)
            }
        }
        // GetMethod(record.[[Iterator]], "return").
        17 => {
            let iterator = record_slot(cx, a, 0);
            let key = PropKey::Key(cx.agent.names.return_);
            cx.get_method(iterator, key)
        }
        18 => {
            let message = cx.to_rust_string(a)?;
            Ok(Value::object(cx.new_error(ErrorKind::TypeError, &message)))
        }
        // Call(record.[[NextMethod]], record.[[Iterator]]).
        19 => {
            let (iterator, next) = (record_slot(cx, a, 0), record_slot(cx, a, 1));
            cx.call(next, iterator, &[])
        }
        // Get(arrayLike, ToString(k)).
        20 => {
            let Some(object) = a.as_object() else {
                return Err(cx.type_error("Array.fromAsync: not an object"));
            };
            let key = cx.to_property_key(b)?;
            cx.get(object, key, a)
        }
        21 => Ok(record_slot(cx, a, 0)),
        _ => Err(cx.internal("unknown Array.fromAsync operation")),
    }
}

fn record_slot(cx: &Cx<'_>, record: Value, slot: usize) -> Value {
    match record.as_object() {
        Some(r) if cx.agent.heap.kind(r) == crate::heap::Kind::IteratorRecord => {
            cx.agent.heap.slot(r, slot)
        }
        _ => Value::UNDEFINED,
    }
}
