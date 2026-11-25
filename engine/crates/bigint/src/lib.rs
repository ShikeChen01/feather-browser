//! Feather engine: arbitrary-precision integers for JavaScript BigInt
//! (ECMA-262, clauses 6.1.6.2, 7.1.13–7.1.16, and 21.2): arithmetic, comparison,
//! bitwise operations on infinite two's complement, and conversion to and from
//! text and IEEE 754 numbers.

#![forbid(unsafe_code)]

mod convert;
mod limbs;
mod ops;

use std::cmp::Ordering;
use std::fmt;
use std::hash::{Hash, Hasher};
use std::str::FromStr;

pub use convert::is_js_whitespace;

/// Default maximum BigInt bit length (`2^30` bits = 1,073,741,824 bits, matching V8).
///
/// Operations whose mathematical result would require more than `MAX_BITS` magnitude
/// bits return `Err(BigIntError::MaximumSizeExceeded)` before allocating.
pub const MAX_BITS: usize = 1 << 30;

/// Error returned by fallible `BigInt` operations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BigIntError {
    /// Division or remainder by zero (`RangeError` in JavaScript).
    DivisionByZero,
    /// Negative exponent in `**` (`RangeError` in JavaScript).
    NegativeExponent,
    /// Result would exceed the configured maximum bit size (`RangeError` in JavaScript).
    MaximumSizeExceeded,
    /// `f64` argument to `NumberToBigInt` is NaN, infinite, or non-integer (`RangeError` in JavaScript).
    NotAnInteger,
    /// Invalid radix outside `2..=36` (`RangeError` in JavaScript).
    InvalidRadix,
    /// Invalid syntax in `StringToBigInt` or literal digit parsing (`SyntaxError` in JavaScript).
    InvalidSyntax,
}

impl fmt::Display for BigIntError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DivisionByZero => f.write_str("Division by zero"),
            Self::NegativeExponent => f.write_str("Exponent must be positive"),
            Self::MaximumSizeExceeded => f.write_str("Maximum BigInt size exceeded"),
            Self::NotAnInteger => f.write_str("The number cannot be converted to a BigInt because it is not an integer"),
            Self::InvalidRadix => f.write_str("toString() radix argument must be between 2 and 36"),
            Self::InvalidSyntax => f.write_str("Cannot convert string to a BigInt"),
        }
    }
}

impl std::error::Error for BigIntError {}

/// Immutable arbitrary-precision signed integer with JavaScript `BigInt` semantics.
///
/// Stored as sign + little-endian normalized `u64` magnitude limbs.
/// Zero is canonically non-negative with an empty limb vector.
#[derive(Clone, Default)]
pub struct BigInt {
    pub(crate) neg: bool,
    pub(crate) limbs: Vec<u64>,
}

impl BigInt {
    /// The value `0n`.
    #[inline]
    #[must_use]
    pub const fn zero() -> Self {
        Self {
            neg: false,
            limbs: Vec::new(),
        }
    }

    /// The value `1n`.
    #[inline]
    #[must_use]
    pub fn one() -> Self {
        Self {
            neg: false,
            limbs: vec![1],
        }
    }

    /// Construct from an `i64`.
    #[inline]
    #[must_use]
    pub fn from_i64(value: i64) -> Self {
        if value == 0 {
            Self::zero()
        } else {
            Self {
                neg: value < 0,
                limbs: vec![value.unsigned_abs()],
            }
        }
    }

    /// Construct from a `u64`.
    #[inline]
    #[must_use]
    pub fn from_u64(value: u64) -> Self {
        if value == 0 {
            Self::zero()
        } else {
            Self {
                neg: false,
                limbs: vec![value],
            }
        }
    }

    /// Construct from an `f64` per `NumberToBigInt` (ECMA-262 7.1.14).
    /// Fails with `BigIntError::NotAnInteger` on NaN, ±Infinity, or non-integers.
    pub fn from_f64(value: f64) -> Result<Self, BigIntError> {
        Self::from_f64_with_max_bits(value, MAX_BITS)
    }

    /// Parse text per `StringToBigInt` (ECMA-262 7.1.13).
    pub fn parse_str(s: &str) -> Result<Self, BigIntError> {
        Self::parse_str_with_max_bits(s, MAX_BITS)
    }

    /// Parse UTF-16 code units per `StringToBigInt` (ECMA-262 7.1.13).
    pub fn parse_utf16(units: &[u16]) -> Result<Self, BigIntError> {
        Self::parse_utf16_with_max_bits(units, MAX_BITS)
    }

    /// Construct a non-negative `BigInt` from raw literal digits in `radix` (`2..=36`).
    pub fn from_radix_digits(digits: &str, radix: u32) -> Result<Self, BigIntError> {
        Self::from_radix_digits_with_max_bits(digits, radix, MAX_BITS)
    }

    /// Returns `true` if `self == 0n`.
    #[inline]
    #[must_use]
    pub fn is_zero(&self) -> bool {
        self.limbs.is_empty()
    }

    /// Returns `true` if `self < 0n`.
    #[inline]
    #[must_use]
    pub fn is_negative(&self) -> bool {
        self.neg
    }

    /// Returns `true` if `self > 0n`.
    #[inline]
    #[must_use]
    pub fn is_positive(&self) -> bool {
        !self.neg && !self.limbs.is_empty()
    }

    /// Number of bits needed to represent `|self|` (`0` for `0n`).
    #[inline]
    #[must_use]
    pub fn bit_len(&self) -> usize {
        limbs::bit_len(&self.limbs)
    }

    /// Absolute value `|self|`.
    #[inline]
    #[must_use]
    pub fn abs(&self) -> Self {
        Self {
            neg: false,
            limbs: self.limbs.clone(),
        }
    }

    /// `~self` (`BigInt::bitwiseNOT`).
    pub fn bitnot(&self) -> Result<Self, BigIntError> {
        self.bitnot_with_max_bits(MAX_BITS)
    }

    /// `self + other` (`BigInt::add`).
    pub fn add(&self, other: &Self) -> Result<Self, BigIntError> {
        self.add_with_max_bits(other, MAX_BITS)
    }

    /// `self - other` (`BigInt::subtract`).
    pub fn sub(&self, other: &Self) -> Result<Self, BigIntError> {
        self.sub_with_max_bits(other, MAX_BITS)
    }

    /// `self * other` (`BigInt::multiply`).
    pub fn mul(&self, other: &Self) -> Result<Self, BigIntError> {
        self.mul_with_max_bits(other, MAX_BITS)
    }

    /// Truncating division `self / other` (`BigInt::divide`).
    pub fn div(&self, other: &Self) -> Result<Self, BigIntError> {
        Ok(self.div_rem(other)?.0)
    }

    /// Remainder `self % other` (`BigInt::remainder`, sign of dividend).
    pub fn rem(&self, other: &Self) -> Result<Self, BigIntError> {
        Ok(self.div_rem(other)?.1)
    }

    /// Exponentiation `self ** exp` (`BigInt::exponentiate`).
    pub fn pow(&self, exp: &Self) -> Result<Self, BigIntError> {
        self.pow_with_max_bits(exp, MAX_BITS)
    }

    /// Left shift `self << shift` (`BigInt::leftShift`).
    pub fn shl(&self, shift: &Self) -> Result<Self, BigIntError> {
        self.shl_with_max_bits(shift, MAX_BITS)
    }

    /// Signed right shift `self >> shift` (`BigInt::signedRightShift`).
    pub fn shr(&self, shift: &Self) -> Result<Self, BigIntError> {
        self.shr_with_max_bits(shift, MAX_BITS)
    }

    /// Bitwise AND `self & other` (`BigInt::bitwiseAND`).
    pub fn bitand(&self, other: &Self) -> Result<Self, BigIntError> {
        self.bitand_with_max_bits(other, MAX_BITS)
    }

    /// Bitwise OR `self | other` (`BigInt::bitwiseOR`).
    pub fn bitor(&self, other: &Self) -> Result<Self, BigIntError> {
        self.bitor_with_max_bits(other, MAX_BITS)
    }

    /// Bitwise XOR `self ^ other` (`BigInt::bitwiseXOR`).
    pub fn bitxor(&self, other: &Self) -> Result<Self, BigIntError> {
        self.bitxor_with_max_bits(other, MAX_BITS)
    }

    /// `BigInt.asUintN(bits, self)`.
    pub fn as_uint_n(&self, bits: u64) -> Result<Self, BigIntError> {
        self.as_uint_n_with_max_bits(bits, MAX_BITS)
    }

    /// `BigInt.asIntN(bits, self)`.
    pub fn as_int_n(&self, bits: u64) -> Result<Self, BigIntError> {
        self.as_int_n_with_max_bits(bits, MAX_BITS)
    }

    /// Format as decimal string (radix 10).
    #[must_use]
    pub fn to_decimal_string(&self) -> String {
        self.to_string_radix(10).expect("radix 10 is always valid")
    }
}

impl PartialEq for BigInt {
    #[inline]
    fn eq(&self, other: &Self) -> bool {
        self.neg == other.neg && self.limbs == other.limbs
    }
}

impl Eq for BigInt {}

impl Hash for BigInt {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.neg.hash(state);
        self.limbs.hash(state);
    }
}

impl PartialOrd for BigInt {
    #[inline]
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for BigInt {
    fn cmp(&self, other: &Self) -> Ordering {
        if self.limbs.is_empty() && other.limbs.is_empty() {
            return Ordering::Equal;
        }
        match (self.neg, other.neg) {
            (true, false) => Ordering::Less,
            (false, true) => Ordering::Greater,
            (false, false) => limbs::cmp_mag(&self.limbs, &other.limbs),
            (true, true) => limbs::cmp_mag(&other.limbs, &self.limbs),
        }
    }
}

impl fmt::Display for BigInt {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_decimal_string())
    }
}

impl fmt::Debug for BigInt {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}n", self.to_decimal_string())
    }
}

impl FromStr for BigInt {
    type Err = BigIntError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse_str(s)
    }
}

impl From<i64> for BigInt {
    #[inline]
    fn from(v: i64) -> Self {
        Self::from_i64(v)
    }
}

impl From<u64> for BigInt {
    #[inline]
    fn from(v: u64) -> Self {
        Self::from_u64(v)
    }
}

impl From<i32> for BigInt {
    #[inline]
    fn from(v: i32) -> Self {
        Self::from_i64(i64::from(v))
    }
}

impl From<u32> for BigInt {
    #[inline]
    fn from(v: u32) -> Self {
        Self::from_u64(u64::from(v))
    }
}

impl From<i128> for BigInt {
    fn from(v: i128) -> Self {
        if v == 0 {
            return Self::zero();
        }
        let abs = v.unsigned_abs();
        let lo = abs as u64;
        let hi = (abs >> 64) as u64;
        let limbs = if hi == 0 { vec![lo] } else { vec![lo, hi] };
        Self { neg: v < 0, limbs }
    }
}

impl From<u128> for BigInt {
    fn from(v: u128) -> Self {
        if v == 0 {
            return Self::zero();
        }
        let lo = v as u64;
        let hi = (v >> 64) as u64;
        let limbs = if hi == 0 { vec![lo] } else { vec![lo, hi] };
        Self { neg: false, limbs }
    }
}
