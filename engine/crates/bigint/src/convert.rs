//! Conversions between `BigInt`, IEEE 754 `f64`, fixed-width integers, and text
//! (ECMA-262 clauses 6.1.6.2, 7.1.13–7.1.16, 7.2.13–7.2.14, 21.2.3.3).

use std::cmp::Ordering;

use crate::limbs::{
    add_mag, bit_len, cmp_mag, div_rem_mag, div_rem_u64, mul_add_u64_in_place, mul_mag, normalize,
    shl_mag, sqr_mag,
};
use crate::{BigInt, BigIntError};

/// Limb count above which `to_string_radix` switches from chunked single-limb
/// division to iterative divide-and-conquer splitting.
const TO_STR_DNC_THRESHOLD: usize = 32;

/// Chunk count above which `from_radix_digits` switches to pairwise divide-and-conquer
/// merging instead of linear Horner accumulation.
const FROM_STR_DNC_THRESHOLD: usize = 32;

/// Lookup table for `(max_digits_per_u64, radix^max_digits_per_u64)` for radices 2..=36.
const fn radix_chunk_params(radix: u32) -> (usize, u64) {
    let r = radix as u128;
    let mut base: u128 = 1;
    let mut digits: usize = 0;
    while base * r <= u64::MAX as u128 {
        base *= r;
        digits += 1;
    }
    (digits, base as u64)
}

/// ECMA-262 `StrWhiteSpace`: `WhiteSpace | LineTerminator`.
/// Exact 25 Unicode code points (Tables 33 and 34, including Space_Separator `Zs`).
#[inline]
pub fn is_js_whitespace(ch: char) -> bool {
    matches!(
        ch,
        '\u{0009}' // TAB
        | '\u{000A}' // LF
        | '\u{000B}' // VT
        | '\u{000C}' // FF
        | '\u{000D}' // CR
        | '\u{0020}' // SPACE
        | '\u{00A0}' // NBSP
        | '\u{1680}' // OGHAM SPACE MARK
        | '\u{2000}'..='\u{200A}' // EN QUAD .. HAIR SPACE
        | '\u{2028}' // LINE SEPARATOR
        | '\u{2029}' // PARAGRAPH SEPARATOR
        | '\u{202F}' // NARROW NO-BREAK SPACE
        | '\u{205F}' // MEDIUM MATHEMATICAL SPACE
        | '\u{3000}' // IDEOGRAPHIC SPACE
        | '\u{FEFF}' // BOM / ZWNBSP
    )
}

#[inline]
fn is_js_whitespace_u16(u: u16) -> bool {
    matches!(
        u,
        0x0009
            | 0x000A
            | 0x000B
            | 0x000C
            | 0x000D
            | 0x0020
            | 0x00A0
            | 0x1680
            | 0x2000..=0x200A
            | 0x2028
            | 0x2029
            | 0x202F
            | 0x205F
            | 0x3000
            | 0xFEFF
    )
}

#[inline]
fn digit_val(b: u8, radix: u32) -> Option<u32> {
    let v = match b {
        b'0'..=b'9' => u32::from(b - b'0'),
        b'a'..=b'z' => u32::from(b - b'a') + 10,
        b'A'..=b'Z' => u32::from(b - b'A') + 10,
        _ => return None,
    };
    if v < radix { Some(v) } else { None }
}

const DIGIT_CHARS: &[u8; 36] = b"0123456789abcdefghijklmnopqrstuvwxyz";

impl BigInt {
    /// `NumberToBigInt` (ECMA-262 7.1.14).
    ///
    /// Converts an `f64` that represents an exact integer (including `-0.0` -> `0n`
    /// and large exact IEEE 754 integers up to `±(2^1024 - 2^971)`).
    /// Returns `Err(BigIntError::NotAnInteger)` for NaN, infinities, and fractional values.
    pub fn from_f64_with_max_bits(value: f64, max_bits: usize) -> Result<Self, BigIntError> {
        if !value.is_finite() {
            return Err(BigIntError::NotAnInteger);
        }
        if value == 0.0 {
            return Ok(Self::zero());
        }

        let bits = value.to_bits();
        let neg = (bits >> 63) != 0;
        let biased_exp = ((bits >> 52) & 0x7FF) as i32;
        let exp = biased_exp - 1023;
        if exp < 0 {
            // |value| < 1.0 and != 0.0 => fractional.
            return Err(BigIntError::NotAnInteger);
        }

        let mantissa = (bits & ((1u64 << 52) - 1)) | (1u64 << 52);
        if exp <= 52 {
            let frac_bits = (52 - exp) as u32;
            if frac_bits > 0 && (mantissa & ((1u64 << frac_bits) - 1)) != 0 {
                return Err(BigIntError::NotAnInteger);
            }
            let val = mantissa >> frac_bits;
            Self::from_parts_checked(neg, vec![val], max_bits)
        } else {
            let shift = (exp - 52) as usize;
            let req_bits = (exp as usize) + 1;
            if req_bits > max_bits {
                return Err(BigIntError::MaximumSizeExceeded);
            }
            let limbs = shl_mag(&[mantissa], shift);
            Self::from_parts_checked(neg, limbs, max_bits)
        }
    }

    /// BigInt-to-Number conversion (IEEE 754 round-to-nearest, ties-to-even).
    ///
    /// Zero converts to `+0.0`. Values with `|x| >= 2^1024 - 2^970` overflow to `±f64::INFINITY`.
    #[must_use]
    pub fn to_f64(&self) -> f64 {
        if self.limbs.is_empty() {
            return 0.0;
        }
        let bl = self.bit_len();
        if bl > 1024 {
            return if self.neg {
                f64::NEG_INFINITY
            } else {
                f64::INFINITY
            };
        }
        if bl <= 53 {
            let v = self.limbs[0] as f64;
            return if self.neg { -v } else { v };
        }

        // 54 <= bl <= 1024: extract top 53 bits and apply round-to-nearest, ties-to-even.
        let shift = bl - 53;
        let mut top = self.extract_u64_at_bit(shift);
        // `top` is in [2^52, 2^53 - 1].
        let half_bit = (self.extract_u64_at_bit(shift - 1) & 1) != 0;
        let sticky = shift > 1 && self.has_any_bit_below(shift - 1);
        let round_up = half_bit && (sticky || (top & 1) != 0);

        let mut exp = (bl - 1) as u64; // unbiased exponent, in 53..=1023
        if round_up {
            top += 1;
            if top == (1u64 << 53) {
                top >>= 1;
                exp += 1;
            }
        }
        if exp >= 1024 {
            return if self.neg {
                f64::NEG_INFINITY
            } else {
                f64::INFINITY
            };
        }

        let sign_bit = if self.neg { 1u64 << 63 } else { 0 };
        let biased_exp = (exp + 1023) << 52;
        let frac = top & ((1u64 << 52) - 1);
        f64::from_bits(sign_bit | biased_exp | frac)
    }

    /// Exact mathematical comparison between a `BigInt` and an `f64`
    /// (ECMA-262 7.2.13 `IsLessThan` and 7.2.14 `IsLooselyEqual`).
    ///
    /// Returns `None` if `other` is `NaN`; handles values beyond `2^53`,
    /// subnormals, signed zeros (`0n == -0.0`), and `±Infinity` exactly.
    #[must_use]
    pub fn cmp_f64(&self, other: f64) -> Option<Ordering> {
        if other.is_nan() {
            return None;
        }
        if other == f64::INFINITY {
            return Some(Ordering::Less);
        }
        if other == f64::NEG_INFINITY {
            return Some(Ordering::Greater);
        }
        if other == 0.0 {
            return Some(if self.limbs.is_empty() {
                Ordering::Equal
            } else if self.neg {
                Ordering::Less
            } else {
                Ordering::Greater
            });
        }

        let other_neg = other.is_sign_negative();
        if self.limbs.is_empty() {
            return Some(if other_neg {
                Ordering::Greater
            } else {
                Ordering::Less
            });
        }
        if self.neg != other_neg {
            return Some(if self.neg {
                Ordering::Less
            } else {
                Ordering::Greater
            });
        }

        // Same non-zero sign: compare |self| vs |other|, then flip if negative.
        let mag_ord = self.cmp_abs_pos_finite_f64(other.abs());
        Some(if self.neg { mag_ord.reverse() } else { mag_ord })
    }

    /// Compare `|self|` (non-zero) with `other` (finite, strictly positive).
    fn cmp_abs_pos_finite_f64(&self, other: f64) -> Ordering {
        let bits = other.to_bits();
        let biased_exp = ((bits >> 52) & 0x7FF) as i32;
        if biased_exp < 1023 {
            // 0 < other < 1.0, while |self| >= 1.
            return Ordering::Greater;
        }
        let exp = (biased_exp - 1023) as usize;
        // 2^exp <= other < 2^(exp + 1), so floor(other) has bit length exp + 1.
        let target_bl = exp + 1;
        match self.bit_len().cmp(&target_bl) {
            Ordering::Equal => {}
            ord => return ord,
        }

        let mantissa = (bits & ((1u64 << 52) - 1)) | (1u64 << 52);
        if exp <= 52 {
            let frac_bits = (52 - exp) as u32;
            let int_part = mantissa >> frac_bits;
            let has_frac = frac_bits > 0 && (mantissa & ((1u64 << frac_bits) - 1)) != 0;
            match self.limbs[0].cmp(&int_part) {
                Ordering::Equal => {
                    if has_frac {
                        Ordering::Less
                    } else {
                        Ordering::Equal
                    }
                }
                ord => ord,
            }
        } else {
            // other = mantissa * 2^(exp - 52), an exact integer.
            let shift = exp - 52;
            let self_top = self.extract_u64_at_bit(shift);
            match self_top.cmp(&mantissa) {
                Ordering::Equal => {
                    if self.has_any_bit_below(shift) {
                        Ordering::Greater
                    } else {
                        Ordering::Equal
                    }
                }
                ord => ord,
            }
        }
    }

    /// Exact mathematical equality between a `BigInt` and an `f64` (`0n == -0.0` is `true`,
    /// `NaN` and `±Infinity` are `false`).
    #[must_use]
    pub fn eq_f64(&self, other: f64) -> bool {
        self.cmp_f64(other) == Some(Ordering::Equal)
    }

    /// Wrapping conversion to `u64` (`ToBigUint64`, ECMA-262 7.1.16): `self mod 2^64`.
    #[must_use]
    pub fn to_u64(&self) -> u64 {
        let lo = self.limbs.first().copied().unwrap_or(0);
        if self.neg { lo.wrapping_neg() } else { lo }
    }

    /// Wrapping conversion to `i64` (`ToBigInt64`, ECMA-262 7.1.15).
    #[must_use]
    pub fn to_i64(&self) -> i64 {
        self.to_u64() as i64
    }

    /// Parse text per `StringToBigInt` (ECMA-262 7.1.13).
    ///
    /// Trims ECMA-262 `StrWhiteSpace`, accepts empty/whitespace-only string as `0n`,
    /// accepts `0x`/`0X`, `0o`/`0O`, `0b`/`0B` (no sign permitted with a prefix),
    /// or optional `+`/`-` followed by ASCII decimal digits.
    pub fn parse_str_with_max_bits(s: &str, max_bits: usize) -> Result<Self, BigIntError> {
        let trimmed = s.trim_matches(is_js_whitespace);
        if trimmed.is_empty() {
            return Ok(Self::zero());
        }
        parse_trimmed_ascii_str(trimmed.as_bytes(), max_bits)
    }

    /// Parse UTF-16 code units per `StringToBigInt` (ECMA-262 7.1.13).
    /// Lone surrogates are neither whitespace nor valid digits and cause `InvalidSyntax`.
    pub fn parse_utf16_with_max_bits(units: &[u16], max_bits: usize) -> Result<Self, BigIntError> {
        let mut start = 0;
        let mut end = units.len();
        while start < end && is_js_whitespace_u16(units[start]) {
            start += 1;
        }
        while end > start && is_js_whitespace_u16(units[end - 1]) {
            end -= 1;
        }
        let slice = &units[start..end];
        if slice.is_empty() {
            return Ok(Self::zero());
        }
        // Every remaining character in a valid BigInt string must be ASCII.
        let mut bytes = Vec::with_capacity(slice.len());
        for &u in slice {
            if u > 0x7F {
                return Err(BigIntError::InvalidSyntax);
            }
            bytes.push(u as u8);
        }
        parse_trimmed_ascii_str(&bytes, max_bits)
    }

    /// Construct a non-negative `BigInt` from the raw ASCII digits of a literal in
    /// `radix` (`2..=36`). Rejects empty input, signs, whitespace, and invalid digits.
    pub fn from_radix_digits_with_max_bits(
        digits: &str,
        radix: u32,
        max_bits: usize,
    ) -> Result<Self, BigIntError> {
        if !(2..=36).contains(&radix) {
            return Err(BigIntError::InvalidRadix);
        }
        let limbs = parse_unsigned_radix_bytes(digits.as_bytes(), radix, max_bits)?;
        Self::from_parts_checked(false, limbs, max_bits)
    }

    /// Format in `radix` (`2..=36`) (`BigInt.prototype.toString`, ECMA-262 21.2.3.3).
    pub fn to_string_radix(&self, radix: u32) -> Result<String, BigIntError> {
        if !(2..=36).contains(&radix) {
            return Err(BigIntError::InvalidRadix);
        }
        if self.limbs.is_empty() {
            return Ok("0".to_string());
        }

        let mut out = String::new();
        if self.neg {
            out.push('-');
        }

        if radix.is_power_of_two() {
            format_pow2(&self.limbs, radix.trailing_zeros(), &mut out);
        } else {
            format_general_radix(&self.limbs, radix, &mut out);
        }
        Ok(out)
    }
}

/// Parse trimmed `StringToBigInt` bytes (non-empty).
fn parse_trimmed_ascii_str(bytes: &[u8], max_bits: usize) -> Result<BigInt, BigIntError> {
    if bytes.len() >= 2 && bytes[0] == b'0' {
        match bytes[1] {
            b'x' | b'X' => {
                let limbs = parse_unsigned_radix_bytes(&bytes[2..], 16, max_bits)?;
                return BigInt::from_parts_checked(false, limbs, max_bits);
            }
            b'o' | b'O' => {
                let limbs = parse_unsigned_radix_bytes(&bytes[2..], 8, max_bits)?;
                return BigInt::from_parts_checked(false, limbs, max_bits);
            }
            b'b' | b'B' => {
                let limbs = parse_unsigned_radix_bytes(&bytes[2..], 2, max_bits)?;
                return BigInt::from_parts_checked(false, limbs, max_bits);
            }
            _ => {}
        }
    }

    let (neg, rest) = match bytes[0] {
        b'+' => (false, &bytes[1..]),
        b'-' => (true, &bytes[1..]),
        _ => (false, bytes),
    };
    let limbs = parse_unsigned_radix_bytes(rest, 10, max_bits)?;
    BigInt::from_parts_checked(neg, limbs, max_bits)
}

/// Parse non-empty unsigned ASCII digits in `radix` (`2..=36`), checking `max_bits`
/// before doing excessive work.
fn parse_unsigned_radix_bytes(
    bytes: &[u8],
    radix: u32,
    max_bits: usize,
) -> Result<Vec<u64>, BigIntError> {
    if bytes.is_empty() {
        return Err(BigIntError::InvalidSyntax);
    }
    // Validate ALL digits first (ECMA-262 requires SyntaxError for invalid characters
    // even if the string is huge).
    for &b in bytes {
        if digit_val(b, radix).is_none() {
            return Err(BigIntError::InvalidSyntax);
        }
    }

    // Skip leading zeros.
    let first_nz = bytes.iter().position(|&b| b != b'0');
    let Some(start) = first_nz else {
        return Ok(Vec::new());
    };
    let sig = &bytes[start..];

    // Fast power-of-two parsing.
    if radix.is_power_of_two() {
        return parse_pow2_sig(sig, radix.trailing_zeros(), max_bits);
    }

    // Quick lower-bound bit-length check before allocating/multiplying.
    // Value >= radix^(sig.len() - 1) => bit_len >= floor((sig.len() - 1) * log2(radix)) + 1.
    let log2_r = f64::from(radix).log2();
    let lb_bits = (((sig.len() - 1) as f64) * log2_r).floor();
    if lb_bits > (max_bits as f64) + 64.0 {
        return Err(BigIntError::MaximumSizeExceeded);
    }

    // Group into chunks fitting in a single `u64`.
    let (chunk_digits, chunk_base) = radix_chunk_params(radix);
    let r64 = u64::from(radix);

    // Build chunks from least-significant to most-significant.
    let num_chunks = sig.len().div_ceil(chunk_digits);
    if num_chunks <= FROM_STR_DNC_THRESHOLD {
        let mut limbs = Vec::new();
        let rem = sig.len() % chunk_digits;
        let mut pos = 0;
        if rem != 0 {
            let mut v = 0u64;
            for &b in &sig[..rem] {
                v = v * r64 + u64::from(digit_val(b, radix).unwrap_or(0));
            }
            if v != 0 {
                limbs.push(v);
            }
            pos = rem;
        }
        while pos < sig.len() {
            let mut v = 0u64;
            for &b in &sig[pos..pos + chunk_digits] {
                v = v * r64 + u64::from(digit_val(b, radix).unwrap_or(0));
            }
            mul_add_u64_in_place(&mut limbs, chunk_base, v);
            pos += chunk_digits;
        }
        if bit_len(&limbs) > max_bits {
            return Err(BigIntError::MaximumSizeExceeded);
        }
        return Ok(limbs);
    }

    // Pairwise bottom-up divide-and-conquer merging: O(M(n) log n), iterative.
    let mut nodes: Vec<Vec<u64>> = Vec::with_capacity(num_chunks);
    let mut end = sig.len();
    while end > 0 {
        let begin = end.saturating_sub(chunk_digits);
        let mut v = 0u64;
        for &b in &sig[begin..end] {
            v = v * r64 + u64::from(digit_val(b, radix).unwrap_or(0));
        }
        nodes.push(if v == 0 { Vec::new() } else { vec![v] });
        end = begin;
    }

    let mut scale = vec![chunk_base];
    while nodes.len() > 1 {
        let mut next = Vec::with_capacity(nodes.len().div_ceil(2));
        let mut i = 0;
        while i + 1 < nodes.len() {
            let lo = &nodes[i];
            let hi = &nodes[i + 1];
            let combined = if hi.is_empty() {
                lo.clone()
            } else {
                let mut shifted = mul_mag(hi, &scale);
                if !lo.is_empty() {
                    shifted = add_mag(&shifted, lo);
                }
                shifted
            };
            if bit_len(&combined) > max_bits {
                return Err(BigIntError::MaximumSizeExceeded);
            }
            next.push(combined);
            i += 2;
        }
        if i < nodes.len() {
            next.push(std::mem::take(&mut nodes[i]));
        }
        nodes = next;
        if nodes.len() > 1 {
            scale = sqr_mag(&scale);
        }
    }

    let limbs = nodes.pop().unwrap_or_default();
    if bit_len(&limbs) > max_bits {
        return Err(BigIntError::MaximumSizeExceeded);
    }
    Ok(limbs)
}

/// Parse non-empty significant digits (no leading `'0'`) for a power-of-two radix (`bits_per_digit` in 1..=5).
fn parse_pow2_sig(sig: &[u8], bits_per_digit: u32, max_bits: usize) -> Result<Vec<u64>, BigIntError> {
    let first_val = digit_val(sig[0], 1 << bits_per_digit).unwrap_or(0);
    let first_bits = (32 - first_val.leading_zeros()) as usize;
    let total_bits = (sig.len() - 1)
        .checked_mul(bits_per_digit as usize)
        .and_then(|v| v.checked_add(first_bits))
        .ok_or(BigIntError::MaximumSizeExceeded)?;
    if total_bits > max_bits {
        return Err(BigIntError::MaximumSizeExceeded);
    }

    let num_limbs = total_bits.div_ceil(64);
    let mut limbs = vec![0u64; num_limbs];
    let mut bit_pos: usize = 0;
    for &b in sig.iter().rev() {
        let d = u64::from(digit_val(b, 1 << bits_per_digit).unwrap_or(0));
        let word = bit_pos / 64;
        let offset = (bit_pos % 64) as u32;
        limbs[word] |= d << offset;
        if offset + bits_per_digit > 64 {
            let rem = 64 - offset;
            let hi = d >> rem;
            if hi != 0 {
                limbs[word + 1] |= hi;
            }
        }
        bit_pos += bits_per_digit as usize;
    }
    normalize(&mut limbs);
    Ok(limbs)
}

/// Format a non-zero magnitude in a power-of-two radix (`bits_per_digit` in 1..=5).
fn format_pow2(limbs: &[u64], bits_per_digit: u32, out: &mut String) {
    let bl = bit_len(limbs);
    let bpd = bits_per_digit as usize;
    let num_digits = bl.div_ceil(bpd);
    out.reserve(num_digits);
    let mask = (1u64 << bits_per_digit) - 1;

    for idx in (0..num_digits).rev() {
        let bit_pos = idx * bpd;
        let word = bit_pos / 64;
        let offset = (bit_pos % 64) as u32;
        let mut val = (limbs[word] >> offset) & mask;
        if offset + bits_per_digit > 64 && word + 1 < limbs.len() {
            let rem = 64 - offset;
            val |= (limbs[word + 1] << rem) & mask;
        }
        out.push(DIGIT_CHARS[val as usize] as char);
    }
}

/// Format a non-zero magnitude in a general (non-power-of-two) radix `3..=36`.
/// Uses chunked single-limb division for small/medium values and iterative
/// divide-and-conquer splitting for large values.
fn format_general_radix(limbs: &[u64], radix: u32, out: &mut String) {
    let (chunk_digits, chunk_base) = radix_chunk_params(radix);

    if limbs.len() <= TO_STR_DNC_THRESHOLD {
        format_chunked(limbs, radix, chunk_digits, chunk_base, None, out);
        return;
    }

    // Build power tree: powers[k] = chunk_base^(2^k) while powers[k] <= limbs.
    let mut powers: Vec<Vec<u64>> = Vec::new();
    powers.push(vec![chunk_base]);
    loop {
        let next = sqr_mag(powers.last().expect("powers non-empty"));
        if cmp_mag(&next, limbs) == Ordering::Greater {
            break;
        }
        powers.push(next);
    }

    // Explicit stack: (value, max_power_idx, exact_pad_digits).
    // Pushed in right-then-left order so LIFO emits most-significant digits first.
    let top_idx = powers.len() - 1;
    let mut stack: Vec<(Vec<u64>, usize, Option<usize>)> = vec![(limbs.to_vec(), top_idx, None)];

    while let Some((val, mut k, pad_digits)) = stack.pop() {
        if val.is_empty() {
            if let Some(d) = pad_digits {
                for _ in 0..d {
                    out.push('0');
                }
            } else {
                out.push('0');
            }
            continue;
        }

        if val.len() <= TO_STR_DNC_THRESHOLD {
            format_chunked(&val, radix, chunk_digits, chunk_base, pad_digits, out);
            continue;
        }

        // Find largest power index <= k with powers[k] <= val.
        while k > 0 && cmp_mag(&powers[k], &val) == Ordering::Greater {
            k -= 1;
        }
        if cmp_mag(&powers[k], &val) == Ordering::Greater {
            format_chunked(&val, radix, chunk_digits, chunk_base, pad_digits, out);
            continue;
        }

        let (hi, lo) = div_rem_mag(&val, &powers[k]);
        let lo_digits = chunk_digits << k;
        let next_k = k.saturating_sub(1);
        let hi_pad = pad_digits.map(|d| d.saturating_sub(lo_digits));

        // Push lo first, then hi, so hi is processed and written first.
        stack.push((lo, next_k, Some(lo_digits)));
        stack.push((hi, next_k, hi_pad));
    }
}

/// Format `limbs` (non-empty) using repeated single-limb division by `chunk_base`.
/// If `pad_digits` is `Some(d)`, left-pads with `'0'` to exactly `d` characters.
fn format_chunked(
    limbs: &[u64],
    radix: u32,
    chunk_digits: usize,
    chunk_base: u64,
    pad_digits: Option<usize>,
    out: &mut String,
) {
    let mut cur = limbs.to_vec();
    let mut chunks: Vec<u64> = Vec::with_capacity(limbs.len() + 1);
    while !cur.is_empty() {
        let (q, rem) = div_rem_u64(&cur, chunk_base);
        chunks.push(rem);
        cur = q;
    }

    // Format digits of the most significant chunk.
    let top = chunks.pop().unwrap_or(0);
    let mut top_buf = [0u8; 64];
    let top_len = format_u64_radix(top, radix, &mut top_buf);

    let total_unpadded = top_len + chunks.len() * chunk_digits;
    if let Some(d) = pad_digits
        && d > total_unpadded
    {
        for _ in 0..(d - total_unpadded) {
            out.push('0');
        }
    }

    for &b in &top_buf[..top_len] {
        out.push(b as char);
    }

    // Remaining chunks are each emitted with exact width `chunk_digits`.
    let mut buf = [0u8; 64];
    for chunk in chunks.into_iter().rev() {
        let len = format_u64_radix(chunk, radix, &mut buf);
        for _ in 0..(chunk_digits - len) {
            out.push('0');
        }
        for &b in &buf[..len] {
            out.push(b as char);
        }
    }
}

/// Format a `u64` in `radix` (`2..=36`) into `buf` (in normal MSB-first order),
/// returning the number of bytes written.
fn format_u64_radix(mut val: u64, radix: u32, buf: &mut [u8; 64]) -> usize {
    if val == 0 {
        buf[0] = b'0';
        return 1;
    }
    let r = u64::from(radix);
    let mut pos = 64;
    while val != 0 {
        pos -= 1;
        buf[pos] = DIGIT_CHARS[(val % r) as usize];
        val /= r;
    }
    let len = 64 - pos;
    buf.copy_within(pos..64, 0);
    len
}
