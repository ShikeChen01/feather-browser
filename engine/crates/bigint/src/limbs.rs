//! Low-level unsigned magnitude arithmetic on little-endian `u64` limbs.
//!
//! Representation invariant: a normalized magnitude slice/vec has no trailing
//! zero limbs (`limbs.last() != Some(&0)`). Zero is represented by an empty slice.

use std::cmp::Ordering;

/// Below this limb count (for the smaller operand), use schoolbook multiplication.
/// Above this threshold, use Karatsuba multiplication.
const KARATSUBA_THRESHOLD: usize = 32;

/// Strip trailing zero limbs so zero is `[]` and non-zero ends with a non-zero limb.
#[inline]
pub fn normalize(limbs: &mut Vec<u64>) {
    while limbs.last() == Some(&0) {
        limbs.pop();
    }
}

/// Trim trailing zero limbs from a slice without allocating.
#[inline]
pub fn trim(mut limbs: &[u64]) -> &[u64] {
    while let Some((&0, rest)) = limbs.split_last() {
        limbs = rest;
    }
    limbs
}

/// Bit length of a normalized unsigned magnitude (`0` for zero).
#[inline]
pub fn bit_len(limbs: &[u64]) -> usize {
    match limbs.last() {
        None => 0,
        Some(&top) => (limbs.len() - 1) * 64 + (64 - top.leading_zeros() as usize),
    }
}

/// Number of trailing zero bits of a non-zero normalized magnitude.
/// Returns `0` for empty slice (caller should check `is_empty` if needed).
#[inline]
pub fn trailing_zeros(limbs: &[u64]) -> usize {
    for (i, &w) in limbs.iter().enumerate() {
        if w != 0 {
            return i * 64 + w.trailing_zeros() as usize;
        }
    }
    0
}

/// Compare two normalized unsigned magnitudes.
pub fn cmp_mag(a: &[u64], b: &[u64]) -> Ordering {
    match a.len().cmp(&b.len()) {
        Ordering::Equal => {
            for i in (0..a.len()).rev() {
                match a[i].cmp(&b[i]) {
                    Ordering::Equal => continue,
                    ord => return ord,
                }
            }
            Ordering::Equal
        }
        ord => ord,
    }
}

/// Return `a + b` as a normalized magnitude.
pub fn add_mag(a: &[u64], b: &[u64]) -> Vec<u64> {
    let (long, short) = if a.len() >= b.len() { (a, b) } else { (b, a) };
    let mut out = Vec::with_capacity(long.len() + 1);
    let mut carry: u64 = 0;

    for i in 0..short.len() {
        let (s1, c1) = long[i].overflowing_add(short[i]);
        let (s2, c2) = s1.overflowing_add(carry);
        out.push(s2);
        carry = u64::from(c1) + u64::from(c2);
    }
    for &x in &long[short.len()..] {
        let (s, c) = x.overflowing_add(carry);
        out.push(s);
        carry = u64::from(c);
    }
    if carry != 0 {
        out.push(carry);
    }
    normalize(&mut out);
    out
}

/// Add `b` into `dst` starting at limb offset `offset`.
/// Caller must ensure `dst` is large enough to hold the sum (including carry).
fn add_at(dst: &mut [u64], offset: usize, b: &[u64]) {
    let mut carry: u64 = 0;
    for (i, &bv) in b.iter().enumerate() {
        let idx = offset + i;
        let (s1, c1) = dst[idx].overflowing_add(bv);
        let (s2, c2) = s1.overflowing_add(carry);
        dst[idx] = s2;
        carry = u64::from(c1) + u64::from(c2);
    }
    let mut idx = offset + b.len();
    while carry != 0 && idx < dst.len() {
        let (s, c) = dst[idx].overflowing_add(carry);
        dst[idx] = s;
        carry = u64::from(c);
        idx += 1;
    }
}

/// Return `a - b` assuming `a >= b`. Normalized.
pub fn sub_mag(a: &[u64], b: &[u64]) -> Vec<u64> {
    let mut out = Vec::with_capacity(a.len());
    let mut borrow: u64 = 0;

    for i in 0..b.len() {
        let (d1, b1) = a[i].overflowing_sub(b[i]);
        let (d2, b2) = d1.overflowing_sub(borrow);
        out.push(d2);
        borrow = u64::from(b1) + u64::from(b2);
    }
    for &x in &a[b.len()..] {
        let (d, b1) = x.overflowing_sub(borrow);
        out.push(d);
        borrow = u64::from(b1);
    }
    normalize(&mut out);
    out
}

/// Subtract `b` from `dst` in-place assuming `dst >= b`.
fn sub_in_place(dst: &mut [u64], b: &[u64]) {
    let mut borrow: u64 = 0;
    for (i, &bv) in b.iter().enumerate() {
        let (d1, b1) = dst[i].overflowing_sub(bv);
        let (d2, b2) = d1.overflowing_sub(borrow);
        dst[i] = d2;
        borrow = u64::from(b1) + u64::from(b2);
    }
    let mut idx = b.len();
    while borrow != 0 && idx < dst.len() {
        let (d, b1) = dst[idx].overflowing_sub(borrow);
        dst[idx] = d;
        borrow = u64::from(b1);
        idx += 1;
    }
}

/// Add a single `u64` to `a` in place.
pub fn add_u64_in_place(a: &mut Vec<u64>, val: u64) {
    if val == 0 {
        return;
    }
    let mut carry = val;
    for limb in a.iter_mut() {
        let (s, c) = limb.overflowing_add(carry);
        *limb = s;
        carry = u64::from(c);
        if carry == 0 {
            return;
        }
    }
    if carry != 0 {
        a.push(carry);
    }
}

/// Subtract a single `u64` from `a` in place assuming `a >= val`.
pub fn sub_u64_in_place(a: &mut Vec<u64>, val: u64) {
    if val == 0 {
        return;
    }
    let mut borrow = val;
    for limb in a.iter_mut() {
        let (d, b) = limb.overflowing_sub(borrow);
        *limb = d;
        borrow = u64::from(b);
        if borrow == 0 {
            break;
        }
    }
    normalize(a);
}

/// Shift normalized magnitude `a` left by `shift` bits.
pub fn shl_mag(a: &[u64], shift: usize) -> Vec<u64> {
    if a.is_empty() || shift == 0 {
        return a.to_vec();
    }
    let word_shift = shift / 64;
    let bit_shift = (shift % 64) as u32;
    let mut out = vec![0u64; word_shift + a.len() + usize::from(bit_shift != 0)];
    if bit_shift == 0 {
        out[word_shift..word_shift + a.len()].copy_from_slice(a);
    } else {
        let inv = 64 - bit_shift;
        let mut carry = 0u64;
        for (i, &w) in a.iter().enumerate() {
            out[word_shift + i] = (w << bit_shift) | carry;
            carry = w >> inv;
        }
        out[word_shift + a.len()] = carry;
    }
    normalize(&mut out);
    out
}

/// Shift normalized magnitude `a` right by `shift` bits (truncating).
/// Returns `(shifted, any_discarded_bit_nonzero)`.
pub fn shr_mag(a: &[u64], shift: usize) -> (Vec<u64>, bool) {
    if a.is_empty() || shift == 0 {
        return (a.to_vec(), false);
    }
    let word_shift = shift / 64;
    let bit_shift = (shift % 64) as u32;
    if word_shift >= a.len() {
        return (Vec::new(), true);
    }
    let mut discarded = a[..word_shift].iter().any(|&w| w != 0);
    let rem_len = a.len() - word_shift;
    let mut out = vec![0u64; rem_len];
    if bit_shift == 0 {
        out.copy_from_slice(&a[word_shift..]);
    } else {
        let inv = 64 - bit_shift;
        if (a[word_shift] << inv) != 0 {
            discarded = true;
        }
        for i in 0..rem_len - 1 {
            out[i] = (a[word_shift + i] >> bit_shift) | (a[word_shift + i + 1] << inv);
        }
        out[rem_len - 1] = a[a.len() - 1] >> bit_shift;
    }
    normalize(&mut out);
    (out, discarded)
}

/// Multiply magnitude `a` by a single `u64` limb `m`, returning normalized result.
pub fn mul_u64(a: &[u64], m: u64) -> Vec<u64> {
    if a.is_empty() || m == 0 {
        return Vec::new();
    }
    if m == 1 {
        return a.to_vec();
    }
    let m128 = u128::from(m);
    let mut out = Vec::with_capacity(a.len() + 1);
    let mut carry: u128 = 0;
    for &w in a {
        let prod = u128::from(w) * m128 + carry;
        out.push(prod as u64);
        carry = prod >> 64;
    }
    if carry != 0 {
        out.push(carry as u64);
    }
    out
}

/// Multiply-add in place: `a = a * m + addend`.
pub fn mul_add_u64_in_place(a: &mut Vec<u64>, m: u64, addend: u64) {
    if m == 0 {
        a.clear();
        if addend != 0 {
            a.push(addend);
        }
        return;
    }
    let m128 = u128::from(m);
    let mut carry = u128::from(addend);
    for limb in a.iter_mut() {
        let prod = u128::from(*limb) * m128 + carry;
        *limb = prod as u64;
        carry = prod >> 64;
    }
    if carry != 0 {
        a.push(carry as u64);
    }
    normalize(a);
}

/// Schoolbook multiplication: `out[..a.len() + b.len()] = a * b`.
/// `out` must be zero-initialized and have length `>= a.len() + b.len()`.
fn mul_schoolbook(a: &[u64], b: &[u64], out: &mut [u64]) {
    for (i, &av) in a.iter().enumerate() {
        if av == 0 {
            continue;
        }
        let av128 = u128::from(av);
        let mut carry: u128 = 0;
        let dst = &mut out[i..i + b.len() + 1];
        for (j, &bv) in b.iter().enumerate() {
            let prod = av128 * u128::from(bv) + u128::from(dst[j]) + carry;
            dst[j] = prod as u64;
            carry = prod >> 64;
        }
        dst[b.len()] = dst[b.len()].wrapping_add(carry as u64);
    }
}

/// Schoolbook squaring: `out[..2 * a.len()] = a * a`.
/// `out` must be zero-initialized and have length `>= 2 * a.len()`.
fn sqr_schoolbook(a: &[u64], out: &mut [u64]) {
    let n = a.len();
    // 1. Off-diagonal products: sum_{i < j} a[i] * a[j] * b^(i + j)
    for i in 0..n {
        let ai = a[i];
        if ai == 0 {
            continue;
        }
        let ai128 = u128::from(ai);
        let mut carry: u128 = 0;
        for (offset, &aj) in a[i + 1..].iter().enumerate() {
            let idx = i + i + 1 + offset;
            let prod = ai128 * u128::from(aj) + u128::from(out[idx]) + carry;
            out[idx] = prod as u64;
            carry = prod >> 64;
        }
        out[i + n] = out[i + n].wrapping_add(carry as u64);
    }
    // 2. Double the off-diagonal sum (shift left by 1 bit)
    let mut shl_carry = 0u64;
    for w in out[..2 * n].iter_mut() {
        let next = *w >> 63;
        *w = (*w << 1) | shl_carry;
        shl_carry = next;
    }
    // 3. Add diagonal squares a[i]^2 at 2*i
    let mut carry: u128 = 0;
    for (i, &ai) in a.iter().enumerate() {
        let sq = u128::from(ai) * u128::from(ai);
        let lo = u128::from(out[2 * i]) + (sq & 0xFFFF_FFFF_FFFF_FFFF) + carry;
        out[2 * i] = lo as u64;
        let hi = u128::from(out[2 * i + 1]) + (sq >> 64) + (lo >> 64);
        out[2 * i + 1] = hi as u64;
        carry = hi >> 64;
    }
}

/// Recursive balanced/semi-balanced Karatsuba multiplication.
/// Writes `a * b` into `out[..a.len() + b.len()]` (which must be zeroed).
/// Recursion depth is strictly `O(log(max_limbs))` (<= 26 for 2^30-bit inputs).
fn mul_into(a: &[u64], b: &[u64], out: &mut [u64]) {
    let a = trim(a);
    let b = trim(b);
    if a.is_empty() || b.is_empty() {
        return;
    }
    // Ensure a.len() >= b.len()
    let (a, b) = if a.len() >= b.len() { (a, b) } else { (b, a) };

    if b.len() < KARATSUBA_THRESHOLD {
        mul_schoolbook(a, b, out);
        return;
    }

    // Handle strongly unbalanced inputs iteratively in chunks of `b.len()` so
    // Karatsuba only recurses on balanced halves (`b.len() <= a.len() < 2 * b.len()`).
    if a.len() >= 2 * b.len() {
        let chunk_len = b.len();
        let mut prod = vec![0u64; 2 * chunk_len];
        let mut offset = 0;
        while offset < a.len() {
            let end = (offset + chunk_len).min(a.len());
            let chunk = trim(&a[offset..end]);
            if !chunk.is_empty() {
                let plen = chunk.len() + b.len();
                prod[..plen].fill(0);
                mul_into(chunk, b, &mut prod[..plen]);
                add_at(out, offset, &prod[..plen]);
            }
            offset = end;
        }
        return;
    }

    // Balanced Karatsuba: b.len() <= a.len() < 2 * b.len()
    // Split at m = a.len() / 2. Since a.len() < 2 * b.len(), m < b.len() strictly.
    let m = a.len() / 2;
    let a_lo = trim(&a[..m]);
    let a_hi = trim(&a[m..]);
    let b_lo = trim(&b[..m]);
    let b_hi = trim(&b[m..]);

    // z0 = a_lo * b_lo (placed directly in out[..2*m])
    let z0_len = a_lo.len() + b_lo.len();
    if z0_len > 0 {
        mul_into(a_lo, b_lo, &mut out[..z0_len]);
    }

    // z2 = a_hi * b_hi (placed directly in out[2*m..])
    let z2_len = a_hi.len() + b_hi.len();
    if z2_len > 0 {
        mul_into(a_hi, b_hi, &mut out[2 * m..2 * m + z2_len]);
    }

    // s_a = a_lo + a_hi, s_b = b_lo + b_hi
    let s_a = add_mag(a_lo, a_hi);
    let s_b = add_mag(b_lo, b_hi);

    // z1 = s_a * s_b - z0 - z2
    let z1_cap = s_a.len() + s_b.len();
    let mut z1 = vec![0u64; z1_cap];
    mul_into(&s_a, &s_b, &mut z1);
    if z0_len > 0 {
        sub_in_place(&mut z1, &out[..z0_len]);
    }
    if z2_len > 0 {
        sub_in_place(&mut z1, &out[2 * m..2 * m + z2_len]);
    }
    let z1_trimmed = trim(&z1);
    if !z1_trimmed.is_empty() {
        add_at(out, m, z1_trimmed);
    }
}

/// Squaring using schoolbook below threshold and Karatsuba above.
fn sqr_into(a: &[u64], out: &mut [u64]) {
    let a = trim(a);
    if a.is_empty() {
        return;
    }
    if a.len() < KARATSUBA_THRESHOLD {
        sqr_schoolbook(a, out);
        return;
    }

    let m = a.len() / 2;
    let a_lo = trim(&a[..m]);
    let a_hi = trim(&a[m..]);

    let z0_len = 2 * a_lo.len();
    if z0_len > 0 {
        sqr_into(a_lo, &mut out[..z0_len]);
    }
    let z2_len = 2 * a_hi.len();
    if z2_len > 0 {
        sqr_into(a_hi, &mut out[2 * m..2 * m + z2_len]);
    }

    let s = add_mag(a_lo, a_hi);
    let mut z1 = vec![0u64; 2 * s.len()];
    sqr_into(&s, &mut z1);
    if z0_len > 0 {
        sub_in_place(&mut z1, &out[..z0_len]);
    }
    if z2_len > 0 {
        sub_in_place(&mut z1, &out[2 * m..2 * m + z2_len]);
    }
    let z1_trimmed = trim(&z1);
    if !z1_trimmed.is_empty() {
        add_at(out, m, z1_trimmed);
    }
}

/// Multiply two normalized magnitudes, returning a normalized magnitude.
pub fn mul_mag(a: &[u64], b: &[u64]) -> Vec<u64> {
    if a.is_empty() || b.is_empty() {
        return Vec::new();
    }
    if a.len() == 1 {
        return mul_u64(b, a[0]);
    }
    if b.len() == 1 {
        return mul_u64(a, b[0]);
    }
    let mut out = vec![0u64; a.len() + b.len()];
    mul_into(a, b, &mut out);
    normalize(&mut out);
    out
}

/// Square a normalized magnitude, returning a normalized magnitude.
pub fn sqr_mag(a: &[u64]) -> Vec<u64> {
    if a.is_empty() {
        return Vec::new();
    }
    if a.len() == 1 {
        let p = u128::from(a[0]) * u128::from(a[0]);
        let lo = p as u64;
        let hi = (p >> 64) as u64;
        return if hi == 0 { vec![lo] } else { vec![lo, hi] };
    }
    let mut out = vec![0u64; 2 * a.len()];
    sqr_into(a, &mut out);
    normalize(&mut out);
    out
}

/// Divide normalized magnitude `a` by a non-zero single `u64` divisor `d`.
/// Returns `(quotient, remainder)`.
pub fn div_rem_u64(a: &[u64], d: u64) -> (Vec<u64>, u64) {
    debug_assert!(d != 0);
    if a.is_empty() {
        return (Vec::new(), 0);
    }
    if d == 1 {
        return (a.to_vec(), 0);
    }
    let d128 = u128::from(d);
    let mut q = vec![0u64; a.len()];
    let mut rem: u128 = 0;
    for i in (0..a.len()).rev() {
        let cur = (rem << 64) | u128::from(a[i]);
        q[i] = (cur / d128) as u64;
        rem = cur % d128;
    }
    normalize(&mut q);
    (q, rem as u64)
}

/// Divide normalized magnitude `a` by non-zero normalized magnitude `b` using
/// Knuth's Algorithm D (TAOCP Vol. 2, 4.3.1) for multi-limb divisors.
/// Returns `(quotient, remainder)`.
pub fn div_rem_mag(a: &[u64], b: &[u64]) -> (Vec<u64>, Vec<u64>) {
    debug_assert!(!b.is_empty());
    match cmp_mag(a, b) {
        Ordering::Less => return (Vec::new(), a.to_vec()),
        Ordering::Equal => return (vec![1], Vec::new()),
        Ordering::Greater => {}
    }
    if b.len() == 1 {
        let (q, r) = div_rem_u64(a, b[0]);
        let rv = if r == 0 { Vec::new() } else { vec![r] };
        return (q, rv);
    }
    div_rem_knuth(a, b)
}

/// Knuth's Algorithm D in base `2^64`.
/// Requires `b.len() >= 2`, `a.len() >= b.len()`, and normalized inputs.
fn div_rem_knuth(a: &[u64], b: &[u64]) -> (Vec<u64>, Vec<u64>) {
    let n = b.len();
    let m = a.len() - n;

    // D1. Normalize so MSB of vn[n - 1] is 1.
    let shift = b[n - 1].leading_zeros();
    let mut vn = vec![0u64; n];
    let mut un = vec![0u64; m + n + 1];

    if shift == 0 {
        vn.copy_from_slice(b);
        un[..m + n].copy_from_slice(a);
    } else {
        let inv = 64 - shift;
        for i in (1..n).rev() {
            vn[i] = (b[i] << shift) | (b[i - 1] >> inv);
        }
        vn[0] = b[0] << shift;

        un[m + n] = a[m + n - 1] >> inv;
        for i in (1..m + n).rev() {
            un[i] = (a[i] << shift) | (a[i - 1] >> inv);
        }
        un[0] = a[0] << shift;
    }

    let vn1 = u128::from(vn[n - 1]);
    let vn2 = u128::from(vn[n - 2]);
    let mut q = vec![0u64; m + 1];

    // D2..D7. Main loop: j from m down to 0
    for j in (0..=m).rev() {
        let u_hi = u128::from(un[j + n]);
        let u_mid = u128::from(un[j + n - 1]);
        let u_lo = u128::from(un[j + n - 2]);

        // D3. Calculate trial quotient qhat and remainder rhat.
        let (mut qhat, mut rhat) = if u_hi >= vn1 {
            (u128::from(u64::MAX), u_mid + vn1)
        } else {
            let num = (u_hi << 64) | u_mid;
            (num / vn1, num % vn1)
        };

        // Refine qhat using two-limb check (at most 2 iterations).
        while rhat < (1u128 << 64) && qhat * vn2 > ((rhat << 64) | u_lo) {
            qhat -= 1;
            rhat += vn1;
        }

        // D4. Multiply and subtract: un[j..=j+n] -= qhat * vn[0..n]
        let mut mul_carry: u128 = 0;
        let mut sub_borrow: u64 = 0;
        for i in 0..n {
            let p = qhat * u128::from(vn[i]) + mul_carry;
            let p_lo = p as u64;
            mul_carry = p >> 64;

            let (d1, b1) = un[j + i].overflowing_sub(p_lo);
            let (d2, b2) = d1.overflowing_sub(sub_borrow);
            un[j + i] = d2;
            sub_borrow = u64::from(b1) + u64::from(b2);
        }
        let (d1, b1) = un[j + n].overflowing_sub(mul_carry as u64);
        let (d2, b2) = d1.overflowing_sub(sub_borrow);
        un[j + n] = d2;
        let underflow = b1 || b2;

        // D5. Store quotient digit; D6. Add back if subtracted too much.
        let mut qj = qhat as u64;
        if underflow {
            qj -= 1;
            let mut add_carry: u64 = 0;
            for i in 0..n {
                let (s1, c1) = un[j + i].overflowing_add(vn[i]);
                let (s2, c2) = s1.overflowing_add(add_carry);
                un[j + i] = s2;
                add_carry = u64::from(c1) + u64::from(c2);
            }
            un[j + n] = un[j + n].wrapping_add(add_carry);
        }
        q[j] = qj;
    }

    // D8. Unnormalize remainder.
    let mut rem = vec![0u64; n];
    if shift == 0 {
        rem.copy_from_slice(&un[..n]);
    } else {
        let inv = 64 - shift;
        for i in 0..n - 1 {
            rem[i] = (un[i] >> shift) | (un[i + 1] << inv);
        }
        rem[n - 1] = un[n - 1] >> shift;
    }

    normalize(&mut q);
    normalize(&mut rem);
    (q, rem)
}
