//! `Math` (21.3).

use super::define_tag;
use crate::value::Value;
use crate::vm::native::{Args, NativeSpec};
use crate::vm::{Cx, Intrinsic, JsResult};

macro_rules! math_unary {
    ($($name:ident => $body:expr;)*) => {
        $(
            fn $name(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
                let x = cx.to_number(args.get(cx, 0))?;
                let f: fn(f64) -> f64 = $body;
                Ok(Value::number(f(x)))
            }
        )*
    };
}

math_unary! {
    math_abs => f64::abs;
    math_acos => f64::acos;
    math_acosh => f64::acosh;
    math_asin => f64::asin;
    math_asinh => |x| if x == 0.0 || !x.is_finite() { x } else { x.asinh() };
    math_atan => f64::atan;
    math_atanh => |x| if x == 0.0 { x } else { x.atanh() };
    math_cbrt => f64::cbrt;
    math_ceil => f64::ceil;
    math_cos => f64::cos;
    math_cosh => f64::cosh;
    math_exp => f64::exp;
    math_expm1 => |x| if x == 0.0 { x } else { x.exp_m1() };
    math_floor => f64::floor;
    math_fround => |x| f64::from(x as f32);
    math_f16round => f64_to_f16_to_f64;
    math_log => f64::ln;
    math_log1p => |x| if x == 0.0 { x } else { x.ln_1p() };
    math_log2 => f64::log2;
    math_log10 => f64::log10;
    math_round => |x| {
        // 21.3.2.28 Math.round: halfway cases go towards +Infinity; [-0.5, -0] -> -0.
        if !x.is_finite() || x == 0.0 || x.trunc() == x {
            x
        } else if (-0.5..0.0).contains(&x) {
            -0.0
        } else if x > 0.0 && x < 0.5 {
            0.0
        } else {
            let f = x.floor();
            if x - f >= 0.5 { f + 1.0 } else { f }
        }
    };
    math_sign => |x| if x.is_nan() || x == 0.0 { x } else { x.signum() };
    math_sin => f64::sin;
    math_sinh => |x| if x == 0.0 { x } else { x.sinh() };
    math_sqrt => f64::sqrt;
    math_tan => f64::tan;
    math_tanh => |x| if x == 0.0 { x } else { x.tanh() };
    math_trunc => f64::trunc;
}

/// Exact IEEE 754 binary16 round-to-nearest, ties-to-even, widened back to f64.
fn f64_to_f16_to_f64(x: f64) -> f64 {
    if x.is_nan() {
        return f64::NAN;
    }
    if x == 0.0 || x.is_infinite() {
        return x;
    }
    let sign = if x.is_sign_negative() { -1.0 } else { 1.0 };
    let bits = x.abs().to_bits();
    let exp = ((bits >> 52) & 0x7FF) as i32 - 1023;
    let frac = bits & ((1u64 << 52) - 1);
    // Max finite binary16 is 65504 (2^15 * (2 - 2^-10)); overflow threshold is 65520.
    if exp > 15 {
        return sign * f64::INFINITY;
    }
    if exp < -25 {
        return sign * 0.0;
    }
    let full_sig = (1u64 << 52) | frac;
    // Shift needed to leave the target binary16 significand at the bottom.
    // For normal f16 (exp >= -14): 11 bits of significand -> shift = 52 - 10 = 42.
    // For subnormal f16 (exp < -14): shift = 42 + (-14 - exp).
    let shift: u32 = if exp >= -14 {
        42
    } else {
        (42 + (-14 - exp)) as u32
    };
    let mut sig = full_sig >> shift;
    let rem_mask = (1u64 << shift) - 1;
    let rem = full_sig & rem_mask;
    let half = 1u64 << (shift - 1);
    if rem > half || (rem == half && (sig & 1) != 0) {
        sig += 1;
    }
    if exp >= -14 {
        // Normal result (or carried into next exponent).
        let (final_exp, final_sig) = if sig == (1u64 << 11) {
            (exp + 1, sig >> 1)
        } else {
            (exp, sig)
        };
        if final_exp > 15 {
            return sign * f64::INFINITY;
        }
        let out_bits = (u64::from(x.is_sign_negative()) << 63)
            | (((final_exp + 1023) as u64) << 52)
            | ((final_sig & 0x3FF) << 42);
        f64::from_bits(out_bits)
    } else {
        // Subnormal binary16: value = sig * 2^-24 (exact in f64!).
        if sig == 0 {
            sign * 0.0
        } else {
            sign * (sig as f64) * f64::from_bits((1023u64 - 24) << 52)
        }
    }
}

fn math_atan2(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let y = cx.to_number(args.get(cx, 0))?;
    let x = cx.to_number(args.get(cx, 1))?;
    Ok(Value::number(y.atan2(x)))
}

fn math_clz32(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let n = cx.to_uint32(args.get(cx, 0))?;
    Ok(Value::int(n.leading_zeros() as i32))
}

fn math_imul(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let a = cx.to_uint32(args.get(cx, 0))?;
    let b = cx.to_uint32(args.get(cx, 1))?;
    Ok(Value::int(a.wrapping_mul(b) as i32))
}

/// 21.3.2.18 Math.hypot ( ...args ).
fn math_hypot(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let mut coerced = Vec::with_capacity(args.len());
    for i in 0..args.len() {
        coerced.push(cx.to_number(args.get(cx, i))?);
    }
    let mut has_nan = false;
    let mut max_abs = 0.0f64;
    for &n in &coerced {
        if n.is_infinite() {
            return Ok(Value::number(f64::INFINITY));
        }
        if n.is_nan() {
            has_nan = true;
        } else {
            let a = n.abs();
            if a > max_abs {
                max_abs = a;
            }
        }
    }
    if has_nan {
        return Ok(Value::NAN);
    }
    if max_abs == 0.0 {
        return Ok(Value::int(0));
    }
    // Kahan-compensated sum of (n / max_abs)^2 to avoid overflow/underflow and
    // preserve accuracy across many arguments.
    let mut sum = 0.0f64;
    let mut comp = 0.0f64;
    for n in coerced {
        let scaled = n / max_abs;
        let sq = scaled * scaled;
        let t = sum + sq;
        if sum.abs() >= sq.abs() {
            comp += (sum - t) + sq;
        } else {
            comp += (sq - t) + sum;
        }
        sum = t;
    }
    Ok(Value::number(max_abs * (sum + comp).sqrt()))
}

fn math_pow(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let x = cx.to_number(args.get(cx, 0))?;
    let y = cx.to_number(args.get(cx, 1))?;
    let result = if y.is_nan() || (x.abs() == 1.0 && y.is_infinite()) {
        f64::NAN
    } else {
        x.powf(y)
    };
    Ok(Value::number(result))
}

fn math_min_max(cx: &mut Cx<'_>, args: Args, max: bool) -> JsResult<Value> {
    let mut numbers = Vec::with_capacity(args.len());
    for index in 0..args.len() {
        numbers.push(cx.to_number(args.get(cx, index))?);
    }
    let mut result = if max {
        f64::NEG_INFINITY
    } else {
        f64::INFINITY
    };
    for n in numbers {
        if n.is_nan() {
            return Ok(Value::NAN);
        }
        let better = if max {
            n > result || (n == 0.0 && result == 0.0 && n.is_sign_positive())
        } else {
            n < result || (n == 0.0 && result == 0.0 && n.is_sign_negative())
        };
        if better {
            result = n;
        }
    }
    Ok(Value::number(result))
}

fn math_max(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    math_min_max(cx, args, true)
}

fn math_min(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    math_min_max(cx, args, false)
}

fn math_random(cx: &mut Cx<'_>, _this: Value, _args: Args) -> JsResult<Value> {
    // xorshift64*, seeded from the heap's state: good enough for scripts,
    // not for secrets.
    let mut state = cx.agent.random_state;
    if state == 0 {
        state = 0x9E37_79B9_7F4A_7C15 ^ (cx.agent.heap.bytes() as u64).wrapping_add(1);
    }
    state ^= state >> 12;
    state ^= state << 25;
    state ^= state >> 27;
    cx.agent.random_state = state;
    let bits = state.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 11;
    Ok(Value::number(bits as f64 / (1u64 << 53) as f64))
}

/// Exact fixed-point Kulisch superaccumulator covering every finite `f64`
/// (bit 0 = 2^-1074, bit 2097 = 2^1023, plus 206 bits of headroom for overflow).
struct ExactSum {
    /// Two's-complement 2304-bit signed integer.
    limbs: [u64; 36],
}

impl ExactSum {
    fn new() -> Self {
        ExactSum { limbs: [0; 36] }
    }

    fn add_f64(&mut self, x: f64) {
        if x == 0.0 {
            return;
        }
        let bits = x.to_bits();
        let neg = (bits >> 63) != 0;
        let raw_exp = ((bits >> 52) & 0x7FF) as i32;
        let frac = bits & ((1u64 << 52) - 1);
        let (sig, bit_pos) = if raw_exp == 0 {
            // Subnormal: frac * 2^-1074
            (frac, 0usize)
        } else {
            // Normal: (2^52 + frac) * 2^(raw_exp - 1023 - 52)
            // bit_pos = raw_exp - 1075 + 1074 = raw_exp - 1
            ((1u64 << 52) | frac, (raw_exp - 1) as usize)
        };
        let word = bit_pos / 64;
        let shift = bit_pos % 64;
        let lo = sig << shift;
        let hi = if shift == 0 { 0 } else { sig >> (64 - shift) };
        if !neg {
            let (s0, c0) = self.limbs[word].overflowing_add(lo);
            self.limbs[word] = s0;
            let (s1, c1) = self.limbs[word + 1].overflowing_add(hi);
            let (s1, c2) = s1.overflowing_add(u64::from(c0));
            self.limbs[word + 1] = s1;
            let mut carry = c1 || c2;
            let mut i = word + 2;
            while carry && i < self.limbs.len() {
                let (s, c) = self.limbs[i].overflowing_add(1);
                self.limbs[i] = s;
                carry = c;
                i += 1;
            }
        } else {
            let (s0, b0) = self.limbs[word].overflowing_sub(lo);
            self.limbs[word] = s0;
            let (s1, b1) = self.limbs[word + 1].overflowing_sub(hi);
            let (s1, b2) = s1.overflowing_sub(u64::from(b0));
            self.limbs[word + 1] = s1;
            let mut borrow = b1 || b2;
            let mut i = word + 2;
            while borrow && i < self.limbs.len() {
                let (s, b) = self.limbs[i].overflowing_sub(1);
                self.limbs[i] = s;
                borrow = b;
                i += 1;
            }
        }
    }

    /// Rounds the exact sum to the nearest `f64` (ties to even).
    fn to_f64(&self) -> f64 {
        let neg = (self.limbs[35] >> 63) != 0;
        let mut mag = self.limbs;
        if neg {
            let mut carry = true;
            for limb in &mut mag {
                let (v, c) = (!*limb).overflowing_add(u64::from(carry));
                *limb = v;
                carry = c;
            }
        }
        // Find highest non-zero limb.
        let Some(top_word) = mag.iter().rposition(|&w| w != 0) else {
            return 0.0;
        };
        let top_bit = 63 - mag[top_word].leading_zeros() as usize;
        let msb = top_word * 64 + top_bit;
        let sign_bit = u64::from(neg) << 63;

        // Subnormal range: msb < 52 (value < 2^-1022).
        if msb < 52 {
            // Exact in f64 subnormals: bottom 52 bits of mag[0].
            return f64::from_bits(sign_bit | mag[0]);
        }

        // Normal range: extract 53-bit significand from [msb-52 ..= msb],
        // round bit at msb-53, sticky bit from [0 .. msb-53).
        let shift = msb - 52;
        let mut sig = extract_bits(&mag, shift, 53);
        let round_bit = bit_at(&mag, shift - 1);
        let sticky = any_bit_below(&mag, shift - 1);
        if round_bit && (sticky || (sig & 1) != 0) {
            sig += 1;
        }
        let mut exp_unbiased = msb as i32 - 1074;
        if sig == (1u64 << 53) {
            sig >>= 1;
            exp_unbiased += 1;
        }
        if exp_unbiased > 1023 {
            return if neg { f64::NEG_INFINITY } else { f64::INFINITY };
        }
        let biased = (exp_unbiased + 1023) as u64;
        f64::from_bits(sign_bit | (biased << 52) | (sig & ((1u64 << 52) - 1)))
    }
}

fn bit_at(mag: &[u64; 36], pos: usize) -> bool {
    (mag[pos / 64] >> (pos % 64)) & 1 != 0
}

fn any_bit_below(mag: &[u64; 36], pos: usize) -> bool {
    let word = pos / 64;
    let rem = pos % 64;
    if rem != 0 && (mag[word] & ((1u64 << rem) - 1)) != 0 {
        return true;
    }
    mag[..word].iter().any(|&w| w != 0)
}

fn extract_bits(mag: &[u64; 36], low_bit: usize, count: usize) -> u64 {
    let word = low_bit / 64;
    let shift = low_bit % 64;
    let mask = (1u64 << count) - 1;
    let mut v = mag[word] >> shift;
    if shift + count > 64 && word + 1 < mag.len() {
        v |= mag[word + 1] << (64 - shift);
    }
    v & mask
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SumState {
    MinusZero,
    Finite,
    PlusInf,
    MinusInf,
    Nan,
}

/// 21.3.2.35 Math.sumPrecise ( items ).
fn math_sum_precise(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let items = args.get(cx, 0);
    if items.is_nullish() {
        return Err(cx.type_error("Math.sumPrecise called on null or undefined"));
    }
    let mut state = SumState::MinusZero;
    let mut acc = ExactSum::new();
    let mut count = 0u64;
    cx.iterate(items, &mut |cx, value| {
        cx.tick()?;
        if count >= 9_007_199_254_740_991 {
            return Err(cx.range_error("Too many elements in Math.sumPrecise"));
        }
        count += 1;
        let Some(n) = value.as_number() else {
            return Err(cx.type_error("Math.sumPrecise requires all elements to be numbers"));
        };
        if state == SumState::Nan {
            return Ok(());
        }
        if n.is_nan() {
            state = SumState::Nan;
        } else if n == f64::INFINITY {
            state = if state == SumState::MinusInf {
                SumState::Nan
            } else {
                SumState::PlusInf
            };
        } else if n == f64::NEG_INFINITY {
            state = if state == SumState::PlusInf {
                SumState::Nan
            } else {
                SumState::MinusInf
            };
        } else if matches!(state, SumState::MinusZero | SumState::Finite) {
            if n == 0.0 && n.is_sign_negative() {
                // Keep MinusZero if we haven't seen anything else.
            } else {
                state = SumState::Finite;
                acc.add_f64(n);
            }
        }
        Ok(())
    })?;
    let result = match state {
        SumState::MinusZero => -0.0,
        SumState::Finite => acc.to_f64(),
        SumState::PlusInf => f64::INFINITY,
        SumState::MinusInf => f64::NEG_INFINITY,
        SumState::Nan => f64::NAN,
    };
    Ok(Value::number(result))
}

static MATH: &[NativeSpec] = &[
    NativeSpec::function("abs", 1, math_abs),
    NativeSpec::function("acos", 1, math_acos),
    NativeSpec::function("acosh", 1, math_acosh),
    NativeSpec::function("asin", 1, math_asin),
    NativeSpec::function("asinh", 1, math_asinh),
    NativeSpec::function("atan", 1, math_atan),
    NativeSpec::function("atan2", 2, math_atan2),
    NativeSpec::function("atanh", 1, math_atanh),
    NativeSpec::function("cbrt", 1, math_cbrt),
    NativeSpec::function("ceil", 1, math_ceil),
    NativeSpec::function("clz32", 1, math_clz32),
    NativeSpec::function("cos", 1, math_cos),
    NativeSpec::function("cosh", 1, math_cosh),
    NativeSpec::function("exp", 1, math_exp),
    NativeSpec::function("expm1", 1, math_expm1),
    NativeSpec::function("floor", 1, math_floor),
    NativeSpec::function("f16round", 1, math_f16round),
    NativeSpec::function("fround", 1, math_fround),
    NativeSpec::function("hypot", 2, math_hypot),
    NativeSpec::function("imul", 2, math_imul),
    NativeSpec::function("log", 1, math_log),
    NativeSpec::function("log10", 1, math_log10),
    NativeSpec::function("log1p", 1, math_log1p),
    NativeSpec::function("log2", 1, math_log2),
    NativeSpec::function("max", 2, math_max),
    NativeSpec::function("min", 2, math_min),
    NativeSpec::function("pow", 2, math_pow),
    NativeSpec::function("random", 0, math_random),
    NativeSpec::function("round", 1, math_round),
    NativeSpec::function("sign", 1, math_sign),
    NativeSpec::function("sin", 1, math_sin),
    NativeSpec::function("sinh", 1, math_sinh),
    NativeSpec::function("sqrt", 1, math_sqrt),
    NativeSpec::function("sumPrecise", 1, math_sum_precise),
    NativeSpec::function("tan", 1, math_tan),
    NativeSpec::function("tanh", 1, math_tanh),
    NativeSpec::function("trunc", 1, math_trunc),
];

pub(super) fn create(cx: &mut Cx<'_>) {
    let math = cx.new_object();
    cx.set_intrinsic(Intrinsic::Math, math);
    let constants = [
        ("E", std::f64::consts::E),
        ("LN10", std::f64::consts::LN_10),
        ("LN2", std::f64::consts::LN_2),
        ("LOG10E", std::f64::consts::LOG10_E),
        ("LOG2E", std::f64::consts::LOG2_E),
        ("PI", std::f64::consts::PI),
        ("SQRT1_2", std::f64::consts::FRAC_1_SQRT_2),
        ("SQRT2", std::f64::consts::SQRT_2),
    ];
    for (name, value) in constants {
        cx.define_value(math, name, Value::number(value), 0);
    }
    cx.define_functions(math, MATH);
    define_tag(cx, math, "Math");
}
