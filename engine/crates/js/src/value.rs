//! JavaScript values: eight bytes, NaN-boxed, built without `unsafe`.
//!
//! A bit pattern below `0xFFF8_0000_0000_0000` is a double, stored as
//! itself; every NaN is stored as the canonical quiet NaN, so no arithmetic
//! result collides with the patterns above it. From `0xFFF8` up the top 16
//! bits are a tag and the low 48 bits a payload:
//!
//! | tag    | type                                   | payload                         |
//! | ------ | -------------------------------------- | ------------------------------- |
//! | `FFF8` | 32-bit integer (a Number)              | the integer                     |
//! | `FFF9` | undefined, null, booleans, two markers | a small code                    |
//! | `FFFA` | object                                 | index (32 bits), generation (16) |
//! | `FFFB` | string                                 | index, generation               |
//! | `FFFC` | symbol                                 | index, generation               |
//! | `FFFD` | BigInt (a later stage)                 | index, generation               |
//! | `FFFE` | internal, never seen by a script       | a code and 44 bits              |

use std::fmt;

/// A JavaScript value, or one of a few internal markers that never reach a
/// script (the array hole, the uninitialised binding).
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Value(u64);

const _: () = assert!(std::mem::size_of::<Value>() == 8);

const TAG_SHIFT: u32 = 48;
const PAYLOAD_MASK: u64 = (1 << TAG_SHIFT) - 1;
const FIRST_TAG: u64 = 0xFFF8 << TAG_SHIFT;
const TAG_INT: u64 = 0xFFF8;
const TAG_SPECIAL: u64 = 0xFFF9;
const TAG_OBJECT: u64 = 0xFFFA;
const TAG_STRING: u64 = 0xFFFB;
const TAG_SYMBOL: u64 = 0xFFFC;
const TAG_BIGINT: u64 = 0xFFFD;
const TAG_INTERNAL: u64 = 0xFFFE;
const CANONICAL_NAN: u64 = 0x7FF8 << TAG_SHIFT;

/// A reference to a heap record: its index and the generation the record
/// had when the reference was made. A reference whose generation no longer
/// matches the record names a freed (and perhaps reused) slot; the heap
/// reports that instead of following it.
macro_rules! heap_ref {
    ($(#[$doc:meta])* $name:ident, $tag:expr, $make:ident, $get:ident, $is:ident) => {
        $(#[$doc])*
        #[derive(Clone, Copy, PartialEq, Eq, Hash)]
        pub struct $name {
            pub(crate) index: u32,
            pub(crate) generation: u16,
        }

        impl $name {
            #[inline]
            #[allow(dead_code)] // not every kind of reference is made yet
            pub(crate) const fn new(index: u32, generation: u16) -> $name {
                $name { index, generation }
            }

            /// Position of the record in its table.
            #[inline]
            pub fn index(self) -> u32 {
                self.index
            }
        }

        impl fmt::Debug for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "{}#{}.{}", stringify!($name), self.index, self.generation)
            }
        }

        impl From<$name> for Value {
            #[inline]
            fn from(r: $name) -> Value {
                Value::$make(r)
            }
        }

        impl Value {
            #[inline]
            pub const fn $make(r: $name) -> Value {
                Value(($tag << TAG_SHIFT) | ((r.generation as u64) << 32) | r.index as u64)
            }

            #[inline]
            pub const fn $get(self) -> Option<$name> {
                if self.0 >> TAG_SHIFT == $tag {
                    Some($name {
                        index: self.0 as u32,
                        generation: (self.0 >> 32) as u16,
                    })
                } else {
                    None
                }
            }

            #[inline]
            pub const fn $is(self) -> bool {
                self.0 >> TAG_SHIFT == $tag
            }
        }
    };
}

heap_ref!(
    /// An object (ordinary, array, function, ...).
    ObjRef, TAG_OBJECT, object, as_object, is_object
);
heap_ref!(
    /// A string.
    StrRef, TAG_STRING, string, as_string, is_string
);
heap_ref!(
    /// A symbol.
    SymRef, TAG_SYMBOL, symbol, as_symbol, is_symbol
);
heap_ref!(
    /// A BigInt (not implemented before stage 5).
    BigRef, TAG_BIGINT, bigint, as_bigint, is_bigint
);

/// Sub-kinds of the internal tag.
const INTERNAL_KIND_SHIFT: u32 = 44;
const INTERNAL_CODE: u64 = 0;
const INTERNAL_MAPPED: u64 = 1;
const INTERNAL_LAZY: u64 = 2;
const INTERNAL_RAW: u64 = 3;
const INTERNAL_PAYLOAD: u64 = (1 << INTERNAL_KIND_SHIFT) - 1;

impl Value {
    pub const UNDEFINED: Value = Value::special(0);
    pub const NULL: Value = Value::special(1);
    pub const FALSE: Value = Value::special(2);
    pub const TRUE: Value = Value::special(3);
    /// A missing array element, an absent optional value. Internal.
    pub(crate) const HOLE: Value = Value::special(4);
    /// A binding in its temporal dead zone. Internal.
    pub(crate) const UNINIT: Value = Value::special(5);
    pub const NAN: Value = Value(CANONICAL_NAN);
    pub const ZERO: Value = Value::int(0);

    const fn special(code: u64) -> Value {
        Value((TAG_SPECIAL << TAG_SHIFT) | code)
    }

    /// The raw 64 bits.
    #[inline]
    pub const fn bits(self) -> u64 {
        self.0
    }

    #[inline]
    pub(crate) const fn from_bits(bits: u64) -> Value {
        Value(bits)
    }

    #[inline]
    pub const fn int(i: i32) -> Value {
        Value((TAG_INT << TAG_SHIFT) | (i as u32 as u64))
    }

    #[inline]
    pub const fn boolean(b: bool) -> Value {
        if b { Value::TRUE } else { Value::FALSE }
    }

    /// A Number stored as a double (every NaN becomes the canonical one).
    #[inline]
    pub fn double(n: f64) -> Value {
        if n.is_nan() {
            Value(CANONICAL_NAN)
        } else {
            Value(n.to_bits())
        }
    }

    /// A Number, stored as a 32-bit integer when it is one (and not `-0`).
    #[inline]
    pub fn number(n: f64) -> Value {
        let i = n as i32;
        if f64::from(i) == n && (i != 0 || n.is_sign_positive()) {
            Value::int(i)
        } else {
            Value::double(n)
        }
    }

    /// A Number from an unsigned integer such as a length or an index.
    #[inline]
    pub fn from_u32(n: u32) -> Value {
        if n <= i32::MAX as u32 {
            Value::int(n as i32)
        } else {
            Value(f64::from(n).to_bits())
        }
    }

    /// A Number from a size. Sizes above 2^53 lose precision, as in the
    /// language itself.
    #[inline]
    pub fn from_usize(n: usize) -> Value {
        if n <= i32::MAX as usize {
            Value::int(n as i32)
        } else {
            Value((n as f64).to_bits())
        }
    }

    #[inline]
    pub const fn is_double(self) -> bool {
        self.0 < FIRST_TAG
    }

    #[inline]
    pub const fn is_int(self) -> bool {
        self.0 >> TAG_SHIFT == TAG_INT
    }

    #[inline]
    pub const fn as_int(self) -> Option<i32> {
        if self.is_int() {
            Some(self.0 as u32 as i32)
        } else {
            None
        }
    }

    /// The double; meaningful only after `is_double`.
    #[inline]
    pub(crate) fn double_unchecked(self) -> f64 {
        f64::from_bits(self.0)
    }

    #[inline]
    pub const fn is_number(self) -> bool {
        self.0 < FIRST_TAG || self.is_int()
    }

    /// The Number value, if this is a Number.
    #[inline]
    pub fn as_number(self) -> Option<f64> {
        if self.0 < FIRST_TAG {
            Some(f64::from_bits(self.0))
        } else if self.is_int() {
            Some(f64::from(self.0 as u32 as i32))
        } else {
            None
        }
    }

    #[inline]
    pub const fn is_undefined(self) -> bool {
        self.0 == Value::UNDEFINED.0
    }

    #[inline]
    pub const fn is_null(self) -> bool {
        self.0 == Value::NULL.0
    }

    /// `undefined` or `null`.
    #[inline]
    pub const fn is_nullish(self) -> bool {
        self.0 == Value::UNDEFINED.0 || self.0 == Value::NULL.0
    }

    #[inline]
    pub const fn is_boolean(self) -> bool {
        self.0 == Value::TRUE.0 || self.0 == Value::FALSE.0
    }

    #[inline]
    pub const fn as_boolean(self) -> Option<bool> {
        if self.0 == Value::TRUE.0 {
            Some(true)
        } else if self.0 == Value::FALSE.0 {
            Some(false)
        } else {
            None
        }
    }

    #[inline]
    pub(crate) const fn is_hole(self) -> bool {
        self.0 == Value::HOLE.0
    }

    #[inline]
    pub(crate) const fn is_uninit(self) -> bool {
        self.0 == Value::UNINIT.0
    }

    /// Not an object: undefined, null, a boolean, number, string, symbol or
    /// BigInt.
    #[inline]
    pub const fn is_primitive(self) -> bool {
        !self.is_object()
    }

    // ----- internal payloads -----

    const fn internal(kind: u64, payload: u64) -> Value {
        Value(
            (TAG_INTERNAL << TAG_SHIFT)
                | (kind << INTERNAL_KIND_SHIFT)
                | (payload & INTERNAL_PAYLOAD),
        )
    }

    const fn internal_kind(self) -> Option<u64> {
        if self.0 >> TAG_SHIFT == TAG_INTERNAL {
            Some((self.0 & PAYLOAD_MASK) >> INTERNAL_KIND_SHIFT)
        } else {
            None
        }
    }

    /// A reference to compiled code: a linked script of the agent and a
    /// function in it (22 bits each).
    #[inline]
    pub(crate) const fn code(script: u32, function: u32) -> Value {
        Value::internal(INTERNAL_CODE, ((script as u64) << 22) | function as u64)
    }

    /// Refers to something the collector keeps: an object, string,
    /// symbol, bigint or the code of a function.
    #[inline]
    pub(crate) const fn is_cell(self) -> bool {
        let tag = self.0 >> TAG_SHIFT;
        (tag >= TAG_OBJECT && tag <= TAG_BIGINT) || self.as_code().is_some()
    }

    #[inline]
    pub(crate) const fn as_code(self) -> Option<(u32, u32)> {
        match self.internal_kind() {
            Some(INTERNAL_CODE) => Some((
                ((self.0 & INTERNAL_PAYLOAD) >> 22) as u32,
                (self.0 & ((1 << 22) - 1)) as u32,
            )),
            _ => None,
        }
    }

    /// An element of a mapped `arguments` object that still aliases the
    /// parameter in the given environment slot.
    #[inline]
    pub(crate) const fn mapped(slot: u32) -> Value {
        Value::internal(INTERNAL_MAPPED, slot as u64)
    }

    #[inline]
    pub(crate) const fn as_mapped(self) -> Option<u32> {
        match self.internal_kind() {
            Some(INTERNAL_MAPPED) => Some(self.0 as u32),
            _ => None,
        }
    }

    /// A property of the global object that stands for a built-in not yet
    /// created; the first read replaces it.
    #[inline]
    pub(crate) const fn lazy(intrinsic: u32) -> Value {
        Value::internal(INTERNAL_LAZY, intrinsic as u64)
    }

    #[inline]
    pub(crate) const fn as_lazy(self) -> Option<u32> {
        match self.internal_kind() {
            Some(INTERNAL_LAZY) => Some(self.0 as u32),
            _ => None,
        }
    }

    /// Thirty-two bits of anything, in an internal slot.
    #[inline]
    pub(crate) const fn raw(payload: u32) -> Value {
        Value::internal(INTERNAL_RAW, payload as u64)
    }

    #[inline]
    pub(crate) const fn as_raw(self) -> Option<u32> {
        match self.internal_kind() {
            Some(INTERNAL_RAW) => Some(self.0 as u32),
            _ => None,
        }
    }

    /// True for the markers and payloads a script must never observe.
    #[inline]
    pub(crate) const fn is_internal(self) -> bool {
        self.0 >> TAG_SHIFT == TAG_INTERNAL || self.is_hole() || self.is_uninit()
    }
}

impl Default for Value {
    fn default() -> Value {
        Value::UNDEFINED
    }
}

impl From<bool> for Value {
    #[inline]
    fn from(b: bool) -> Value {
        Value::boolean(b)
    }
}

impl From<i32> for Value {
    #[inline]
    fn from(i: i32) -> Value {
        Value::int(i)
    }
}

impl From<u32> for Value {
    #[inline]
    fn from(n: u32) -> Value {
        Value::from_u32(n)
    }
}

impl From<f64> for Value {
    #[inline]
    fn from(n: f64) -> Value {
        Value::number(n)
    }
}

impl fmt::Debug for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(n) = self.as_number() {
            return write!(f, "{n}");
        }
        if let Some(o) = self.as_object() {
            return write!(f, "{o:?}");
        }
        if let Some(s) = self.as_string() {
            return write!(f, "{s:?}");
        }
        if let Some(s) = self.as_symbol() {
            return write!(f, "{s:?}");
        }
        if let Some(b) = self.as_bigint() {
            return write!(f, "{b:?}");
        }
        match *self {
            Value::UNDEFINED => f.write_str("undefined"),
            Value::NULL => f.write_str("null"),
            Value::TRUE => f.write_str("true"),
            Value::FALSE => f.write_str("false"),
            Value::HOLE => f.write_str("<hole>"),
            Value::UNINIT => f.write_str("<uninitialised>"),
            _ => write!(f, "<internal {:#x}>", self.0),
        }
    }
}

/// ToInt32 of a Number (7.1.6).
#[inline]
pub fn to_int32(n: f64) -> i32 {
    let i = n as i32;
    if f64::from(i) == n {
        return i;
    }
    to_uint32_slow(n) as i32
}

/// ToUint32 of a Number (7.1.7).
#[inline]
pub fn to_uint32(n: f64) -> u32 {
    let i = n as u32;
    if f64::from(i) == n {
        return i;
    }
    to_uint32_slow(n)
}

fn to_uint32_slow(n: f64) -> u32 {
    if !n.is_finite() {
        return 0;
    }
    // Modulo 2^32 of the truncated value. `%` on doubles is exact.
    let t = n.trunc() % 4_294_967_296.0;
    let t = if t < 0.0 { t + 4_294_967_296.0 } else { t };
    t as u32
}

/// ToIntegerOrInfinity of a Number (7.1.5): NaN becomes 0, the fraction is
/// dropped, infinities stay.
#[inline]
pub fn to_integer_or_infinity(n: f64) -> f64 {
    if n.is_nan() {
        0.0
    } else {
        // `trunc` keeps the sign of zero; the specification wants +0.
        n.trunc() + 0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_round_trip() {
        for n in [
            0.0,
            -0.0,
            1.5,
            -1.5,
            f64::MAX,
            f64::MIN_POSITIVE,
            5e-324,
            f64::INFINITY,
            f64::NEG_INFINITY,
            4294967296.0,
        ] {
            let v = Value::double(n);
            assert!(v.is_double() && v.is_number());
            assert_eq!(v.as_number().map(f64::to_bits), Some(n.to_bits()));
        }
        // Every NaN, including the one x86 division produces, is canonical.
        let negative_nan = f64::from_bits(0xFFF8_0000_0000_0000);
        assert_eq!(Value::double(negative_nan), Value::NAN);
        assert_eq!(Value::double(f64::NAN), Value::NAN);
        assert!(Value::NAN.is_double());
        assert!(!Value::NAN.is_int());
    }

    #[test]
    fn integers_and_normalisation() {
        for i in [0, 1, -1, i32::MAX, i32::MIN, 12345] {
            let v = Value::int(i);
            assert_eq!(v.as_int(), Some(i));
            assert_eq!(v.as_number(), Some(f64::from(i)));
            assert_eq!(Value::number(f64::from(i)), v);
        }
        assert!(Value::number(-0.0).is_double());
        assert!(Value::number(0.5).is_double());
        assert!(Value::number(2147483648.0).is_double());
        assert_eq!(Value::from_u32(7), Value::int(7));
        assert_eq!(Value::from_u32(u32::MAX).as_number(), Some(4294967295.0));
    }

    #[test]
    fn tags_do_not_overlap() {
        let all = [
            Value::UNDEFINED,
            Value::NULL,
            Value::TRUE,
            Value::FALSE,
            Value::HOLE,
            Value::UNINIT,
            Value::int(0),
            Value::double(0.0),
            Value::NAN,
            Value::object(ObjRef::new(0, 0)),
            Value::string(StrRef::new(0, 0)),
            Value::symbol(SymRef::new(0, 0)),
            Value::bigint(BigRef::new(0, 0)),
            Value::code(0, 0),
            Value::mapped(0),
            Value::lazy(0),
            Value::raw(0),
        ];
        for (i, a) in all.iter().enumerate() {
            for (j, b) in all.iter().enumerate() {
                assert_eq!(i == j, a == b, "{a:?} {b:?}");
            }
        }
        let o = ObjRef::new(u32::MAX, u16::MAX);
        assert_eq!(Value::object(o).as_object(), Some(o));
        assert!(Value::object(o).as_string().is_none());
        assert_eq!(
            Value::code(4_000_000, 3_999_999).as_code(),
            Some((4_000_000, 3_999_999))
        );
        assert_eq!(Value::mapped(77).as_mapped(), Some(77));
        assert_eq!(Value::lazy(9).as_lazy(), Some(9));
        assert_eq!(Value::raw(u32::MAX).as_raw(), Some(u32::MAX));
        assert!(Value::UNDEFINED.is_nullish() && Value::NULL.is_nullish());
        assert!(!Value::FALSE.is_nullish());
    }

    #[test]
    fn integer_conversions() {
        assert_eq!(to_int32(0.0), 0);
        assert_eq!(to_int32(-1.0), -1);
        assert_eq!(to_int32(4294967296.0), 0);
        assert_eq!(to_int32(4294967295.0), -1);
        assert_eq!(to_int32(2147483648.0), i32::MIN);
        assert_eq!(to_int32(-2147483649.0), i32::MAX);
        assert_eq!(to_int32(f64::NAN), 0);
        assert_eq!(to_int32(f64::INFINITY), 0);
        assert_eq!(to_int32(1e21), -559939584);
        assert_eq!(to_int32(3.99), 3);
        assert_eq!(to_int32(-3.99), -3);
        assert_eq!(to_uint32(-1.0), u32::MAX);
        assert_eq!(to_uint32(4294967297.5), 1);
        assert_eq!(to_uint32(-0.5), 0);
        assert_eq!(to_integer_or_infinity(-0.5).to_bits(), 0.0f64.to_bits());
        assert_eq!(to_integer_or_infinity(f64::NAN), 0.0);
        assert_eq!(to_integer_or_infinity(-7.9), -7.0);
        assert_eq!(to_integer_or_infinity(f64::NEG_INFINITY), f64::NEG_INFINITY);
    }
}
