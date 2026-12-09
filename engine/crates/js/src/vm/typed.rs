//! Typed arrays and data views over array buffers (ECMA-262 10.4.5, 23.2,
//! 25.1–25.3): element types, the conversions between values and bytes,
//! and the integer-indexed exotic object's internal methods.
//!
//! A view is a record of four internal slots (`Kind::TypedArray`,
//! `Kind::DataView`): the buffer object, the element type with flags
//! (`Value::raw`), the byte offset and the length (elements for a typed
//! array, bytes for a data view). With `TRACKING` the length follows the
//! buffer (a length-tracking view of a resizable buffer) and the slot is
//! unused. The bytes are the buffer's (`heap::buffer`); nothing is boxed
//! per element.

use super::object::{Descriptor, Prop};
use super::{Cx, Intrinsic, JsResult};
use crate::heap::shape::{ATTR_CONFIGURABLE, ATTR_ENUMERABLE, ATTR_WRITABLE};
use crate::heap::{Kind, PropKey};
use crate::value::{ObjRef, Value};
use feather_bigint::BigInt;

/// The element types, in the order of the `Value::raw` encoding.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub(crate) enum ElemType {
    Int8 = 0,
    Uint8,
    Uint8C,
    Int16,
    Uint16,
    Int32,
    Uint32,
    BigInt64,
    BigUint64,
    Float16,
    Float32,
    Float64,
}

pub(crate) const ALL_TYPES: [ElemType; 12] = [
    ElemType::Int8,
    ElemType::Uint8,
    ElemType::Uint8C,
    ElemType::Int16,
    ElemType::Uint16,
    ElemType::Int32,
    ElemType::Uint32,
    ElemType::BigInt64,
    ElemType::BigUint64,
    ElemType::Float16,
    ElemType::Float32,
    ElemType::Float64,
];

/// The view's length follows its buffer.
pub(crate) const TRACKING: u32 = 1 << 8;

impl ElemType {
    #[inline]
    pub(crate) fn from_bits(bits: u32) -> ElemType {
        ALL_TYPES
            .get((bits & 0xFF) as usize)
            .copied()
            .unwrap_or(ElemType::Uint8)
    }

    #[inline]
    pub(crate) fn size(self) -> usize {
        match self {
            ElemType::Int8 | ElemType::Uint8 | ElemType::Uint8C => 1,
            ElemType::Int16 | ElemType::Uint16 | ElemType::Float16 => 2,
            ElemType::Int32 | ElemType::Uint32 | ElemType::Float32 => 4,
            ElemType::BigInt64 | ElemType::BigUint64 | ElemType::Float64 => 8,
        }
    }

    #[inline]
    pub(crate) fn is_bigint(self) -> bool {
        matches!(self, ElemType::BigInt64 | ElemType::BigUint64)
    }

    pub(crate) fn name(self) -> &'static str {
        match self {
            ElemType::Int8 => "Int8Array",
            ElemType::Uint8 => "Uint8Array",
            ElemType::Uint8C => "Uint8ClampedArray",
            ElemType::Int16 => "Int16Array",
            ElemType::Uint16 => "Uint16Array",
            ElemType::Int32 => "Int32Array",
            ElemType::Uint32 => "Uint32Array",
            ElemType::BigInt64 => "BigInt64Array",
            ElemType::BigUint64 => "BigUint64Array",
            ElemType::Float16 => "Float16Array",
            ElemType::Float32 => "Float32Array",
            ElemType::Float64 => "Float64Array",
        }
    }

    pub(crate) fn constructor(self) -> Intrinsic {
        match self {
            ElemType::Int8 => Intrinsic::Int8Array,
            ElemType::Uint8 => Intrinsic::Uint8Array,
            ElemType::Uint8C => Intrinsic::Uint8ClampedArray,
            ElemType::Int16 => Intrinsic::Int16Array,
            ElemType::Uint16 => Intrinsic::Uint16Array,
            ElemType::Int32 => Intrinsic::Int32Array,
            ElemType::Uint32 => Intrinsic::Uint32Array,
            ElemType::BigInt64 => Intrinsic::BigInt64Array,
            ElemType::BigUint64 => Intrinsic::BigUint64Array,
            ElemType::Float16 => Intrinsic::Float16Array,
            ElemType::Float32 => Intrinsic::Float32Array,
            ElemType::Float64 => Intrinsic::Float64Array,
        }
    }

    pub(crate) fn prototype(self) -> Intrinsic {
        match self {
            ElemType::Int8 => Intrinsic::Int8ArrayPrototype,
            ElemType::Uint8 => Intrinsic::Uint8ArrayPrototype,
            ElemType::Uint8C => Intrinsic::Uint8ClampedArrayPrototype,
            ElemType::Int16 => Intrinsic::Int16ArrayPrototype,
            ElemType::Uint16 => Intrinsic::Uint16ArrayPrototype,
            ElemType::Int32 => Intrinsic::Int32ArrayPrototype,
            ElemType::Uint32 => Intrinsic::Uint32ArrayPrototype,
            ElemType::BigInt64 => Intrinsic::BigInt64ArrayPrototype,
            ElemType::BigUint64 => Intrinsic::BigUint64ArrayPrototype,
            ElemType::Float16 => Intrinsic::Float16ArrayPrototype,
            ElemType::Float32 => Intrinsic::Float32ArrayPrototype,
            ElemType::Float64 => Intrinsic::Float64ArrayPrototype,
        }
    }
}

/// A value converted for storing in an element: a Number, or a BigInt
/// reduced modulo 2^64.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Numeric {
    Num(f64),
    Big(u64),
}

/// 7.1.12 ToUint8Clamp of a Number.
pub(crate) fn to_uint8_clamp(n: f64) -> u8 {
    if n.is_nan() || n <= 0.0 {
        return 0;
    }
    if n >= 255.0 {
        return 255;
    }
    let f = n.floor();
    if f + 0.5 < n {
        return (f + 1.0) as u8;
    }
    if n < f + 0.5 {
        return f as u8;
    }
    let f = f as u8;
    if f % 2 == 1 { f + 1 } else { f }
}

/// Rounds `sig >> shift` to the nearest integer, ties to even.
fn round_shift(sig: u64, shift: u32) -> u64 {
    if shift == 0 {
        return sig;
    }
    if shift >= 64 {
        return 0;
    }
    let q = sig >> shift;
    let r = sig & ((1u64 << shift) - 1);
    let half = 1u64 << (shift - 1);
    if r > half || (r == half && q & 1 == 1) {
        q + 1
    } else {
        q
    }
}

/// The IEEE 754 binary16 bits nearest to `x` (roundTiesToEven), rounded
/// once from the double.
pub(crate) fn f64_to_f16(x: f64) -> u16 {
    let bits = x.to_bits();
    let sign = ((bits >> 48) & 0x8000) as u16;
    let exp = ((bits >> 52) & 0x7FF) as i32;
    let man = bits & 0x000F_FFFF_FFFF_FFFF;
    if exp == 0x7FF {
        return sign | if man != 0 { 0x7E00 } else { 0x7C00 };
    }
    if exp == 0 {
        // Zero, or a double far below the smallest half.
        return sign;
    }
    let e = exp - 1023;
    if e > 15 {
        return sign | 0x7C00;
    }
    let sig = (1u64 << 52) | man;
    if e >= -14 {
        let mut m = round_shift(sig, 42);
        let mut biased = (e + 15) as u16;
        if m >= 1 << 11 {
            m >>= 1;
            biased += 1;
        }
        if biased >= 31 {
            return sign | 0x7C00;
        }
        sign | (biased << 10) | (m as u16 & 0x3FF)
    } else {
        // A subnormal half: units of 2^-24.
        let shift = (28 - e) as u32;
        let m = round_shift(sig, shift);
        sign | m as u16
    }
}

pub(crate) fn f16_to_f64(h: u16) -> f64 {
    let sign = if h & 0x8000 != 0 { -1.0 } else { 1.0 };
    let exp = (h >> 10) & 0x1F;
    let man = f64::from(h & 0x3FF);
    if exp == 0 {
        sign * man * (2.0f64).powi(-24)
    } else if exp == 31 {
        if man == 0.0 {
            sign * f64::INFINITY
        } else {
            f64::NAN
        }
    } else {
        sign * (1.0 + man / 1024.0) * (2.0f64).powi(i32::from(exp) - 15)
    }
}

/// NumericToRawBytes as a little-endian word (the low `size` bytes).
pub(crate) fn encode(ty: ElemType, v: Numeric) -> u64 {
    match (ty, v) {
        (ElemType::BigInt64 | ElemType::BigUint64, Numeric::Big(b)) => b,
        (ElemType::BigInt64 | ElemType::BigUint64, Numeric::Num(_)) => 0,
        (_, Numeric::Big(_)) => 0,
        (ElemType::Float64, Numeric::Num(n)) => n.to_bits(),
        (ElemType::Float32, Numeric::Num(n)) => u64::from((n as f32).to_bits()),
        (ElemType::Float16, Numeric::Num(n)) => u64::from(f64_to_f16(n)),
        (ElemType::Uint8C, Numeric::Num(n)) => u64::from(to_uint8_clamp(n)),
        (_, Numeric::Num(n)) => u64::from(crate::value::to_uint32(n)),
    }
}

/// An element read from bytes: a Number, or the 64 bits of a BigInt
/// element (signed or not by type).
#[derive(Clone, Copy, Debug)]
pub(crate) enum Elem {
    Num(f64),
    I64(i64),
    U64(u64),
}

/// RawBytesToNumeric of a little-endian word.
pub(crate) fn decode(ty: ElemType, w: u64) -> Elem {
    match ty {
        ElemType::Int8 => Elem::Num(f64::from(w as u8 as i8)),
        ElemType::Uint8 | ElemType::Uint8C => Elem::Num(f64::from(w as u8)),
        ElemType::Int16 => Elem::Num(f64::from(w as u16 as i16)),
        ElemType::Uint16 => Elem::Num(f64::from(w as u16)),
        ElemType::Int32 => Elem::Num(f64::from(w as u32 as i32)),
        ElemType::Uint32 => Elem::Num(f64::from(w as u32)),
        ElemType::BigInt64 => Elem::I64(w as i64),
        ElemType::BigUint64 => Elem::U64(w),
        ElemType::Float16 => Elem::Num(f16_to_f64(w as u16)),
        ElemType::Float32 => Elem::Num(f64::from(f32::from_bits(w as u32))),
        ElemType::Float64 => Elem::Num(f64::from_bits(w)),
    }
}

/// Reads `size` bytes at `at` as a little-endian word (`None`: out of
/// range).
#[inline]
pub(crate) fn read_word(bytes: &[u8], at: usize, size: usize, little: bool) -> Option<u64> {
    let src = bytes.get(at..at.checked_add(size)?)?;
    let mut w = 0u64;
    if little {
        for (i, &b) in src.iter().enumerate() {
            w |= u64::from(b) << (8 * i);
        }
    } else {
        for (i, &b) in src.iter().rev().enumerate() {
            w |= u64::from(b) << (8 * i);
        }
    }
    Some(w)
}

/// Writes the low `size` bytes of `w` at `at`.
#[inline]
pub(crate) fn write_word(bytes: &mut [u8], at: usize, size: usize, w: u64, little: bool) {
    let Some(end) = at.checked_add(size) else {
        return;
    };
    let Some(dst) = bytes.get_mut(at..end) else {
        return;
    };
    if little {
        for (i, b) in dst.iter_mut().enumerate() {
            *b = (w >> (8 * i)) as u8;
        }
    } else {
        for (i, b) in dst.iter_mut().rev().enumerate() {
            *b = (w >> (8 * i)) as u8;
        }
    }
}

/// The parts of a typed array or data view, read from its record.
#[derive(Clone, Copy, Debug)]
pub(crate) struct View {
    pub buffer: ObjRef,
    pub ty: ElemType,
    pub offset: usize,
    /// Elements (typed array) or bytes (data view); unused when tracking.
    pub length: usize,
    pub tracking: bool,
}

impl Cx<'_> {
    /// The parts of a typed array (`Kind::TypedArray`) or data view.
    #[inline]
    pub(crate) fn view_parts(&self, o: ObjRef) -> Option<View> {
        let heap = &self.agent.heap;
        let i = heap.idx(o);
        let rec = &heap.objects[i];
        if !matches!(rec.kind(), Kind::TypedArray | Kind::DataView) {
            return None;
        }
        let buffer = heap.slots.get(rec.slots, 0).as_object()?;
        let meta = heap.slots.get(rec.slots, 1).as_raw()?;
        let offset = heap.slots.get(rec.slots, 2).as_number().unwrap_or(0.0) as usize;
        let length = heap.slots.get(rec.slots, 3).as_number().unwrap_or(0.0) as usize;
        Some(View {
            buffer,
            ty: ElemType::from_bits(meta),
            offset,
            length,
            tracking: meta & TRACKING != 0,
        })
    }

    /// The parts of a typed array.
    #[inline]
    pub(crate) fn ta_parts(&self, o: ObjRef) -> Option<View> {
        if self.agent.heap.kind(o) != Kind::TypedArray {
            return None;
        }
        self.view_parts(o)
    }

    /// The byte length of the buffer, `None` if it is detached.
    #[inline]
    pub(crate) fn buffer_len(&self, buffer: ObjRef) -> Option<usize> {
        let data = self.agent.heap.buffer_of(buffer)?;
        if data.detached {
            None
        } else {
            Some(data.bytes.len())
        }
    }

    /// IsTypedArrayOutOfBounds negated, with TypedArrayLength: the length
    /// of the typed array, `None` when it is out of bounds or its buffer
    /// detached.
    #[inline]
    pub(crate) fn view_elements(&self, v: &View) -> Option<usize> {
        let buffer_len = self.buffer_len(v.buffer)?;
        let size = v.ty.size();
        if v.offset > buffer_len {
            return None;
        }
        if v.tracking {
            return Some((buffer_len - v.offset) / size);
        }
        let end = v.length.checked_mul(size)?.checked_add(v.offset)?;
        if end > buffer_len {
            return None;
        }
        Some(v.length)
    }

    /// IsViewOutOfBounds negated, with GetViewByteLength (data views).
    pub(crate) fn view_byte_length(&self, v: &View) -> Option<usize> {
        let buffer_len = self.buffer_len(v.buffer)?;
        if v.offset > buffer_len {
            return None;
        }
        if v.tracking {
            return Some(buffer_len - v.offset);
        }
        let end = v.offset.checked_add(v.length)?;
        if end > buffer_len {
            return None;
        }
        Some(v.length)
    }

    /// The length of a typed array, `None` if `o` is not one or it is out
    /// of bounds.
    #[inline]
    pub(crate) fn ta_length(&self, o: ObjRef) -> Option<usize> {
        let v = self.ta_parts(o)?;
        self.view_elements(&v)
    }

    /// 10.4.5.14 IsValidIntegerIndex.
    pub(crate) fn ta_valid_index(&self, o: ObjRef, index: f64) -> bool {
        if index.fract() != 0.0 || (index == 0.0 && index.is_sign_negative()) || index < 0.0 {
            return false;
        }
        match self.ta_length(o) {
            Some(len) => index < len as f64,
            None => false,
        }
    }

    /// A value read from `bytes` of a buffer as an element of `ty`.
    pub(crate) fn elem_value(&mut self, e: Elem) -> Value {
        match e {
            Elem::Num(n) => Value::number(n),
            Elem::I64(i) => self.alloc_bigint(BigInt::from_i64(i)),
            Elem::U64(u) => self.alloc_bigint(BigInt::from_u64(u)),
        }
    }

    /// GetValueFromBuffer: the element at `byte_index` of the buffer
    /// (undefined if the bytes are not there).
    pub(crate) fn read_buffer(
        &mut self,
        buffer: ObjRef,
        byte_index: usize,
        ty: ElemType,
        little: bool,
    ) -> Value {
        let word = self
            .agent
            .heap
            .buffer_of(buffer)
            .and_then(|b| read_word(&b.bytes, byte_index, ty.size(), little));
        match word {
            Some(w) => self.elem_value(decode(ty, w)),
            None => Value::UNDEFINED,
        }
    }

    /// SetValueInBuffer (nothing happens if the bytes are not there).
    pub(crate) fn write_buffer(
        &mut self,
        buffer: ObjRef,
        byte_index: usize,
        ty: ElemType,
        v: Numeric,
        little: bool,
    ) {
        let heap = &mut self.agent.heap;
        if let Some(id) = heap.buffer_id(buffer)
            && let Some(b) = heap.buffer_mut(id)
        {
            write_word(&mut b.bytes, byte_index, ty.size(), encode(ty, v), little);
        }
    }

    /// The raw word of element `index` of a typed array, if it is a valid
    /// index.
    #[inline]
    pub(crate) fn ta_word(&self, o: ObjRef, index: usize) -> Option<(ElemType, u64)> {
        let v = self.ta_parts(o)?;
        let len = self.view_elements(&v)?;
        if index >= len {
            return None;
        }
        let at = index * v.ty.size() + v.offset;
        let data = self.agent.heap.buffer_of(v.buffer)?;
        Some((v.ty, read_word(&data.bytes, at, v.ty.size(), true)?))
    }

    /// TypedArrayGetElement for an index that is an integer: undefined
    /// when it is not valid.
    #[inline]
    pub(crate) fn ta_get_index(&mut self, o: ObjRef, index: usize) -> Value {
        match self.ta_word(o, index) {
            Some((ty, w)) => self.elem_value(decode(ty, w)),
            None => Value::UNDEFINED,
        }
    }

    /// 10.4.5.15 TypedArrayGetElement.
    pub(crate) fn ta_get_numeric(&mut self, o: ObjRef, index: f64) -> Value {
        if !self.ta_valid_index(o, index) {
            return Value::UNDEFINED;
        }
        self.ta_get_index(o, index as usize)
    }

    /// Stores an already converted value at a valid index (nothing
    /// happens otherwise).
    #[inline]
    pub(crate) fn ta_store(&mut self, o: ObjRef, index: usize, v: Numeric) {
        let Some(view) = self.ta_parts(o) else {
            return;
        };
        let Some(len) = self.view_elements(&view) else {
            return;
        };
        if index >= len {
            return;
        }
        let at = index * view.ty.size() + view.offset;
        self.write_buffer(view.buffer, at, view.ty, v, true);
    }

    /// The conversion of a value for an element type: ToBigInt or
    /// ToNumber.
    pub(crate) fn numeric_for(&mut self, ty: ElemType, value: Value) -> JsResult<Numeric> {
        if ty.is_bigint() {
            let b = self.to_bigint(value)?;
            Ok(Numeric::Big(self.agent.heap.bigint(b).to_u64()))
        } else {
            Ok(Numeric::Num(self.to_number(value)?))
        }
    }

    /// 10.4.5.16 TypedArraySetElement.
    pub(crate) fn ta_set_numeric(&mut self, o: ObjRef, index: f64, value: Value) -> JsResult<()> {
        let Some(v) = self.ta_parts(o) else {
            return Ok(());
        };
        let n = self.numeric_for(v.ty, value)?;
        if self.ta_valid_index(o, index) {
            self.ta_store(o, index as usize, n);
        }
        Ok(())
    }

    /// 7.1.21 CanonicalNumericIndexString for a property key: the number
    /// a key of a typed array stands for, if it stands for one.
    pub(crate) fn numeric_key(&mut self, key: PropKey) -> Option<f64> {
        let k = match key {
            PropKey::Index(i) => return Some(f64::from(i)),
            PropKey::Key(k) if k.is_symbol() => return None,
            PropKey::Key(k) => k,
        };
        let heap = &mut self.agent.heap;
        let s = heap.strings.atom_ref(k.index());
        let si = heap.str_ref_ok(s);
        let first = heap.strings.flat(si).at(0)?;
        if !(first == u16::from(b'-')
            || first == u16::from(b'I')
            || first == u16::from(b'N')
            || (u16::from(b'0')..=u16::from(b'9')).contains(&first))
        {
            return None;
        }
        let units = heap.str_units(s);
        if units.len() == 2 && units[0] == u16::from(b'-') && units[1] == u16::from(b'0') {
            return Some(-0.0);
        }
        let n = self.string_to_number(s);
        let text = crate::number_to_string(n);
        if text.len() == units.len() && text.bytes().zip(&units).all(|(a, &b)| u16::from(a) == b) {
            Some(n)
        } else {
            None
        }
    }

    /// 10.4.5.1 [[GetOwnProperty]] for a numeric key.
    pub(crate) fn ta_get_own(&mut self, o: ObjRef, index: f64) -> Option<Prop> {
        let value = self.ta_get_numeric(o, index);
        if value.is_undefined() {
            return None;
        }
        Some(Prop::Data {
            value,
            attrs: ATTR_WRITABLE | ATTR_ENUMERABLE | ATTR_CONFIGURABLE,
        })
    }

    /// 10.4.5.3 [[DefineOwnProperty]] for a numeric key.
    pub(crate) fn ta_define(&mut self, o: ObjRef, index: f64, desc: &Descriptor) -> JsResult<bool> {
        if !self.ta_valid_index(o, index) {
            return Ok(false);
        }
        if desc.configurable == Some(false)
            || desc.enumerable == Some(false)
            || desc.is_accessor()
            || desc.writable == Some(false)
        {
            return Ok(false);
        }
        if let Some(value) = desc.value {
            self.ta_set_numeric(o, index, value)?;
        }
        Ok(true)
    }

    /// The integer indices of a typed array that is not out of bounds
    /// (10.4.5.7 [[OwnPropertyKeys]], first part).
    pub(crate) fn ta_index_keys(&mut self, o: ObjRef, keys: &mut Vec<PropKey>) -> JsResult<()> {
        let len = self.ta_length(o).unwrap_or(0);
        if keys.try_reserve(len).is_err() {
            return Err(self.terminate(super::Termination::OutOfMemory));
        }
        for index in 0..len {
            keys.push(self.index_key(index as u64));
        }
        Ok(())
    }

    /// 10.4.5 [[PreventExtensions]]: refused while the typed array's
    /// length can still change (IsTypedArrayFixedLength is false).
    pub(crate) fn ta_fixed_length(&self, o: ObjRef) -> bool {
        let Some(v) = self.ta_parts(o) else {
            return true;
        };
        if v.tracking {
            return false;
        }
        let heap = &self.agent.heap;
        let resizable = heap.buffer_of(v.buffer).is_some_and(|b| b.max.is_some());
        !resizable || heap.is_shared_buffer(v.buffer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn half_precision() {
        assert_eq!(f64_to_f16(1.0), 0x3C00);
        assert_eq!(f64_to_f16(65504.0), 0x7BFF);
        assert_eq!(f64_to_f16(65520.0), 0x7C00);
        assert_eq!(f64_to_f16(65519.99), 0x7BFF);
        assert_eq!(f64_to_f16(2f64.powi(-24)), 1);
        assert_eq!(f64_to_f16(2f64.powi(-25)), 0);
        assert_eq!(f64_to_f16(2f64.powi(-25) * 1.0000001), 1);
        assert_eq!(f64_to_f16(-0.0), 0x8000);
        assert_eq!(f64_to_f16(f64::NAN) & 0x7C00, 0x7C00);
        assert_eq!(f16_to_f64(0x3C00), 1.0);
        assert_eq!(f16_to_f64(1), 2f64.powi(-24));
        for h in 0..0x7C00u16 {
            assert_eq!(f64_to_f16(f16_to_f64(h)), h);
        }
        assert_eq!(to_uint8_clamp(2.5), 2);
        assert_eq!(to_uint8_clamp(3.5), 4);
        assert_eq!(to_uint8_clamp(254.5), 254);
    }
}
