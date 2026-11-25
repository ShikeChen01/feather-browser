//! Type conversion (7.1), comparison (7.2) and the operators that are
//! more than arithmetic on two numbers.
//!
//! Several of these run script (`valueOf`, `toString`, `@@toPrimitive`).
//! A fresh value produced by one conversion and held across another is
//! rooted for that time.

use super::{Cx, Intrinsic, JsResult, Thrown};
use crate::heap::{Kind, PropKey, WellKnown};
use crate::numconv;
use crate::value::{ObjRef, StrRef, Value, to_int32, to_uint32};
use std::cmp::Ordering;

/// The hint of ToPrimitive.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Hint {
    Default,
    Number,
    String,
}

impl Cx<'_> {
    // ----- to boolean, number, string -----

    /// 7.1.2 ToBoolean.
    #[inline]
    pub fn to_boolean(&self, value: Value) -> bool {
        if let Some(b) = value.as_boolean() {
            return b;
        }
        if let Some(i) = value.as_int() {
            return i != 0;
        }
        if value.is_double() {
            let n = value.double_unchecked();
            return n != 0.0 && !n.is_nan();
        }
        if value.is_nullish() {
            return false;
        }
        if let Some(s) = value.as_string() {
            return self.agent.heap.str_len(s) != 0;
        }
        true
    }

    /// 7.1.1 ToPrimitive.
    pub fn to_primitive(&mut self, value: Value, hint: Hint) -> JsResult<Value> {
        let Some(object) = value.as_object() else {
            return Ok(value);
        };
        let exotic = self.get_method(value, WellKnown::ToPrimitive.key())?;
        if !exotic.is_undefined() {
            let name = match hint {
                Hint::Default => self.agent.names.default,
                Hint::Number => self.agent.names.number,
                Hint::String => self.agent.names.string,
            };
            let hint_value = self.agent.heap.key_value(name);
            let result = self.call(exotic, value, &[hint_value])?;
            if result.is_object() {
                return Err(self.type_error("Cannot convert object to primitive value"));
            }
            return Ok(result);
        }
        let names = &self.agent.names;
        let order = if hint == Hint::String {
            [names.to_string, names.value_of]
        } else {
            [names.value_of, names.to_string]
        };
        for name in order {
            let method = self.get(object, PropKey::Key(name), value)?;
            if self.is_callable(method) {
                let result = self.call(method, value, &[])?;
                if !result.is_object() {
                    return Ok(result);
                }
            }
        }
        Err(self.type_error("Cannot convert object to primitive value"))
    }

    /// 7.1.4 ToNumber.
    pub fn to_number(&mut self, value: Value) -> JsResult<f64> {
        if let Some(n) = value.as_number() {
            return Ok(n);
        }
        self.to_number_slow(value)
    }

    fn to_number_slow(&mut self, value: Value) -> JsResult<f64> {
        if value.is_undefined() {
            return Ok(f64::NAN);
        }
        if value.is_null() {
            return Ok(0.0);
        }
        if let Some(b) = value.as_boolean() {
            return Ok(if b { 1.0 } else { 0.0 });
        }
        if let Some(s) = value.as_string() {
            return Ok(self.string_to_number(s));
        }
        if value.as_symbol().is_some() {
            return Err(self.type_error("Cannot convert a Symbol value to a number"));
        }
        if value.is_object() {
            let primitive = self.to_primitive(value, Hint::Number)?;
            return self.to_number(primitive);
        }
        Err(self.unsupported("BigInt"))
    }

    pub(crate) fn string_to_number(&mut self, s: StrRef) -> f64 {
        let heap = &mut self.agent.heap;
        let index = heap.str_ref_ok(s);
        // The common case: a short decimal integer.
        let view = heap.strings.flat(index);
        let len = view.len();
        if (1..=9).contains(&len) {
            let mut n: i32 = 0;
            let mut plain = true;
            for unit in view.iter() {
                if (48..58).contains(&unit) {
                    n = n * 10 + i32::from(unit - 48);
                } else {
                    plain = false;
                    break;
                }
            }
            if plain {
                return f64::from(n);
            }
        }
        let units = view.to_vec();
        numconv::string_to_number(&units)
    }

    /// 7.1.3 ToNumeric. (BigInt is not implemented, so this is ToNumber.)
    #[inline]
    pub fn to_numeric(&mut self, value: Value) -> JsResult<Value> {
        if value.is_number() {
            return Ok(value);
        }
        Ok(Value::number(self.to_number_slow(value)?))
    }

    /// 7.1.5 ToIntegerOrInfinity.
    pub fn to_integer_or_infinity(&mut self, value: Value) -> JsResult<f64> {
        if let Some(i) = value.as_int() {
            return Ok(f64::from(i));
        }
        let n = self.to_number(value)?;
        Ok(crate::value::to_integer_or_infinity(n))
    }

    /// 7.1.6 ToInt32.
    #[inline]
    pub fn to_int32(&mut self, value: Value) -> JsResult<i32> {
        if let Some(i) = value.as_int() {
            return Ok(i);
        }
        Ok(to_int32(self.to_number(value)?))
    }

    /// 7.1.7 ToUint32.
    #[inline]
    pub fn to_uint32(&mut self, value: Value) -> JsResult<u32> {
        if let Some(i) = value.as_int() {
            return Ok(i as u32);
        }
        Ok(to_uint32(self.to_number(value)?))
    }

    /// 7.1.20 ToLength.
    pub fn to_length(&mut self, value: Value) -> JsResult<u64> {
        if let Some(i) = value.as_int() {
            return Ok(i.max(0) as u64);
        }
        let n = self.to_integer_or_infinity(value)?;
        if n <= 0.0 {
            return Ok(0);
        }
        Ok(n.min(9_007_199_254_740_991.0) as u64)
    }

    /// A relative index argument clamped to `0..=len` (as `slice` does).
    pub fn to_relative_index(&mut self, value: Value, len: u64, default: u64) -> JsResult<u64> {
        if value.is_undefined() {
            return Ok(default);
        }
        let n = self.to_integer_or_infinity(value)?;
        Ok(if n < 0.0 {
            let from_end = len as f64 + n;
            if from_end < 0.0 { 0 } else { from_end as u64 }
        } else if n > len as f64 {
            len
        } else {
            n as u64
        })
    }

    /// The string form of a number.
    pub fn number_to_string(&mut self, n: f64) -> Value {
        let i = n as i32;
        if f64::from(i) == n && (i != 0 || n.is_sign_positive()) {
            return self.int_to_string(i);
        }
        let text = crate::number_to_string(n);
        self.string(&text)
    }

    fn int_to_string(&mut self, i: i32) -> Value {
        if (0..10).contains(&i) {
            let heap = &mut self.agent.heap;
            let single = heap.strings.single(b'0' + i as u8);
            return Value::string(heap.strings.atom_ref(single));
        }
        let mut buffer = [0u8; 12];
        let mut at = buffer.len();
        let negative = i < 0;
        let mut n = i64::from(i).unsigned_abs();
        loop {
            at -= 1;
            buffer[at] = b'0' + (n % 10) as u8;
            n /= 10;
            if n == 0 {
                break;
            }
        }
        if negative {
            at -= 1;
            buffer[at] = b'-';
        }
        Value::string(self.agent.heap.alloc_latin1(buffer[at..].to_vec()))
    }

    /// 7.1.17 ToString.
    pub fn to_string(&mut self, value: Value) -> JsResult<StrRef> {
        if let Some(s) = value.as_string() {
            return Ok(s);
        }
        let result = self.to_string_value(value)?;
        match result.as_string() {
            Some(s) => Ok(s),
            None => Err(self.type_error("Cannot convert value to a string")),
        }
    }

    fn to_string_value(&mut self, value: Value) -> JsResult<Value> {
        if value.is_string() {
            return Ok(value);
        }
        if let Some(n) = value.as_number() {
            return Ok(self.number_to_string(n));
        }
        let names = &self.agent.names;
        let name = if value.is_undefined() {
            names.undefined
        } else if value.is_null() {
            names.null
        } else if let Some(b) = value.as_boolean() {
            if b { names.true_ } else { names.false_ }
        } else if value.as_symbol().is_some() {
            return Err(self.type_error("Cannot convert a Symbol value to a string"));
        } else if value.is_object() {
            let primitive = self.to_primitive(value, Hint::String)?;
            return self.to_string_value(primitive);
        } else {
            return Err(self.unsupported("BigInt"));
        };
        Ok(self.agent.heap.key_value(name))
    }

    /// ToString, returning Rust text (lone surrogates replaced).
    pub fn to_rust_string(&mut self, value: Value) -> JsResult<String> {
        let s = self.to_string(value)?;
        Ok(self.agent.heap.str_lossy(s))
    }

    /// 7.1.18 ToObject.
    pub fn to_object(&mut self, value: Value) -> JsResult<ObjRef> {
        if let Some(o) = value.as_object() {
            return Ok(o);
        }
        let (kind, proto) = if value.is_string() {
            (Kind::StringObj, Intrinsic::StringPrototype)
        } else if value.is_number() {
            (Kind::NumberObj, Intrinsic::NumberPrototype)
        } else if value.is_boolean() {
            (Kind::BooleanObj, Intrinsic::BooleanPrototype)
        } else if value.as_symbol().is_some() {
            (Kind::SymbolObj, Intrinsic::SymbolPrototype)
        } else if value.is_nullish() {
            return Err(self.type_error("Cannot convert undefined or null to object"));
        } else {
            return Err(self.unsupported("BigInt"));
        };
        let proto = self.intrinsic(proto);
        Ok(self.new_wrapper(kind, Value::object(proto), value))
    }

    /// A wrapper object (Boolean, Number, String or Symbol object) around
    /// `primitive`.
    pub(crate) fn new_wrapper(&mut self, kind: Kind, proto: Value, primitive: Value) -> ObjRef {
        let wrapper = self.new_object_of(kind, proto, 1);
        self.agent.heap.set_slot(wrapper, 0, primitive);
        if let Some(s) = primitive.as_string() {
            let len = self.agent.heap.str_len(s);
            let key = PropKey::Key(self.agent.names.length);
            self.define_direct(wrapper, key, Value::from_u32(len), 0);
        }
        wrapper
    }

    /// 7.1.19 ToPropertyKey.
    pub fn to_property_key(&mut self, value: Value) -> JsResult<PropKey> {
        if let Some(i) = value.as_int()
            && i >= 0
        {
            return Ok(PropKey::Index(i as u32));
        }
        if let Some(s) = value.as_string() {
            return Ok(self.agent.heap.string_key(s));
        }
        if let Some(sym) = value.as_symbol() {
            return Ok(PropKey::Key(crate::heap::Key::symbol(sym.index())));
        }
        if value.is_double() {
            let n = value.double_unchecked();
            let i = n as u32;
            if f64::from(i) == n && i != u32::MAX && (i != 0 || n.is_sign_positive()) {
                return Ok(PropKey::Index(i));
            }
        }
        if value.is_object() {
            let primitive = self.to_primitive(value, Hint::String)?;
            return self.to_property_key(primitive);
        }
        let s = self.to_string(value)?;
        Ok(self.agent.heap.string_key(s))
    }

    /// ToPropertyKey as a value: a non-negative integer, a string or a
    /// symbol.
    pub(crate) fn to_property_key_value(&mut self, value: Value) -> JsResult<Value> {
        if value.is_string() || value.as_symbol().is_some() {
            return Ok(value);
        }
        if let Some(i) = value.as_int()
            && i >= 0
        {
            return Ok(value);
        }
        let primitive = self.to_primitive(value, Hint::String)?;
        if primitive.as_symbol().is_some() {
            return Ok(primitive);
        }
        Ok(Value::string(self.to_string(primitive)?))
    }

    // ----- equality -----

    fn strings_equal(&mut self, a: StrRef, b: StrRef) -> bool {
        if a == b {
            return true;
        }
        let heap = &mut self.agent.heap;
        let (ia, ib) = (heap.str_ref_ok(a), heap.str_ref_ok(b));
        heap.strings.equals(ia, ib)
    }

    /// 7.2.15 IsStrictlyEqual.
    #[inline]
    pub fn strict_equals(&mut self, a: Value, b: Value) -> bool {
        if a.is_number() || b.is_number() {
            return match (a.as_number(), b.as_number()) {
                (Some(x), Some(y)) => x == y,
                _ => false,
            };
        }
        if a.bits() == b.bits() {
            return true;
        }
        match (a.as_string(), b.as_string()) {
            (Some(x), Some(y)) => self.strings_equal(x, y),
            _ => false,
        }
    }

    /// 7.2.10 SameValue.
    pub fn same_value(&mut self, a: Value, b: Value) -> bool {
        match (a.as_number(), b.as_number()) {
            (Some(x), Some(y)) => {
                if x.is_nan() && y.is_nan() {
                    return true;
                }
                x == y && x.is_sign_positive() == y.is_sign_positive()
            }
            (None, None) => self.strict_equals(a, b),
            _ => false,
        }
    }

    /// 7.2.11 SameValueZero.
    pub fn same_value_zero(&mut self, a: Value, b: Value) -> bool {
        match (a.as_number(), b.as_number()) {
            (Some(x), Some(y)) => (x.is_nan() && y.is_nan()) || x == y,
            (None, None) => self.strict_equals(a, b),
            _ => false,
        }
    }

    /// 7.2.14 IsLooselyEqual.
    pub fn loose_equals(&mut self, a: Value, b: Value) -> JsResult<bool> {
        let (mut a, mut b) = (a, b);
        loop {
            if a.is_number() && b.is_number() {
                return Ok(a.as_number() == b.as_number());
            }
            if a.is_nullish() || b.is_nullish() {
                return Ok(a.is_nullish() && b.is_nullish());
            }
            let same_type = (a.is_string() && b.is_string())
                || (a.is_boolean() && b.is_boolean())
                || (a.is_object() && b.is_object())
                || (a.as_symbol().is_some() && b.as_symbol().is_some());
            if same_type {
                return Ok(self.strict_equals(a, b));
            }
            if a.is_number() && b.is_string() {
                let n = self.to_number(b)?;
                return Ok(a.as_number() == Some(n));
            }
            if a.is_string() && b.is_number() {
                let n = self.to_number(a)?;
                return Ok(b.as_number() == Some(n));
            }
            if let Some(x) = a.as_boolean() {
                a = Value::int(i32::from(x));
                continue;
            }
            if let Some(y) = b.as_boolean() {
                b = Value::int(i32::from(y));
                continue;
            }
            if a.is_object() && !b.is_object() {
                a = self.to_primitive(a, Hint::Default)?;
                continue;
            }
            if b.is_object() && !a.is_object() {
                b = self.to_primitive(b, Hint::Default)?;
                continue;
            }
            return Ok(false);
        }
    }

    // ----- comparison and arithmetic -----

    /// 7.2.13 IsLessThan, for operands given in source order: how `left`
    /// compares to `right`, or `None` if either is NaN.
    pub fn compare(&mut self, left: Value, right: Value) -> JsResult<Option<Ordering>> {
        if let (Some(x), Some(y)) = (left.as_number(), right.as_number()) {
            return Ok(x.partial_cmp(&y));
        }
        let mark = self.roots_mark();
        let result = self.compare_slow(left, right);
        self.reset_roots(mark);
        result
    }

    fn compare_slow(&mut self, left: Value, right: Value) -> JsResult<Option<Ordering>> {
        let px = self.to_primitive(left, Hint::Number)?;
        self.root(px);
        let py = self.to_primitive(right, Hint::Number)?;
        if let (Some(x), Some(y)) = (px.as_string(), py.as_string()) {
            let heap = &mut self.agent.heap;
            let (ix, iy) = (heap.str_ref_ok(x), heap.str_ref_ok(y));
            return Ok(Some(heap.strings.compare(ix, iy)));
        }
        let x = self.to_number(px)?;
        let y = self.to_number(py)?;
        Ok(x.partial_cmp(&y))
    }

    /// The length a concatenation would have, or a RangeError.
    fn check_string_length(&mut self, a: StrRef, b: StrRef) -> JsResult<()> {
        let heap = &self.agent.heap;
        let total = u64::from(heap.str_len(a)) + u64::from(heap.str_len(b));
        if total > u64::from(self.agent.limits.max_string_length) {
            return Err(self.range_error("Invalid string length"));
        }
        Ok(())
    }

    /// Concatenates two strings.
    pub fn concat(&mut self, a: StrRef, b: StrRef) -> JsResult<Value> {
        self.check_string_length(a, b)?;
        Ok(Value::string(self.agent.heap.concat(a, b)))
    }

    /// 13.15.3 ApplyStringOrNumericBinaryOperator for `+`, beyond two
    /// numbers.
    pub fn add(&mut self, left: Value, right: Value) -> JsResult<Value> {
        if let (Some(x), Some(y)) = (left.as_string(), right.as_string()) {
            return self.concat(x, y);
        }
        let mark = self.roots_mark();
        let result = self.add_slow(left, right);
        self.reset_roots(mark);
        result
    }

    fn add_slow(&mut self, left: Value, right: Value) -> JsResult<Value> {
        let px = self.to_primitive(left, Hint::Default)?;
        self.root(px);
        let py = self.to_primitive(right, Hint::Default)?;
        self.root(py);
        if px.is_string() || py.is_string() {
            let x = self.to_string(px)?;
            self.root(Value::string(x));
            let y = self.to_string(py)?;
            return self.concat(x, y);
        }
        let x = self.to_number(px)?;
        let y = self.to_number(py)?;
        Ok(Value::number(x + y))
    }

    /// Both operands of an arithmetic operator as numbers, converted in
    /// order.
    pub(crate) fn to_numbers(&mut self, left: Value, right: Value) -> JsResult<(f64, f64)> {
        let x = self.to_number(left)?;
        let y = self.to_number(right)?;
        Ok((x, y))
    }

    /// `typeof value`.
    pub fn type_of(&self, value: Value) -> Value {
        let names = &self.agent.names;
        let name = if value.is_number() {
            names.number
        } else if value.is_undefined() {
            names.undefined
        } else if value.is_null() {
            names.object
        } else if value.is_boolean() {
            names.boolean
        } else if value.is_string() {
            names.string
        } else if value.as_symbol().is_some() {
            names.symbol
        } else if let Some(o) = value.as_object() {
            if self.agent.heap.kind(o).is_function() {
                names.function
            } else {
                names.object
            }
        } else {
            names.bigint
        };
        self.agent.heap.key_value(name)
    }

    /// 7.3.22 OrdinaryHasInstance.
    pub fn ordinary_has_instance(&mut self, constructor: Value, value: Value) -> JsResult<bool> {
        let Some(c) = constructor.as_object() else {
            return Ok(false);
        };
        if !self.agent.heap.kind(c).is_function() {
            return Ok(false);
        }
        if self.agent.heap.kind(c) == Kind::Bound {
            let target = self.agent.heap.slot(c, 0);
            self.check_stack()?;
            return self.instance_of(value, target);
        }
        let Some(object) = value.as_object() else {
            return Ok(false);
        };
        let key = PropKey::Key(self.agent.names.prototype);
        let proto = self.get(c, key, constructor)?;
        let Some(proto) = proto.as_object() else {
            return Err(self.type_error("Function has non-object prototype in instanceof check"));
        };
        let heap = &self.agent.heap;
        let mut current = heap.prototype(heap.idx(object));
        while let Some(p) = current.as_object() {
            if p == proto {
                return Ok(true);
            }
            current = heap.prototype(heap.idx(p));
        }
        Ok(false)
    }

    /// 13.10.2 InstanceofOperator.
    pub fn instance_of(&mut self, value: Value, target: Value) -> JsResult<bool> {
        if !target.is_object() {
            return Err(self.type_error("Right-hand side of 'instanceof' is not an object"));
        }
        let method = self.get_method(target, WellKnown::HasInstance.key())?;
        if !method.is_undefined() {
            let result = self.call(method, target, &[value])?;
            return Ok(self.to_boolean(result));
        }
        if !self.is_callable(target) {
            return Err(self.type_error("Right-hand side of 'instanceof' is not callable"));
        }
        self.ordinary_has_instance(target, value)
    }

    // ----- properties of any value -----

    #[cold]
    fn nullish_base(&mut self, base: Value, key: PropKey, write: bool) -> Thrown {
        let name = self.key_display(key);
        let what = if base.is_null() { "null" } else { "undefined" };
        let verb = if write { "set" } else { "read" };
        self.type_error(&format!(
            "Cannot {verb} properties of {what} ({verb}ing '{name}')"
        ))
    }

    /// The prototype a primitive's properties are looked up on.
    fn primitive_proto(&mut self, base: Value, key: PropKey, write: bool) -> JsResult<ObjRef> {
        let id = if base.is_string() {
            Intrinsic::StringPrototype
        } else if base.is_number() {
            Intrinsic::NumberPrototype
        } else if base.is_boolean() {
            Intrinsic::BooleanPrototype
        } else if base.as_symbol().is_some() {
            Intrinsic::SymbolPrototype
        } else if base.is_nullish() {
            return Err(self.nullish_base(base, key, write));
        } else {
            return Err(self.unsupported("BigInt"));
        };
        Ok(self.intrinsic(id))
    }

    /// 7.3.3 GetV: the property `key` of any value.
    pub fn get_v(&mut self, base: Value, key: PropKey) -> JsResult<Value> {
        if let Some(o) = base.as_object() {
            return self.get(o, key, base);
        }
        if let Some(s) = base.as_string() {
            match key {
                PropKey::Index(index) if index < self.agent.heap.str_len(s) => {
                    return Ok(self.string_char(s, index));
                }
                PropKey::Key(k) if k == self.agent.names.length => {
                    return Ok(Value::from_u32(self.agent.heap.str_len(s)));
                }
                _ => {}
            }
        }
        let proto = self.primitive_proto(base, key, false)?;
        self.get(proto, key, base)
    }

    /// PutValue on a property reference (6.2.5.6): assigns to the property
    /// `key` of any value.
    pub fn put_v(&mut self, base: Value, key: PropKey, value: Value, strict: bool) -> JsResult<()> {
        let ok = if let Some(o) = base.as_object() {
            self.set(o, key, value, base)?
        } else {
            // A string's own properties are read-only.
            let own = match (base.as_string(), key) {
                (Some(s), PropKey::Index(index)) => index < self.agent.heap.str_len(s),
                (Some(_), PropKey::Key(k)) => k == self.agent.names.length,
                _ => false,
            };
            if own {
                false
            } else {
                let proto = self.primitive_proto(base, key, true)?;
                self.set(proto, key, value, base)?
            }
        };
        if !ok && strict {
            return Err(self.cannot_assign(key));
        }
        Ok(())
    }

    /// 7.3.11 GetMethod: undefined, or a callable.
    pub fn get_method(&mut self, base: Value, key: PropKey) -> JsResult<Value> {
        let method = self.get_v(base, key)?;
        if method.is_nullish() {
            return Ok(Value::UNDEFINED);
        }
        if !self.is_callable(method) {
            let name = self.key_display(key);
            return Err(self.type_error(&format!("'{name}' is not a function")));
        }
        Ok(method)
    }

    /// 7.3.14 Invoke: calls the method `name` of `base`.
    pub fn invoke(&mut self, base: Value, key: PropKey, args: &[Value]) -> JsResult<Value> {
        let method = self.get_v(base, key)?;
        self.call(method, base, args)
    }

    /// A value as text for an error message, without running script.
    pub(crate) fn display(&mut self, value: Value) -> String {
        if let Some(s) = value.as_string() {
            let mut text = self.agent.heap.str_lossy(s);
            if text.len() > 40 {
                let mut cut = 40;
                while !text.is_char_boundary(cut) {
                    cut -= 1;
                }
                text.truncate(cut);
                text.push_str("...");
            }
            return format!("\"{text}\"");
        }
        if let Some(n) = value.as_number() {
            return crate::number_to_string(n);
        }
        if value.is_undefined() {
            return "undefined".to_string();
        }
        if value.is_null() {
            return "null".to_string();
        }
        if let Some(b) = value.as_boolean() {
            return b.to_string();
        }
        if value.as_symbol().is_some() {
            return "Symbol()".to_string();
        }
        match value.as_object() {
            Some(o) if self.agent.heap.kind(o).is_function() => "function".to_string(),
            Some(o) if self.agent.heap.kind(o) == Kind::Array => "array".to_string(),
            _ => "object".to_string(),
        }
    }
}
