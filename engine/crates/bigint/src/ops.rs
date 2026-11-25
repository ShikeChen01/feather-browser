//! JavaScript BigInt arithmetic, bitwise, shift, and modular truncation operations
//! (ECMA-262 clauses 6.1.6.2 and 21.2.2).

use std::cmp::Ordering;

use crate::limbs::{
    add_mag, add_u64_in_place, bit_len, cmp_mag, div_rem_mag, mul_mag, normalize, shl_mag,
    shr_mag, sqr_mag, sub_mag, sub_u64_in_place, trailing_zeros,
};
use crate::{BigInt, BigIntError};

impl BigInt {
    /// Enforce that `limbs` does not exceed `max_bits`.
    pub(crate) fn from_parts_checked(
        neg: bool,
        mut limbs: Vec<u64>,
        max_bits: usize,
    ) -> Result<Self, BigIntError> {
        normalize(&mut limbs);
        if bit_len(&limbs) > max_bits {
            return Err(BigIntError::MaximumSizeExceeded);
        }
        let neg = if limbs.is_empty() { false } else { neg };
        Ok(Self { neg, limbs })
    }

    /// Unary minus (`BigInt::unaryMinus`, ECMA-262 6.1.6.2.1).
    #[must_use]
    pub fn neg(&self) -> Self {
        if self.limbs.is_empty() {
            Self::zero()
        } else {
            Self {
                neg: !self.neg,
                limbs: self.limbs.clone(),
            }
        }
    }

    /// Bitwise NOT (`BigInt::bitwiseNOT`, ECMA-262 6.1.6.2.2): `~x = -x - 1`.
    pub fn bitnot_with_max_bits(&self, max_bits: usize) -> Result<Self, BigIntError> {
        // ~0 = -1
        if self.limbs.is_empty() {
            if max_bits == 0 {
                return Err(BigIntError::MaximumSizeExceeded);
            }
            return Ok(Self {
                neg: true,
                limbs: vec![1],
            });
        }
        if self.neg {
            // -(-|x|) - 1 = |x| - 1 >= 0 (never grows in bit length)
            let mut limbs = self.limbs.clone();
            sub_u64_in_place(&mut limbs, 1);
            Self::from_parts_checked(false, limbs, max_bits)
        } else {
            // -|x| - 1 = -(|x| + 1)
            let mut limbs = self.limbs.clone();
            add_u64_in_place(&mut limbs, 1);
            Self::from_parts_checked(true, limbs, max_bits)
        }
    }

    /// Addition (`BigInt::add`, ECMA-262 6.1.6.2.7).
    pub fn add_with_max_bits(&self, other: &Self, max_bits: usize) -> Result<Self, BigIntError> {
        if self.limbs.is_empty() {
            return Self::from_parts_checked(other.neg, other.limbs.clone(), max_bits);
        }
        if other.limbs.is_empty() {
            return Self::from_parts_checked(self.neg, self.limbs.clone(), max_bits);
        }
        if self.neg == other.neg {
            let limbs = add_mag(&self.limbs, &other.limbs);
            Self::from_parts_checked(self.neg, limbs, max_bits)
        } else {
            match cmp_mag(&self.limbs, &other.limbs) {
                Ordering::Equal => Ok(Self::zero()),
                Ordering::Greater => {
                    let limbs = sub_mag(&self.limbs, &other.limbs);
                    Self::from_parts_checked(self.neg, limbs, max_bits)
                }
                Ordering::Less => {
                    let limbs = sub_mag(&other.limbs, &self.limbs);
                    Self::from_parts_checked(other.neg, limbs, max_bits)
                }
            }
        }
    }

    /// Subtraction (`BigInt::subtract`, ECMA-262 6.1.6.2.8).
    pub fn sub_with_max_bits(&self, other: &Self, max_bits: usize) -> Result<Self, BigIntError> {
        if other.limbs.is_empty() {
            return Self::from_parts_checked(self.neg, self.limbs.clone(), max_bits);
        }
        if self.limbs.is_empty() {
            return Self::from_parts_checked(!other.neg, other.limbs.clone(), max_bits);
        }
        if self.neg != other.neg {
            let limbs = add_mag(&self.limbs, &other.limbs);
            Self::from_parts_checked(self.neg, limbs, max_bits)
        } else {
            match cmp_mag(&self.limbs, &other.limbs) {
                Ordering::Equal => Ok(Self::zero()),
                Ordering::Greater => {
                    let limbs = sub_mag(&self.limbs, &other.limbs);
                    Self::from_parts_checked(self.neg, limbs, max_bits)
                }
                Ordering::Less => {
                    let limbs = sub_mag(&other.limbs, &self.limbs);
                    Self::from_parts_checked(!self.neg, limbs, max_bits)
                }
            }
        }
    }

    /// Multiplication (`BigInt::multiply`, ECMA-262 6.1.6.2.4).
    pub fn mul_with_max_bits(&self, other: &Self, max_bits: usize) -> Result<Self, BigIntError> {
        if self.limbs.is_empty() || other.limbs.is_empty() {
            return Ok(Self::zero());
        }
        // Lower bound on product bit length: bit_len(a) + bit_len(b) - 1.
        // Reject before allocating if the lower bound already exceeds max_bits.
        let min_bits = self
            .bit_len()
            .saturating_add(other.bit_len())
            .saturating_sub(1);
        if min_bits > max_bits {
            return Err(BigIntError::MaximumSizeExceeded);
        }
        let limbs = if std::ptr::eq(self, other) {
            sqr_mag(&self.limbs)
        } else {
            mul_mag(&self.limbs, &other.limbs)
        };
        Self::from_parts_checked(self.neg ^ other.neg, limbs, max_bits)
    }

    /// Truncating division and remainder (`BigInt::divide` / `BigInt::remainder`,
    /// ECMA-262 6.1.6.2.5 and 6.1.6.2.6).
    ///
    /// Quotient truncates toward zero; remainder has the sign of the dividend.
    pub fn div_rem(&self, other: &Self) -> Result<(Self, Self), BigIntError> {
        if other.limbs.is_empty() {
            return Err(BigIntError::DivisionByZero);
        }
        if self.limbs.is_empty() {
            return Ok((Self::zero(), Self::zero()));
        }
        let (q_limbs, r_limbs) = div_rem_mag(&self.limbs, &other.limbs);
        let q = if q_limbs.is_empty() {
            Self::zero()
        } else {
            Self {
                neg: self.neg ^ other.neg,
                limbs: q_limbs,
            }
        };
        let r = if r_limbs.is_empty() {
            Self::zero()
        } else {
            Self {
                neg: self.neg,
                limbs: r_limbs,
            }
        };
        Ok((q, r))
    }

    /// Exponentiation (`BigInt::exponentiate`, ECMA-262 6.1.6.2.3).
    pub fn pow_with_max_bits(&self, exp: &Self, max_bits: usize) -> Result<Self, BigIntError> {
        if exp.neg {
            return Err(BigIntError::NegativeExponent);
        }
        // x ** 0n == 1n (including 0n ** 0n == 1n)
        if exp.limbs.is_empty() {
            if max_bits == 0 {
                return Err(BigIntError::MaximumSizeExceeded);
            }
            return Ok(Self::one());
        }
        // 0n ** positive == 0n
        if self.limbs.is_empty() {
            return Ok(Self::zero());
        }
        // (±1n) ** exp in O(1), even for gigantic exponents
        if self.limbs.len() == 1 && self.limbs[0] == 1 {
            let result_neg = self.neg && (exp.limbs[0] & 1 == 1);
            if max_bits == 0 {
                return Err(BigIntError::MaximumSizeExceeded);
            }
            return Ok(Self {
                neg: result_neg,
                limbs: vec![1],
            });
        }

        // Now |self| >= 2 and exp >= 1.
        // Any exponent > max_bits necessarily yields at least 2^(max_bits + 1) > max_bits bits.
        if exp.limbs.len() > 1 {
            return Err(BigIntError::MaximumSizeExceeded);
        }
        let e = exp.limbs[0];
        if e > max_bits as u64 {
            return Err(BigIntError::MaximumSizeExceeded);
        }
        let e_usize = usize::try_from(e).map_err(|_| BigIntError::MaximumSizeExceeded)?;
        let result_neg = self.neg && (e & 1 == 1);

        // Extract trailing zero bits: |self| = odd_base * 2^tz.
        let tz = trailing_zeros(&self.limbs);
        let bl = self.bit_len();

        // Exact power-of-two base: |self| == 2^tz.
        if tz + 1 == bl {
            let total_shift = tz
                .checked_mul(e_usize)
                .ok_or(BigIntError::MaximumSizeExceeded)?;
            if total_shift >= max_bits {
                return Err(BigIntError::MaximumSizeExceeded);
            }
            let limbs = shl_mag(&[1], total_shift);
            return Self::from_parts_checked(result_neg, limbs, max_bits);
        }

        // Coarse O(1) lower bound: |self| >= 2^(bl - 1) => bit_len(|self|^e) >= (bl - 1) * e + 1.
        let min_bits_coarse = (bl - 1)
            .checked_mul(e_usize)
            .and_then(|v| v.checked_add(1))
            .ok_or(BigIntError::MaximumSizeExceeded)?;
        if min_bits_coarse > max_bits {
            return Err(BigIntError::MaximumSizeExceeded);
        }

        // Tighter O(1) lower bound using log2 of top bits (conservative by 64 bits so
        // we never false-reject near the boundary, while instantly rejecting e.g. 3^(7e8)).
        let base_top = self.top_f64_lower_bound();
        let lb_bits = (base_top * (e as f64)).floor();
        if lb_bits > (max_bits as f64) + 64.0 {
            return Err(BigIntError::MaximumSizeExceeded);
        }

        // Compute shift from trailing zeros of base, and odd factor base_odd = |self| >> tz.
        let total_shift = tz
            .checked_mul(e_usize)
            .ok_or(BigIntError::MaximumSizeExceeded)?;
        if total_shift >= max_bits {
            return Err(BigIntError::MaximumSizeExceeded);
        }
        let odd_max_bits = max_bits - total_shift;
        let (base_odd, _) = if tz > 0 {
            shr_mag(&self.limbs, tz)
        } else {
            (self.limbs.clone(), false)
        };
        let base_odd_bl = bit_len(&base_odd);

        // MSB-to-LSB binary exponentiation on `base_odd`: never computes any value
        // larger than the final odd part, and checks the bit bound before every multiply.
        let exp_bits = 64 - e.leading_zeros();
        let mut acc = base_odd.clone();
        for bit_idx in (0..exp_bits - 1).rev() {
            let acc_bl = bit_len(&acc);
            if acc_bl.saturating_mul(2).saturating_sub(1) > odd_max_bits {
                return Err(BigIntError::MaximumSizeExceeded);
            }
            acc = sqr_mag(&acc);
            if bit_len(&acc) > odd_max_bits {
                return Err(BigIntError::MaximumSizeExceeded);
            }
            if (e >> bit_idx) & 1 == 1 {
                let cur_bl = bit_len(&acc);
                if cur_bl.saturating_add(base_odd_bl).saturating_sub(1) > odd_max_bits {
                    return Err(BigIntError::MaximumSizeExceeded);
                }
                acc = mul_mag(&acc, &base_odd);
                if bit_len(&acc) > odd_max_bits {
                    return Err(BigIntError::MaximumSizeExceeded);
                }
            }
        }

        let limbs = if total_shift > 0 {
            if bit_len(&acc).saturating_add(total_shift) > max_bits {
                return Err(BigIntError::MaximumSizeExceeded);
            }
            shl_mag(&acc, total_shift)
        } else {
            acc
        };
        Self::from_parts_checked(result_neg, limbs, max_bits)
    }

    /// Conservative lower bound on `log2(|self|)` for non-zero `self`.
    fn top_f64_lower_bound(&self) -> f64 {
        let bl = self.bit_len();
        if bl <= 53 {
            (self.limbs[0] as f64).log2()
        } else {
            let shift = bl - 53;
            let top = self.extract_u64_at_bit(shift);
            // `top * 2^shift <= |self|`, so `log2(top) + shift <= log2(|self|)`.
            // Subtract a small epsilon to guard against f64 rounding of log2.
            ((top as f64).log2() + (shift as f64) - 1e-12).max((bl - 1) as f64)
        }
    }

    /// Extract the 64 bits starting at bit offset `bit_offset` of `self.limbs`.
    pub(crate) fn extract_u64_at_bit(&self, bit_offset: usize) -> u64 {
        let word = bit_offset / 64;
        let bit = (bit_offset % 64) as u32;
        let lo = self.limbs.get(word).copied().unwrap_or(0);
        if bit == 0 {
            lo
        } else {
            let hi = self.limbs.get(word + 1).copied().unwrap_or(0);
            (lo >> bit) | (hi << (64 - bit))
        }
    }

    /// Check whether any bit strictly below `bit_offset` in `self.limbs` is non-zero.
    pub(crate) fn has_any_bit_below(&self, bit_offset: usize) -> bool {
        let full_words = bit_offset / 64;
        let rem_bits = (bit_offset % 64) as u32;
        for i in 0..full_words.min(self.limbs.len()) {
            if self.limbs[i] != 0 {
                return true;
            }
        }
        if rem_bits > 0 && full_words < self.limbs.len() {
            let mask = (1u64 << rem_bits) - 1;
            if (self.limbs[full_words] & mask) != 0 {
                return true;
            }
        }
        false
    }

    /// Left shift (`BigInt::leftShift`, ECMA-262 6.1.6.2.9).
    /// Shifting by a negative amount shifts right (rounding toward `-∞`).
    pub fn shl_with_max_bits(&self, shift: &Self, max_bits: usize) -> Result<Self, BigIntError> {
        self.shift_signed(&shift.limbs, shift.neg, max_bits)
    }

    /// Signed right shift (`BigInt::signedRightShift`, ECMA-262 6.1.6.2.10).
    /// Shifting by a negative amount shifts left; right shift rounds toward `-∞`.
    pub fn shr_with_max_bits(&self, shift: &Self, max_bits: usize) -> Result<Self, BigIntError> {
        if shift.limbs.is_empty() {
            return Self::from_parts_checked(self.neg, self.limbs.clone(), max_bits);
        }
        self.shift_signed(&shift.limbs, !shift.neg, max_bits)
    }

    /// Shared implementation of `self << (+shift_mag)` when `!is_right` and
    /// `floor(self / 2^shift_mag)` when `is_right`.
    fn shift_signed(
        &self,
        shift_mag: &[u64],
        is_right: bool,
        max_bits: usize,
    ) -> Result<Self, BigIntError> {
        if self.limbs.is_empty() || shift_mag.is_empty() {
            return Self::from_parts_checked(self.neg, self.limbs.clone(), max_bits);
        }

        if is_right {
            // Shifting right by >= bit_len(self) collapses to 0 (for self > 0) or -1 (for self < 0).
            if shift_mag.len() > 1 {
                return self.shr_total_collapse(max_bits);
            }
            let Ok(s) = usize::try_from(shift_mag[0]) else {
                return self.shr_total_collapse(max_bits);
            };
            if s >= self.bit_len() {
                return self.shr_total_collapse(max_bits);
            }
            let (mut q, discarded) = shr_mag(&self.limbs, s);
            if self.neg && discarded {
                // Negative floor division: round away from zero (toward -∞).
                add_u64_in_place(&mut q, 1);
            }
            Self::from_parts_checked(self.neg, q, max_bits)
        } else {
            // Left shift of non-zero value: check size limit BEFORE allocating.
            if shift_mag.len() > 1 {
                return Err(BigIntError::MaximumSizeExceeded);
            }
            let s = usize::try_from(shift_mag[0]).map_err(|_| BigIntError::MaximumSizeExceeded)?;
            let new_bits = self
                .bit_len()
                .checked_add(s)
                .ok_or(BigIntError::MaximumSizeExceeded)?;
            if new_bits > max_bits {
                return Err(BigIntError::MaximumSizeExceeded);
            }
            let limbs = shl_mag(&self.limbs, s);
            Self::from_parts_checked(self.neg, limbs, max_bits)
        }
    }

    fn shr_total_collapse(&self, max_bits: usize) -> Result<Self, BigIntError> {
        if self.neg {
            if max_bits == 0 {
                return Err(BigIntError::MaximumSizeExceeded);
            }
            Ok(Self {
                neg: true,
                limbs: vec![1],
            })
        } else {
            Ok(Self::zero())
        }
    }

    /// Bitwise AND on infinite two's complement (`BigInt::bitwiseAND`, ECMA-262 6.1.6.2.17).
    pub fn bitand_with_max_bits(&self, other: &Self, max_bits: usize) -> Result<Self, BigIntError> {
        bitwise_twos_complement(self, other, BitOp::And, max_bits)
    }

    /// Bitwise XOR on infinite two's complement (`BigInt::bitwiseXOR`, ECMA-262 6.1.6.2.18).
    pub fn bitxor_with_max_bits(&self, other: &Self, max_bits: usize) -> Result<Self, BigIntError> {
        bitwise_twos_complement(self, other, BitOp::Xor, max_bits)
    }

    /// Bitwise OR on infinite two's complement (`BigInt::bitwiseOR`, ECMA-262 6.1.6.2.19).
    pub fn bitor_with_max_bits(&self, other: &Self, max_bits: usize) -> Result<Self, BigIntError> {
        bitwise_twos_complement(self, other, BitOp::Or, max_bits)
    }

    /// `BigInt.asUintN(bits, self)` (ECMA-262 21.2.2.2): `self mod 2^bits` in `[0, 2^bits)`.
    pub fn as_uint_n_with_max_bits(&self, bits: u64, max_bits: usize) -> Result<Self, BigIntError> {
        if bits == 0 || self.limbs.is_empty() {
            return Ok(Self::zero());
        }
        if !self.neg {
            if (self.bit_len() as u64) <= bits {
                return Self::from_parts_checked(false, self.limbs.clone(), max_bits);
            }
            // bits < self.bit_len() <= max_bits, so bits fits in usize.
            let b = bits as usize;
            let limbs = mask_low_bits(&self.limbs, b);
            return Self::from_parts_checked(false, limbs, max_bits);
        }

        // Negative self:
        // If divisible by 2^bits, result is 0.
        if (trailing_zeros(&self.limbs) as u64) >= bits {
            return Ok(Self::zero());
        }
        // Otherwise result = 2^bits - (|self| mod 2^bits).
        // If bits > max_bits, check whether the result exceeds max_bits.
        // Note: |self| mod 2^bits is at most |self| < 2^bit_len(self).
        // If bits > max_bits and bits > self.bit_len(), then 2^bits - |self| >= 2^(bits - 1),
        // whose bit length is `bits > max_bits`.
        let max_bits_u64 = max_bits as u64;
        if bits > max_bits_u64 {
            // Even if self.bit_len() > max_bits were possible (normally not),
            // if bits > self.bit_len(), result has exact bit length `bits > max_bits`.
            if bits > self.bit_len() as u64 {
                return Err(BigIntError::MaximumSizeExceeded);
            }
        }
        let b = usize::try_from(bits).map_err(|_| BigIntError::MaximumSizeExceeded)?;
        if b > max_bits {
            // Check exact result bit length without allocating > max_bits:
            // Here b <= self.bit_len(), so we can mask and negate, then check max_bits.
            let limbs = neg_mod_pow2(&self.limbs, b);
            return Self::from_parts_checked(false, limbs, max_bits);
        }
        let limbs = neg_mod_pow2(&self.limbs, b);
        Self::from_parts_checked(false, limbs, max_bits)
    }

    /// `BigInt.asIntN(bits, self)` (ECMA-262 21.2.2.1): signed wrap to `[-2^(bits-1), 2^(bits-1))`.
    pub fn as_int_n_with_max_bits(&self, bits: u64, max_bits: usize) -> Result<Self, BigIntError> {
        if bits == 0 || self.limbs.is_empty() {
            return Ok(Self::zero());
        }
        let bl = self.bit_len() as u64;
        if !self.neg {
            // Already in [0, 2^(bits - 1)) iff bit_len < bits.
            if bl < bits {
                return Self::from_parts_checked(false, self.limbs.clone(), max_bits);
            }
        } else {
            // Already in [-2^(bits - 1), 0) iff |self| <= 2^(bits - 1),
            // i.e. bit_len < bits OR (bit_len == bits and |self| == 2^(bits - 1)).
            if bl < bits || (bl == bits && (trailing_zeros(&self.limbs) as u64) + 1 == bl) {
                return Self::from_parts_checked(true, self.limbs.clone(), max_bits);
            }
        }

        // Now bits <= self.bit_len() (so bits fits in usize).
        let b = bits as usize;
        // Compute mod_val = self mod 2^b (in [0, 2^b)).
        let mod_limbs = if self.neg {
            neg_mod_pow2(&self.limbs, b)
        } else {
            mask_low_bits(&self.limbs, b)
        };
        if mod_limbs.is_empty() {
            return Ok(Self::zero());
        }
        // Check sign bit (bit b - 1) of mod_limbs.
        if bit_is_set(&mod_limbs, b - 1) {
            // Result is -(2^b - mod_limbs).
            let mag = neg_mod_pow2(&mod_limbs, b);
            Self::from_parts_checked(true, mag, max_bits)
        } else {
            Self::from_parts_checked(false, mod_limbs, max_bits)
        }
    }
}

#[derive(Clone, Copy)]
enum BitOp {
    And,
    Or,
    Xor,
}

impl BitOp {
    #[inline]
    fn apply(self, a: u64, b: u64) -> u64 {
        match self {
            Self::And => a & b,
            Self::Or => a | b,
            Self::Xor => a ^ b,
        }
    }
}

/// Streaming infinite two's complement bitwise operation (`&`, `|`, `^`).
fn bitwise_twos_complement(
    a: &BigInt,
    b: &BigInt,
    op: BitOp,
    max_bits: usize,
) -> Result<BigInt, BigIntError> {
    let sign_a = if a.neg { u64::MAX } else { 0 };
    let sign_b = if b.neg { u64::MAX } else { 0 };
    let res_neg = op.apply(sign_a, sign_b) != 0;

    let len = a.limbs.len().max(b.limbs.len());
    let mut out = Vec::with_capacity(len + usize::from(res_neg));

    // Convert magnitudes to two's complement on the fly:
    // For non-negative x: tc(x)_i = x_i.
    // For negative x:     tc(x)_i = (~|x|_i) + carry (starting with carry = 1).
    let mut carry_a: u64 = u64::from(a.neg);
    let mut carry_b: u64 = u64::from(b.neg);
    // If result is negative, convert two's complement result back to magnitude on the fly:
    // mag(r)_i = (~tc(r)_i) + carry_res (starting with carry_res = 1).
    let mut carry_res: u64 = u64::from(res_neg);

    for i in 0..len {
        let la = a.limbs.get(i).copied().unwrap_or(0);
        let tc_a = if a.neg {
            let (v, c) = (!la).overflowing_add(carry_a);
            carry_a = u64::from(c);
            v
        } else {
            la
        };

        let lb = b.limbs.get(i).copied().unwrap_or(0);
        let tc_b = if b.neg {
            let (v, c) = (!lb).overflowing_add(carry_b);
            carry_b = u64::from(c);
            v
        } else {
            lb
        };

        let tc_r = op.apply(tc_a, tc_b);
        if res_neg {
            let (mag, c) = (!tc_r).overflowing_add(carry_res);
            carry_res = u64::from(c);
            out.push(mag);
        } else {
            out.push(tc_r);
        }
    }

    if res_neg && carry_res != 0 {
        out.push(carry_res);
    }

    BigInt::from_parts_checked(res_neg, out, max_bits)
}

/// Mask `limbs` to its low `bits` bits (`bits > 0`).
fn mask_low_bits(limbs: &[u64], bits: usize) -> Vec<u64> {
    let full_words = bits / 64;
    let rem_bits = (bits % 64) as u32;
    let take_words = (full_words + usize::from(rem_bits != 0)).min(limbs.len());
    let mut out = limbs[..take_words].to_vec();
    if rem_bits != 0 && full_words < out.len() {
        out[full_words] &= (1u64 << rem_bits) - 1;
    }
    normalize(&mut out);
    out
}

/// Compute `(-limbs) mod 2^bits = (2^bits - (limbs mod 2^bits)) mod 2^bits`.
fn neg_mod_pow2(limbs: &[u64], bits: usize) -> Vec<u64> {
    let full_words = bits / 64;
    let rem_bits = (bits % 64) as u32;
    let total_words = full_words + usize::from(rem_bits != 0);

    let mut out = Vec::with_capacity(total_words);
    let mut carry: u64 = 1;
    for i in 0..total_words {
        let w = limbs.get(i).copied().unwrap_or(0);
        let (v, c) = (!w).overflowing_add(carry);
        carry = u64::from(c);
        out.push(v);
    }
    if rem_bits != 0 {
        let mask = (1u64 << rem_bits) - 1;
        out[full_words] &= mask;
    }
    normalize(&mut out);
    out
}

#[inline]
fn bit_is_set(limbs: &[u64], bit_index: usize) -> bool {
    let word = bit_index / 64;
    let bit = (bit_index % 64) as u32;
    limbs
        .get(word)
        .is_some_and(|&w| ((w >> bit) & 1) != 0)
}
