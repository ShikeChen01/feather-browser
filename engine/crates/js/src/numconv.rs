//! Conversions between numbers and strings (ECMA-262), as pure functions.
//!
//! Parsing: [`string_to_number`] (StringToNumber, 7.1.4.1.1), [`parse_float`]
//! (19.2.4) and [`parse_int`] (19.2.5). Formatting:
//! [`number_to_string_radix`] (21.1.3.6), [`to_fixed`] (21.1.3.3),
//! [`to_exponential`] (21.1.3.2) and [`to_precision`] (21.1.3.5). Radix 10
//! without a digit count is [`crate::number_to_string`].
//!
//! Strings arrive as UTF-16 code units, because a JavaScript string may hold
//! lone surrogates; the strings made here are ASCII. The functions take
//! arguments that the caller has already converted (ToString, ToInt32,
//! ToIntegerOrInfinity) and range-checked: throwing the RangeError of a bad
//! radix or digit count is the caller's part. An argument out of range gets
//! a defined result here all the same (see each function), never a panic.
//!
//! Where the results come from:
//!
//! - Decimal text is checked against the JavaScript grammar here and then
//!   converted by the standard library, which rounds correctly whatever the
//!   number of digits.
//! - Integers in a radix that is a power of two are rounded once, to nearest
//!   with ties to even, from all their bits.
//! - `toFixed`, `toExponential` and `toPrecision` round the exact decimal
//!   expansion of the `f64`, made with [`BigUint`]. A tie goes up, as their
//!   "pick the larger n" says.
//! - Two results the specification leaves to the implementation follow V8,
//!   so that they are what Node.js and Chrome print: `parseInt` in a radix
//!   that is neither 10 nor a power of two, once the value passes 2^53
//!   ([`chunked_integer`]), and the fraction digits of `toString(radix)`
//!   ([`number_to_string_radix`]).

#![allow(dead_code)]

/// The largest digit count of `toFixed` and `toExponential` and the largest
/// precision of `toPrecision`.
const MAX_FORMAT_DIGITS: u32 = 100;

/// 2^53: from here on every `f64` is an integer, and not every integer is an
/// `f64`.
const TWO_POW_53: f64 = 9_007_199_254_740_992.0;

const PLUS: u16 = b'+' as u16;
const MINUS: u16 = b'-' as u16;
const DOT: u16 = b'.' as u16;
const ZERO: u16 = b'0' as u16;
const NINE: u16 = b'9' as u16;

/// WhiteSpace or LineTerminator (ECMA-262 12.2 and 12.3): what
/// StringToNumber, `parseFloat`, `parseInt` and `String.prototype.trim`
/// strip.
///
/// The Unicode "Space_Separator" (Zs) code points are all in the Basic
/// Multilingual Plane. U+180E MONGOLIAN VOWEL SEPARATOR left Zs in
/// Unicode 6.3 and is not white space.
pub(crate) fn is_js_whitespace(unit: u16) -> bool {
    matches!(
        unit,
        0x0009..=0x000D // TAB, LF, VT, FF, CR
            | 0x0020 // SP
            | 0x00A0 // NBSP
            | 0x1680 // OGHAM SPACE MARK
            | 0x2000..=0x200A // EN QUAD to HAIR SPACE
            | 0x2028 // LINE SEPARATOR
            | 0x2029 // PARAGRAPH SEPARATOR
            | 0x202F // NARROW NO-BREAK SPACE
            | 0x205F // MEDIUM MATHEMATICAL SPACE
            | 0x3000 // IDEOGRAPHIC SPACE
            | 0xFEFF // ZWNBSP
    )
}

/// StringToNumber (ECMA-262 7.1.4.1.1): the value of a whole string as a
/// StringNumericLiteral, NaN when it is not one.
///
/// White space at both ends is ignored and an empty string is `+0`. The
/// rest is `Infinity` or a decimal literal, either with an optional sign, or
/// an unsigned `0x`, `0o` or `0b` integer. There are no numeric separators,
/// no BigInt suffix and no legacy octal: `"010"` is 10. The result is the
/// `f64` nearest to the exact value of the literal (ties to even), whatever
/// its length.
pub(crate) fn string_to_number(units: &[u16]) -> f64 {
    let text = trim_end(trim_start(units));
    if text.is_empty() {
        return 0.0;
    }
    if let [ZERO, marker, digits @ ..] = text {
        let bits_per_digit = match unit_char(*marker) {
            Some('x' | 'X') => 4,
            Some('o' | 'O') => 3,
            Some('b' | 'B') => 1,
            _ => 0,
        };
        if bits_per_digit != 0 {
            let radix = 1 << bits_per_digit;
            let valid = !digits.is_empty() && digits.iter().all(|&unit| is_digit(unit, radix));
            return if valid {
                power_of_two_radix_integer(digits, bits_per_digit)
            } else {
                f64::NAN
            };
        }
    }
    match decimal_literal_prefix(text) {
        Some((len, value)) if len == text.len() => value,
        _ => f64::NAN,
    }
}

/// The global `parseFloat` (ECMA-262 19.2.4), applied to its argument
/// already converted to a string.
///
/// Skips leading white space and takes the longest prefix that is a
/// StrDecimalLiteral: `Infinity` or a decimal literal, with an optional
/// sign. NaN when there is none. What follows the prefix is ignored, so
/// `"1e+"` is 1 and `"0x10"` is 0.
pub(crate) fn parse_float(units: &[u16]) -> f64 {
    decimal_literal_prefix(trim_start(units)).map_or(f64::NAN, |(_, value)| value)
}

/// The global `parseInt` (ECMA-262 19.2.5), applied to its arguments already
/// converted: the string, and the radix after ToInt32 (0 when it is absent
/// or undefined).
///
/// Skips leading white space, takes a sign, strips `0x` or `0X` when the
/// radix is 0 or 16, and takes the longest run of digits of the radix. NaN
/// when there is no digit or when the radix is neither 0 nor in `2..=36`.
/// `"-0"` is `-0`.
///
/// In radix 10 and in the radixes that are powers of two the result is the
/// `f64` nearest to the integer written (ties to even), which is more than
/// the specification asks of radix 10 past 20 digits. In the other radixes
/// it is exact up to 2^53 and V8's approximation beyond (see
/// [`chunked_integer`]), which the specification allows.
pub(crate) fn parse_int(units: &[u16], radix: i32) -> f64 {
    let mut text = trim_start(units);
    let mut negative = false;
    if let Some((&sign, rest)) = text.split_first()
        && (sign == PLUS || sign == MINUS)
    {
        negative = sign == MINUS;
        text = rest;
    }
    let (mut radix, strip_prefix) = match radix {
        0 => (10, true),
        16 => (16, true),
        2..=36 => (radix.unsigned_abs(), false),
        _ => return f64::NAN,
    };
    if strip_prefix
        && let [ZERO, marker, rest @ ..] = text
        && matches!(unit_char(*marker), Some('x' | 'X'))
    {
        text = rest;
        radix = 16;
    }
    let len = text
        .iter()
        .take_while(|&&unit| is_digit(unit, radix))
        .count();
    let digits = text.get(..len).unwrap_or_default();
    if digits.is_empty() {
        return f64::NAN;
    }
    let magnitude = match radix {
        10 => ascii_text(digits).parse().unwrap_or(f64::NAN),
        2 | 4 | 8 | 16 | 32 => power_of_two_radix_integer(digits, radix.trailing_zeros()),
        _ => chunked_integer(digits, radix),
    };
    if negative { -magnitude } else { magnitude }
}

/// `Number.prototype.toString(radix)` (ECMA-262 21.1.3.6) for a radix in
/// `2..=36`. Radix 10 is exactly [`crate::number_to_string`], and so is any
/// radix out of range (for which the caller throws a RangeError). NaN,
/// the infinities and the zeros (`"0"` for both) print as in radix 10.
///
/// The specification leaves the algorithm of the other radixes to the
/// implementation. Here:
///
/// - A value below 2^53 prints as V8 prints it (`DoubleToRadixCString`):
///   the integer part exactly, then fraction digits until what remains is
///   below half the distance to the next `f64`, the last digit rounded and
///   the carry propagated. So `(0.5).toString(2)` is `"0.1"` and
///   `(0.1).toString(3)` is `"0.0022002200220022002200220022002201"`.
/// - A value from 2^53 on, which is an integer, prints all its digits
///   exactly. V8 does the same in the radixes that are powers of two but
///   approximates in the others, filling the low digits with zeros:
///   `(1e21).toString(36)` is `"5v1j4f4ds79m9s"` here and
///   `"5v1j4f4ds7c000"` in V8, which does not read back as 1e21.
pub(crate) fn number_to_string_radix(value: f64, radix: u32) -> String {
    if radix == 10 || !(2..=36).contains(&radix) || !value.is_finite() || value == 0.0 {
        return crate::number_to_string(value);
    }
    let mut out = String::new();
    if value < 0.0 {
        out.push('-');
    }
    let value = value.abs();
    if value >= TWO_POW_53 {
        let (mantissa, exponent) = decompose(value);
        let mut integer = BigUint::from_u64(mantissa);
        integer.mul_pow(2, exponent.unsigned_abs());
        push_digits(&mut out, &integer.into_digits(radix));
        return out;
    }

    // Below 2^53 the integer part fits `u64` and every step of V8's
    // algorithm on it is exact; the fraction part repeats V8's `f64`
    // operations one for one.
    let floor = value.floor();
    let mut integer = floor as u64;
    let mut fraction = value - floor;
    let scale = f64::from(radix);
    // Half the distance to the next `f64`, and at least the smallest one.
    let next = f64::from_bits(value.to_bits() + 1);
    let mut delta = (0.5 * (next - value)).max(f64::from_bits(1));
    let mut fraction_digits: Vec<u8> = Vec::new();
    if fraction >= delta {
        loop {
            fraction *= scale;
            delta *= scale;
            // `fraction` was below 1, so this is a digit of the radix.
            let digit = (fraction as u32).min(radix - 1);
            fraction_digits.push(digit as u8);
            fraction -= f64::from(digit);
            let round_up = fraction > 0.5 || (fraction == 0.5 && digit & 1 == 1);
            if round_up && fraction + delta > 1.0 {
                // Add one to the last digit; a digit that overflows is
                // dropped and the carry moves left, into the integer part
                // when no fraction digit remains.
                loop {
                    match fraction_digits.pop() {
                        Some(last) if u32::from(last) + 1 < radix => {
                            fraction_digits.push(last + 1);
                            break;
                        }
                        Some(_) => {}
                        None => {
                            integer += 1;
                            break;
                        }
                    }
                }
                break;
            }
            if fraction < delta {
                break;
            }
        }
    }

    let radix = u64::from(radix);
    let mut integer_digits: Vec<u8> = Vec::new();
    loop {
        integer_digits.push((integer % radix) as u8);
        integer /= radix;
        if integer == 0 {
            break;
        }
    }
    integer_digits.reverse();
    push_digits(&mut out, &integer_digits);
    if !fraction_digits.is_empty() {
        out.push('.');
        push_digits(&mut out, &fraction_digits);
    }
    out
}

/// `Number.prototype.toFixed(fractionDigits)` (ECMA-262 21.1.3.3) for
/// `digits` in `0..=100`; a larger count, for which the caller throws a
/// RangeError, is taken as 100.
///
/// The integer `n` for which `n / 10^digits` is nearest to the exact value
/// of the number, the larger `n` on a tie, printed with `digits` digits
/// after the point. So `(1.005).toFixed(2)` is `"1.00"`, the `f64` being
/// below 1.005, while `(2.5).toFixed(0)` is `"3"` and `(-2.5).toFixed(0)` is
/// `"-3"`. A negative number keeps its sign when it rounds to zero
/// (`"-0.00"`), but `-0` has none. NaN, the infinities and the numbers of
/// magnitude 10^21 and more print as [`crate::number_to_string`] prints
/// them.
pub(crate) fn to_fixed(value: f64, digits: u32) -> String {
    if !value.is_finite() || value.abs() >= 1e21 {
        return crate::number_to_string(value);
    }
    let digits = digits.min(MAX_FORMAT_DIGITS);
    let fraction_digits = digits as usize;
    let mut out = String::new();
    if value < 0.0 {
        out.push('-');
    }
    let magnitude = value.abs();
    // The digits of `n`; none when it is zero.
    let n = if magnitude == 0.0 {
        Vec::new()
    } else {
        let exact = ExactDecimal::new(magnitude);
        // `n` keeps the digits before the point and `digits` after it. A
        // negative count means the value is below a tenth of the last
        // place, and rounds to zero.
        match usize::try_from(i64::from(exact.point) + i64::from(digits)) {
            Ok(keep) => round_half_up(&exact.digits, keep),
            Err(_) => Vec::new(),
        }
    };
    // At least one digit before the point.
    let padding = (fraction_digits + 1).saturating_sub(n.len());
    let padded: Vec<u8> = std::iter::repeat_n(0, padding).chain(n).collect();
    let (before, after) = padded.split_at(padded.len() - fraction_digits);
    push_digits(&mut out, before);
    if !after.is_empty() {
        out.push('.');
        push_digits(&mut out, after);
    }
    out
}

/// `Number.prototype.toExponential(fractionDigits)` (ECMA-262 21.1.3.2):
/// one digit, `digits` more after the point, and the decimal exponent, as
/// `d.ddde+x` or `de-x`. `digits` is in `0..=100`; a larger count, for which
/// the caller throws a RangeError, is taken as 100.
///
/// With `Some(digits)` the exact value of the number is rounded to nearest,
/// the larger on a tie: `(25).toExponential(0)` is `"3e+1"`. With `None`
/// (the argument is undefined) the digits are as many as necessary: the
/// shortest that identify the number ([`shortest_digits`]). NaN is `"NaN"`
/// and the infinities are `"Infinity"` and `"-Infinity"`.
pub(crate) fn to_exponential(value: f64, digits: Option<u32>) -> String {
    if !value.is_finite() {
        return crate::number_to_string(value);
    }
    let mut out = String::new();
    if value < 0.0 {
        out.push('-');
    }
    let (mantissa, exponent) = match digits {
        Some(count) => significant_digits(value.abs(), count.min(MAX_FORMAT_DIGITS) as usize + 1),
        None => shortest_digits(value.abs()),
    };
    push_scientific(&mut out, &mantissa, exponent);
    out
}

/// `Number.prototype.toPrecision(precision)` (ECMA-262 21.1.3.5) for a
/// `precision` in `1..=100`; one out of range, for which the caller throws a
/// RangeError, is taken as the nearest bound. An undefined precision is not
/// for this function: the result is then [`crate::number_to_string`].
///
/// `precision` significant digits of the exact value of the number, rounded
/// to nearest and the larger on a tie, in exponential form when the
/// exponent `e` of the first digit has `e < -6` or `e >= precision` and in
/// fixed form otherwise. NaN is `"NaN"` and the infinities are `"Infinity"`
/// and `"-Infinity"`.
pub(crate) fn to_precision(value: f64, precision: u32) -> String {
    if !value.is_finite() {
        return crate::number_to_string(value);
    }
    let precision = precision.clamp(1, MAX_FORMAT_DIGITS) as usize;
    let mut out = String::new();
    if value < 0.0 {
        out.push('-');
    }
    let (digits, exponent) = significant_digits(value.abs(), precision);
    match usize::try_from(exponent) {
        Ok(exponent) if exponent < precision => {
            let (before, after) = digits.split_at(exponent + 1);
            push_digits(&mut out, before);
            if !after.is_empty() {
                out.push('.');
                push_digits(&mut out, after);
            }
        }
        Err(_) if exponent >= -6 => {
            out.push_str("0.");
            out.extend(std::iter::repeat_n(
                '0',
                exponent.unsigned_abs() as usize - 1,
            ));
            push_digits(&mut out, &digits);
        }
        _ => push_scientific(&mut out, &digits, exponent),
    }
    out
}

/// `units` without the white space at its start.
fn trim_start(units: &[u16]) -> &[u16] {
    let leading = units
        .iter()
        .take_while(|&&unit| is_js_whitespace(unit))
        .count();
    units.get(leading..).unwrap_or_default()
}

/// `units` without the white space at its end.
fn trim_end(units: &[u16]) -> &[u16] {
    let trailing = units
        .iter()
        .rev()
        .take_while(|&&unit| is_js_whitespace(unit))
        .count();
    units.get(..units.len() - trailing).unwrap_or_default()
}

/// The character of a code unit; none for a surrogate.
fn unit_char(unit: u16) -> Option<char> {
    char::from_u32(u32::from(unit))
}

/// The value of `unit` as a digit: `0-9`, then `a-z` or `A-Z` for 10 to 35.
fn digit_value(unit: u16) -> Option<u32> {
    unit_char(unit)?.to_digit(36)
}

/// Whether `unit` is a digit of `radix`.
fn is_digit(unit: u16, radix: u32) -> bool {
    digit_value(unit).is_some_and(|digit| digit < radix)
}

/// How many decimal digits `units` starts with.
fn count_decimal_digits(units: &[u16]) -> usize {
    units
        .iter()
        .take_while(|&&unit| (ZERO..=NINE).contains(&unit))
        .count()
}

/// Whether `units` starts with the code units of `prefix`, which is ASCII.
fn starts_with_ascii(units: &[u16], prefix: &str) -> bool {
    units.len() >= prefix.len()
        && units
            .iter()
            .zip(prefix.bytes())
            .all(|(&unit, byte)| unit == u16::from(byte))
}

/// Code units that were matched as ASCII, as text.
fn ascii_text(units: &[u16]) -> String {
    units
        .iter()
        .filter_map(|&unit| u8::try_from(unit).ok())
        .map(char::from)
        .collect()
}

/// The longest prefix of `units` that is a StrDecimalLiteral (ECMA-262
/// 7.1.4.1): its length in code units and its value. `None` when no prefix
/// is one.
///
/// ```text
/// StrDecimalLiteral         ::: [+-]? StrUnsignedDecimalLiteral
/// StrUnsignedDecimalLiteral ::: Infinity
///                             | DecimalDigits . DecimalDigits? ExponentPart?
///                             | . DecimalDigits ExponentPart?
///                             | DecimalDigits ExponentPart?
/// ExponentPart              ::: [eE] [+-]? DecimalDigits
/// ```
///
/// The standard library's parser gets only text that matched this grammar,
/// so none of its own spellings (`inf`, `infinity`, `nan`) passes. It rounds
/// correctly for any number of digits and takes any exponent.
fn decimal_literal_prefix(units: &[u16]) -> Option<(usize, f64)> {
    let (negative, sign_len) = match units.first() {
        Some(&MINUS) => (true, 1),
        Some(&PLUS) => (false, 1),
        _ => (false, 0),
    };
    let body = units.get(sign_len..).unwrap_or_default();
    if starts_with_ascii(body, "Infinity") {
        let value = if negative {
            f64::NEG_INFINITY
        } else {
            f64::INFINITY
        };
        return Some((sign_len + "Infinity".len(), value));
    }

    let integer_digits = count_decimal_digits(body);
    let mut len = integer_digits;
    let mut fraction_digits = 0;
    if body.get(len) == Some(&DOT) {
        fraction_digits = count_decimal_digits(body.get(len + 1..).unwrap_or_default());
        if integer_digits + fraction_digits > 0 {
            len += 1 + fraction_digits;
        }
    }
    if integer_digits + fraction_digits == 0 {
        return None;
    }
    // An `e` that no digit follows is not part of the literal.
    if matches!(body.get(len).copied().and_then(unit_char), Some('e' | 'E')) {
        let mut digits_start = len + 1;
        if matches!(body.get(digits_start), Some(&PLUS | &MINUS)) {
            digits_start += 1;
        }
        let exponent_digits = count_decimal_digits(body.get(digits_start..).unwrap_or_default());
        if exponent_digits > 0 {
            len = digits_start + exponent_digits;
        }
    }

    let len = sign_len + len;
    let text = ascii_text(units.get(..len).unwrap_or_default());
    Some((len, text.parse().unwrap_or(f64::NAN)))
}

/// The integer that `digits` writes in radix `2^bits_per_digit`, as the
/// nearest `f64` with ties to even. Every unit must be a digit of the radix.
///
/// Adding the digits up in an `f64` would round at every step past 2^53,
/// and rounding twice can give another result than rounding once. So this
/// keeps the leading 64 bits, remembers whether any bit after them is set,
/// and rounds once.
fn power_of_two_radix_integer(digits: &[u16], bits_per_digit: u32) -> f64 {
    let mut leading: u64 = 0;
    // The bits after `leading`: how many, and whether one of them is set.
    let mut dropped: u32 = 0;
    let mut sticky = false;
    for &unit in digits {
        let digit = digit_value(unit).unwrap_or(0);
        for position in (0..bits_per_digit).rev() {
            let bit = u64::from((digit >> position) & 1);
            if leading >> 63 == 0 {
                leading = (leading << 1) | bit;
            } else {
                dropped = dropped.saturating_add(1);
                sticky |= bit == 1;
            }
        }
    }

    let width = u64::BITS - leading.leading_zeros();
    if width <= f64::MANTISSA_DIGITS {
        // Nothing was dropped either: bits are dropped only once `leading`
        // is 64 bits wide.
        return leading as f64;
    }
    let shift = width - f64::MANTISSA_DIGITS;
    let mut mantissa = leading >> shift;
    let remainder = leading & ((1 << shift) - 1);
    let half = 1 << (shift - 1);
    if remainder > half || (remainder == half && (sticky || mantissa & 1 == 1)) {
        mantissa += 1;
    }
    // `mantissa` is at most 2^53, so it converts exactly, and multiplying by
    // a power of two is exact or overflows to infinity, as the value does.
    let exponent = shift.saturating_add(dropped);
    if exponent > 1023 {
        return f64::INFINITY;
    }
    mantissa as f64 * f64::from_bits(u64::from(1023 + exponent) << 52)
}

/// The integer that `digits` writes in `radix`, the way V8 computes it for
/// the radixes that are neither 10 nor powers of two (`HandleGenericCase`
/// of its `NumberParseIntHelper`): the digits after the leading zeros are
/// taken in the longest runs whose weight stays within 32 bits, and each
/// run is added to the result with one multiplication and one addition in
/// `f64`.
///
/// The result is exact up to 2^53. Beyond, it may differ from the nearest
/// `f64` in the last places, which ECMA-262 allows for these radixes
/// (19.2.5 step 14); following V8 run for run gives the same `f64` as
/// Node.js and Chrome. Every unit must be a digit of the radix, which is in
/// `2..=36`.
fn chunked_integer(digits: &[u16], radix: u32) -> f64 {
    /// The largest weight that can take one more digit of any radix and
    /// stay within 32 bits.
    const MAX_WEIGHT: u32 = u32::MAX / 36;

    let mut value = 0.0;
    let mut run: u32 = 0;
    let mut weight: u32 = 1;
    for &unit in digits.iter().skip_while(|&&unit| unit == ZERO) {
        if weight.saturating_mul(radix) > MAX_WEIGHT {
            value = value * f64::from(weight) + f64::from(run);
            run = 0;
            weight = 1;
        }
        // `run < weight <= MAX_WEIGHT / radix` here, so neither overflows.
        run = run * radix + digit_value(unit).unwrap_or(0);
        weight *= radix;
    }
    value * f64::from(weight) + f64::from(run)
}

/// Splits a positive finite `value` into an odd mantissa and an exponent
/// with `value = mantissa × 2^exponent` exactly.
fn decompose(value: f64) -> (u64, i32) {
    let bits = value.to_bits();
    let fraction = bits & ((1 << 52) - 1);
    let biased = ((bits >> 52) & 0x7FF) as i32;
    let (mantissa, exponent) = if biased == 0 {
        (fraction, -1074)
    } else {
        (fraction | (1 << 52), biased - 1075)
    };
    // At most 63 for a mantissa that is zero, which the callers exclude.
    let even_bits = mantissa.trailing_zeros().min(63);
    (mantissa >> even_bits, exponent + even_bits as i32)
}

/// Appends digits, each below 36, as `0-9a-z`.
fn push_digits(out: &mut String, digits: &[u8]) {
    out.extend(
        digits
            .iter()
            .map(|&digit| char::from_digit(u32::from(digit), 36).unwrap_or('0')),
    );
}

/// Appends decimal digits in exponential form, `d.ddde+x` or `de-x`, where
/// `exponent` is the decimal exponent of the first digit.
fn push_scientific(out: &mut String, digits: &[u8], exponent: i32) {
    let (first, rest) = digits.split_at(digits.len().min(1));
    push_digits(out, first);
    if !rest.is_empty() {
        out.push('.');
        push_digits(out, rest);
    }
    out.push('e');
    out.push(if exponent < 0 { '-' } else { '+' });
    out.push_str(&exponent.unsigned_abs().to_string());
}

/// The fewest decimal digits that identify the magnitude of `value`, which
/// is finite, and the decimal exponent of the first one: the `s` and `n - 1`
/// of Number::toString (ECMA-262 6.1.6.1.20). The digits are values, not
/// characters; the first is not zero and neither is the last, except that
/// zero is one `0` with exponent 0 (and so is a `value` that is not
/// finite).
///
/// When several digit strings of that length identify the number, this is
/// the one nearest to its exact value, and the even one of two equally
/// near, as the note of 6.1.6.1.20 recommends and as V8 does. The standard
/// library, which supplies the digits, takes the upper one of two equally
/// near; [`even_on_tie`] corrects that.
pub(crate) fn shortest_digits(value: f64) -> (Vec<u8>, i32) {
    let value = value.abs();
    if !value.is_finite() {
        return (vec![0], 0);
    }
    let scientific = format!("{value:e}");
    let (mantissa, exponent) = scientific
        .split_once('e')
        .unwrap_or((scientific.as_str(), "0"));
    let digits: Vec<u8> = mantissa
        .bytes()
        .filter(u8::is_ascii_digit)
        .map(|byte| byte - b'0')
        .collect();
    let exponent = exponent.parse().unwrap_or(0);
    match even_on_tie(value, &digits) {
        Some(even) => (even, exponent),
        None => (digits, exponent),
    }
}

/// The replacement for `digits`, the shortest digits of `value` according
/// to the standard library, when the exact value lies halfway between two
/// digit strings of that length and the one with the even last digit is
/// the other one and identifies `value` too. `None` when `digits` stands.
/// `value` is finite and not negative.
fn even_on_tie(value: f64, digits: &[u8]) -> Option<Vec<u8>> {
    if value == 0.0 {
        return None;
    }
    // A tie needs an exact expansion one digit longer than the shortest
    // digits, so of 18 digits at most, whose two neighbours with one digit
    // less are near enough to identify the number. Write the number as
    // m × 2^e with m odd. An integer (e >= 0) has no such neighbours: if its
    // last digit before the zeros is a 5, they are 5 × 10^e away, and the
    // next number is 2^e away or less. And for e < 0 the expansion has at
    // least the digits of 5^-e, which are 19 for 5^26. Most numbers stop
    // here, all integers among them.
    let (_, binary_exponent) = decompose(value);
    if !(-25..0).contains(&binary_exponent) {
        return None;
    }
    let exact = ExactDecimal::new(value);
    let (&last, lower) = exact.digits.split_last()?;
    if last != 5 || lower.len() != digits.len() {
        return None;
    }
    let even = if lower.last()? % 2 == 0 {
        lower.to_vec()
    } else {
        round_half_up(&exact.digits, lower.len())
    };
    if even == digits || even.len() != digits.len() {
        return None;
    }
    // The even neighbour may lie outside the interval that rounds to
    // `value`, which is narrower below a power of two than above it.
    let mut text = String::from("0.");
    push_digits(&mut text, &even);
    text.push('e');
    text.push_str(&exact.point.to_string());
    (text.parse::<f64>().ok()? == value).then_some(even)
}

/// `count` decimal digits of `value`, which is finite and not negative, and
/// the decimal exponent of the first one: the exact value rounded to
/// `count` significant digits, to nearest and up on a tie. Zero is `count`
/// zeros with exponent 0.
fn significant_digits(value: f64, count: usize) -> (Vec<u8>, i32) {
    if value == 0.0 {
        return (vec![0; count], 0);
    }
    let exact = ExactDecimal::new(value);
    let mut digits = round_half_up(&exact.digits, count);
    if digits.len() > count {
        // 99…9 became 100…0: the first digit moved up one place.
        digits.pop();
        (digits, exact.point)
    } else {
        (digits, exact.point - 1)
    }
}

/// The integer nearest to `0.d₁d₂d₃… × 10^keep`, where the `dᵢ` are
/// `digits`, and the larger one on a tie. The result has `keep` digits, or
/// one more when the rounding carries out of the first; like `digits`, it
/// starts with a zero only if `digits` does.
fn round_half_up(digits: &[u8], keep: usize) -> Vec<u8> {
    let mut kept: Vec<u8> = (0..keep)
        .map(|index| digits.get(index).copied().unwrap_or(0))
        .collect();
    // The digits are exact and finite, so the rest is at least a half
    // exactly when its first digit is at least 5.
    if digits.get(keep).is_some_and(|&next| next >= 5) {
        let mut carry = true;
        for digit in kept.iter_mut().rev() {
            if *digit == 9 {
                *digit = 0;
            } else {
                *digit += 1;
                carry = false;
                break;
            }
        }
        if carry {
            kept.insert(0, 1);
        }
    }
    kept
}

/// The exact value of a positive finite `f64` in decimal: the value is
/// `0.d₁d₂…dₙ × 10^point`, where the `dᵢ` are `digits`, and neither `d₁` nor
/// `dₙ` is zero.
///
/// Every `f64` has a finite decimal expansion, of at most 767 significant
/// digits (the largest subnormal).
struct ExactDecimal {
    digits: Vec<u8>,
    point: i32,
}

impl ExactDecimal {
    /// `value` must be finite and positive.
    fn new(value: f64) -> Self {
        let (mantissa, exponent) = decompose(value);
        let mut integer = BigUint::from_u64(mantissa);
        // mantissa × 2^e is an integer for e >= 0. Otherwise it is
        // mantissa × 5^-e / 10^-e: an integer with the point moved.
        let scale = if exponent >= 0 {
            integer.mul_pow(2, exponent.unsigned_abs());
            0
        } else {
            integer.mul_pow(5, exponent.unsigned_abs());
            -exponent
        };
        let mut digits = integer.into_digits(10);
        let point = i32::try_from(digits.len()).unwrap_or(i32::MAX) - scale;
        while digits.last() == Some(&0) {
            digits.pop();
        }
        ExactDecimal { digits, point }
    }
}

/// A non-negative integer of any size, for the exact digits of an `f64`:
/// base 2^32 limbs, least significant first, without leading zero limbs.
/// Simple rather than fast; the largest value here is below 2^2600.
struct BigUint {
    limbs: Vec<u32>,
}

impl BigUint {
    fn from_u64(value: u64) -> Self {
        let mut integer = BigUint {
            limbs: vec![value as u32, (value >> 32) as u32],
        };
        integer.normalize();
        integer
    }

    fn is_zero(&self) -> bool {
        self.limbs.is_empty()
    }

    /// Drops the leading zero limbs.
    fn normalize(&mut self) {
        while self.limbs.last() == Some(&0) {
            self.limbs.pop();
        }
    }

    /// Multiplies by `factor`.
    fn mul_small(&mut self, factor: u32) {
        let mut carry: u64 = 0;
        for limb in &mut self.limbs {
            // At most (2^32 - 1)^2 + 2^32 - 1, which fits.
            let product = u64::from(*limb) * u64::from(factor) + carry;
            *limb = product as u32;
            carry = product >> 32;
        }
        if carry != 0 {
            self.limbs.push(carry as u32);
        }
        self.normalize();
    }

    /// Divides by `divisor`, which must not be zero, and returns the
    /// remainder.
    fn div_rem_small(&mut self, divisor: u32) -> u32 {
        let divisor = u64::from(divisor.max(1));
        let mut remainder: u64 = 0;
        for limb in self.limbs.iter_mut().rev() {
            // `remainder < divisor <= 2^32 - 1`, so this fits and the
            // quotient is below 2^32.
            let dividend = (remainder << 32) | u64::from(*limb);
            *limb = (dividend / divisor) as u32;
            remainder = dividend % divisor;
        }
        self.normalize();
        remainder as u32
    }

    /// Multiplies by `base^exponent`; `base` is at least 2.
    fn mul_pow(&mut self, base: u32, mut exponent: u32) {
        let (power, count) = largest_power(base);
        while exponent >= count {
            self.mul_small(power);
            exponent -= count;
        }
        for _ in 0..exponent {
            self.mul_small(base);
        }
    }

    /// The digits of the integer in `radix` (at least 2, at most 256), most
    /// significant first; none for zero.
    fn into_digits(mut self, radix: u32) -> Vec<u8> {
        let radix = radix.clamp(2, 256);
        // Divide by the largest power of the radix that fits a limb, and
        // split each remainder into that many digits.
        let (power, count) = largest_power(radix);
        let mut digits = Vec::new();
        while !self.is_zero() {
            let mut remainder = self.div_rem_small(power);
            if self.is_zero() {
                // The leading group has no zeros in front.
                while remainder != 0 {
                    digits.push((remainder % radix) as u8);
                    remainder /= radix;
                }
            } else {
                for _ in 0..count {
                    digits.push((remainder % radix) as u8);
                    remainder /= radix;
                }
            }
        }
        digits.reverse();
        digits
    }
}

/// The largest power of `base` (at least 2) that fits `u32`, and its
/// exponent.
fn largest_power(base: u32) -> (u32, u32) {
    let base = base.max(2);
    let mut power = base;
    let mut exponent = 1;
    while let Some(next) = power.checked_mul(base) {
        power = next;
        exponent += 1;
    }
    (power, exponent)
}

#[cfg(test)]
mod tests {
    use super::*;

    const MAX: f64 = f64::MAX;
    const MIN_SUBNORMAL: f64 = 5e-324;

    fn units(text: &str) -> Vec<u16> {
        text.encode_utf16().collect()
    }

    /// The same number: the same bits (so `-0` is not `+0`), or NaN both.
    fn same(left: f64, right: f64) -> bool {
        left.to_bits() == right.to_bits() || (left.is_nan() && right.is_nan())
    }

    #[track_caller]
    fn assert_same(actual: f64, expected: f64, what: &str) {
        assert!(
            same(actual, expected),
            "{what}: got {actual:?}, expected {expected:?}"
        );
    }

    fn number(text: &str) -> f64 {
        string_to_number(&units(text))
    }

    fn float(text: &str) -> f64 {
        parse_float(&units(text))
    }

    fn int(text: &str, radix: i32) -> f64 {
        parse_int(&units(text), radix)
    }

    /// 2^exponent, for an exponent in `-1022..=1023`.
    fn pow2(exponent: i32) -> f64 {
        f64::from_bits(u64::from((1023 + exponent).unsigned_abs()) << 52)
    }

    /// xorshift64*: the pseudo-random numbers of the sweeping tests.
    struct Random(u64);

    impl Random {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 >> 12;
            self.0 ^= self.0 << 25;
            self.0 ^= self.0 >> 27;
            self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
        }

        fn below(&mut self, bound: u64) -> u64 {
            self.next() % bound
        }

        /// A finite `f64` from random bits: every exponent is as likely as
        /// any other.
        fn finite(&mut self) -> f64 {
            loop {
                let value = f64::from_bits(self.next());
                if value.is_finite() {
                    return value;
                }
            }
        }
    }

    // ----- White space -----

    #[test]
    fn white_space_is_the_specified_set_and_nothing_else() {
        // WhiteSpace and LineTerminator of ECMA-262: what `/\s/` matches in
        // Node.js, code unit by code unit.
        let expected: [u16; 25] = [
            0x0009, 0x000A, 0x000B, 0x000C, 0x000D, 0x0020, 0x00A0, 0x1680, 0x2000, 0x2001, 0x2002,
            0x2003, 0x2004, 0x2005, 0x2006, 0x2007, 0x2008, 0x2009, 0x200A, 0x2028, 0x2029, 0x202F,
            0x205F, 0x3000, 0xFEFF,
        ];
        for unit in 0..=u16::MAX {
            assert_eq!(
                is_js_whitespace(unit),
                expected.contains(&unit),
                "U+{unit:04X}"
            );
        }
        // Lookalikes that are not white space.
        for unit in [
            0x0000, 0x0008, 0x001C, 0x001F, 0x0085, 0x180E, 0x200B, 0x200C, 0x200D, 0x2060, 0xFFFE,
        ] {
            assert!(!is_js_whitespace(unit), "U+{unit:04X}");
        }
    }

    #[test]
    fn every_white_space_unit_is_trimmed_by_the_parsers() {
        for unit in 0..=u16::MAX {
            let padded = [unit, unit, u16::from(b'7'), unit];
            let leading = [unit, u16::from(b'7')];
            if is_js_whitespace(unit) {
                assert_same(string_to_number(&padded), 7.0, "string_to_number");
                assert_same(parse_float(&padded), 7.0, "parse_float");
                assert_same(parse_int(&padded, 10), 7.0, "parse_int");
                assert_same(string_to_number(&[unit]), 0.0, "string_to_number");
                assert!(parse_float(&[unit]).is_nan());
                assert!(parse_int(&[unit], 0).is_nan());
            } else if !(u16::from(b'0')..=u16::from(b'9')).contains(&unit) {
                assert!(string_to_number(&padded).is_nan(), "U+{unit:04X}");
                assert!(string_to_number(&[unit]).is_nan(), "U+{unit:04X}");
                // A sign or a point may come before the digit.
                if !matches!(unit, PLUS | MINUS | DOT) {
                    assert!(parse_float(&leading).is_nan(), "U+{unit:04X}");
                }
                if !matches!(unit, PLUS | MINUS) {
                    assert!(parse_int(&leading, 10).is_nan(), "U+{unit:04X}");
                }
            }
        }
        // Only the start is trimmed by parseFloat and parseInt, but what
        // follows the number is ignored anyway.
        assert_same(float("\u{feff}\u{3000} 1.5\u{2029}"), 1.5, "parse_float");
        assert_same(int("\u{a0}\n12\t", 0), 12.0, "parse_int");
        // White space inside is not trimmed.
        assert!(number("1 2").is_nan());
        assert!(number("- 1").is_nan());
        assert!(number("1e 2").is_nan());
        assert_same(float("1 2"), 1.0, "parse_float");
        assert!(float("- 1").is_nan());
        assert!(int("- 1", 0).is_nan());
    }

    // ----- StringToNumber -----

    #[test]
    fn string_to_number_special_cases() {
        assert_same(number(""), 0.0, "empty");
        assert_same(number(" \t\r\n"), 0.0, "white space only");
        assert_same(number("-0"), -0.0, "-0");
        assert_same(number("+0"), 0.0, "+0");
        assert_same(number("-0.0e-0"), -0.0, "-0.0e-0");
        assert_same(number("Infinity"), f64::INFINITY, "Infinity");
        assert_same(number("+Infinity"), f64::INFINITY, "+Infinity");
        assert_same(number("-Infinity"), f64::NEG_INFINITY, "-Infinity");
        assert_same(number(".5"), 0.5, ".5");
        assert_same(number("5."), 5.0, "5.");
        assert_same(number("1e3"), 1000.0, "1e3");
        assert_same(number("1E-3"), 0.001, "1E-3");
        assert_same(number("010"), 10.0, "no legacy octal");
        assert_same(number("0x1F"), 31.0, "hex");
        assert_same(number("0o17"), 15.0, "octal");
        assert_same(number("0B101"), 5.0, "binary");
        // The spellings of Rust's parser and of JavaScript source text that
        // StringToNumber does not have.
        for text in [
            "inf",
            "+inf",
            "-inf",
            "infinity",
            "INFINITY",
            "nan",
            "NaN",
            "+NaN",
            "1_0",
            "1_000.5",
            "0x1_0",
            "1n",
            "0n",
            "0x10n",
            "1f64",
            "1e",
            "1e+",
            "e1",
            ".",
            "+",
            "-",
            "+.",
            ".e1",
            "++1",
            "+-1",
            "0x",
            "0b",
            "0o",
            "+0x10",
            "-0x10",
            "0x1.8",
            "0xg",
            "0b2",
            "0o8",
            "0b1e1",
            "1,5",
            "Infinit",
            "Infinityy",
            "Infinity1",
            "\u{180e}1",
            "1\u{0}",
            "\u{ff11}",
        ] {
            assert!(number(text).is_nan(), "{text:?}");
        }
        // Lone surrogates and other units outside ASCII.
        assert!(string_to_number(&[0xD800]).is_nan());
        assert!(string_to_number(&[0x31, 0xDC00]).is_nan());
        assert!(string_to_number(&[0xDFFF, 0x31]).is_nan());
        assert!(string_to_number(&[0x30, 0x78, 0xD800]).is_nan());
        // U+0130 and U+017F lowercase or fold to ASCII letters; not here.
        assert!(string_to_number(&[0x0130, 0x6E, 0x66, 0x69, 0x6E, 0x69, 0x74, 0x79]).is_nan());
    }

    #[test]
    fn string_to_number_rounds_decimal_literals_correctly() {
        assert_same(number("0.1"), 0.1, "0.1");
        assert_same(number("0.30000000000000004"), 0.1 + 0.2, "0.1 + 0.2");
        assert_same(number("5e-324"), MIN_SUBNORMAL, "smallest subnormal");
        assert_same(number("1.7976931348623157e308"), MAX, "largest finite");
        assert_same(number("9007199254740992"), TWO_POW_53, "2^53");
        // 2^53 + 1 is a tie and goes to the even mantissa; anything above
        // it, however far down the digits, goes up.
        assert_same(number("9007199254740993"), TWO_POW_53, "2^53 + 1");
        assert_same(
            number("9007199254740993.00000000000000000000000000000000000000001"),
            TWO_POW_53 + 2.0,
            "just above 2^53 + 1",
        );
        assert_same(
            number("9007199254740992.99999999999999999999999999999999999999999"),
            TWO_POW_53,
            "just below 2^53 + 1",
        );
        assert_same(number("9007199254740995"), TWO_POW_53 + 4.0, "2^53 + 3");
        // Half the smallest subnormal is a tie with zero; its first digits
        // are 2.4703282292062327208…e-324.
        assert_same(number("2.4703282292062327e-324"), 0.0, "below half");
        assert_same(
            number("2.4703282292062328e-324"),
            MIN_SUBNORMAL,
            "above half",
        );
        assert_same(number("-2.4703282292062327e-324"), -0.0, "below half");
        // Halfway between the largest finite number and 2^1024:
        // 1.797693134862315807937…e308.
        assert_same(number("1.797693134862315807e308"), MAX, "below overflow");
        assert_same(
            number("1.797693134862315808e308"),
            f64::INFINITY,
            "overflow",
        );
        assert_same(number("-1e309"), f64::NEG_INFINITY, "-1e309");
        assert_same(number("1e-400"), 0.0, "underflow");
        assert_same(number("-1e-400"), -0.0, "negative underflow");
        // Many digits: the value is what counts, not the length.
        let one = format!("0.{}", "9".repeat(400));
        assert_same(number(&one), 1.0, "0.999…");
        let tenth = format!("0.1{}", "0".repeat(400));
        assert_same(number(&tenth), 0.1, "0.1000…");
        let shifted = format!("{}.0e-400", "1".repeat(401));
        assert_same(number(&shifted), 1.1111111111111112, "1.111…");
    }

    #[test]
    fn string_to_number_rounds_prefixed_integers_as_the_exact_integer() {
        // 2^53 and its neighbours: odd integers above 2^53 are ties.
        assert_same(number("0x1fffffffffffff"), TWO_POW_53 - 1.0, "2^53 - 1");
        assert_same(number("0x20000000000000"), TWO_POW_53, "2^53");
        assert_same(number("0x20000000000001"), TWO_POW_53, "2^53 + 1");
        assert_same(number("0x20000000000002"), TWO_POW_53 + 2.0, "2^53 + 2");
        assert_same(number("0x20000000000003"), TWO_POW_53 + 4.0, "2^53 + 3");
        assert_same(number("0x20000000000005"), TWO_POW_53 + 4.0, "2^53 + 5");
        // 2^57 + 8 and 2^57 + 24 are ties too, 2^57 + 9 is above one.
        assert_same(number("0x200000000000008"), pow2(57), "tie, even below");
        assert_same(
            number("0x200000000000018"),
            pow2(57) + 32.0,
            "tie, even above",
        );
        assert_same(
            number("0x200000000000009"),
            pow2(57) + 16.0,
            "above the tie",
        );
        // Adding digit by digit in an `f64` rounds twice here and gives
        // 2^61: 0x200000000000008 becomes 2^57, which the last digit cannot
        // move. The integer, 2^61 + 129, is above the tie at 2^61 + 128.
        assert_same(
            number("0x2000000000000081"),
            pow2(61) + 256.0,
            "rounded once",
        );
        // 53 bits, then a tie or not by a digit 22 places further.
        let tie = format!("0x1{}8{}", "0".repeat(13), "0".repeat(22));
        assert_same(number(&tie), pow2(144), "the tie itself");
        let above = format!("0x1{}8{}1", "0".repeat(13), "0".repeat(21));
        assert_same(number(&above), pow2(144) + pow2(92), "above the tie");
        let below = format!("0x1{}7{}", "0".repeat(13), "f".repeat(22));
        assert_same(number(&below), pow2(144), "below the tie");
        let odd = format!("0x1{}18{}", "0".repeat(12), "0".repeat(22));
        assert_same(number(&odd), pow2(144) + pow2(93), "a tie, odd below");
        // The same in octal and binary.
        assert_same(number("0o400000000000000001"), TWO_POW_53, "octal tie");
        assert_same(
            number("0o400000000000000003"),
            TWO_POW_53 + 4.0,
            "octal tie, odd",
        );
        let binary = format!("0b1{}1", "0".repeat(52));
        assert_same(number(&binary), TWO_POW_53, "binary tie");
        let binary = format!("0b1{}11", "0".repeat(51));
        assert_same(number(&binary), TWO_POW_53 + 4.0, "binary tie, odd");
        let ones = format!("0b{}", "1".repeat(53));
        assert_same(number(&ones), TWO_POW_53 - 1.0, "53 ones");
        let ones = format!("0b{}", "1".repeat(54));
        assert_same(number(&ones), pow2(54), "54 ones");

        // The largest finite number is (2^53 - 1) × 2^971; 16^242 is 2^968.
        let max = format!("0xfffffffffffff8{}", "0".repeat(242));
        assert_same(number(&max), MAX, "largest finite");
        let below = format!("0xfffffffffffffb{}", "f".repeat(242));
        assert_same(number(&below), MAX, "below the overflow tie");
        let tie = format!("0xfffffffffffffc{}", "0".repeat(242));
        assert_same(number(&tie), f64::INFINITY, "the overflow tie");
        let power = format!("0x1{}", "0".repeat(255));
        assert_same(number(&power), pow2(1020), "2^1020");
        let power = format!("0x1{}", "0".repeat(256));
        assert_same(number(&power), f64::INFINITY, "2^1024");
        let long = format!("0x{}", "f".repeat(5000));
        assert_same(number(&long), f64::INFINITY, "5000 digits");
        let zeros = format!("0x{}1f", "0".repeat(5000));
        assert_same(number(&zeros), 31.0, "leading zeros");
        assert_same(number("0x0"), 0.0, "zero");
        assert_same(number("0b0000"), 0.0, "zero");
    }

    // ----- parseFloat -----

    #[test]
    fn parse_float_special_cases() {
        assert_same(float("-0"), -0.0, "-0");
        assert_same(float("1e"), 1.0, "1e");
        assert_same(float("1e+"), 1.0, "1e+");
        assert_same(float(".5x"), 0.5, ".5x");
        assert_same(float("0x10"), 0.0, "0x10");
        assert_same(float("Infinity"), f64::INFINITY, "Infinity");
        assert_same(float("+Infinity"), f64::INFINITY, "+Infinity");
        assert_same(float("-Infinity"), f64::NEG_INFINITY, "-Infinity");
        assert_same(float("-Infinityx"), f64::NEG_INFINITY, "-Infinityx");
        assert_same(float("  \n 2.75abc"), 2.75, "leading white space");
        assert_same(float("5."), 5.0, "5.");
        assert_same(float("5.."), 5.0, "5..");
        assert_same(float("1.e2"), 100.0, "1.e2");
        assert_same(float("-.5e-2x"), -0.005, "-.5e-2x");
        assert_same(float("1_000"), 1.0, "no separators");
        assert_same(float("12n"), 12.0, "no BigInt suffix");
        assert_same(float("1e1000"), f64::INFINITY, "overflow");
        assert_same(float("-1e-1000"), -0.0, "underflow");
        for text in [
            "",
            "   ",
            "-",
            "+",
            ".",
            "-.",
            "e5",
            ".e5",
            "++1",
            "- 1",
            "infinity",
            "Infinit",
            "inf",
            "nan",
            "NaN",
            "abc",
            "\u{180e}7",
            "\u{ff11}",
            "_1",
        ] {
            assert!(float(text).is_nan(), "{text:?}");
        }
        assert!(parse_float(&[0xD800, 0x31]).is_nan());
        assert_same(parse_float(&[0x31, 0xD800]), 1.0, "junk after");
        assert_same(parse_float(&[0x31, 0x2E, 0xDFFF]), 1.0, "junk after");
        assert_same(parse_float(&[0x31, 0x65, 0xDFFF]), 1.0, "junk after");
    }

    // ----- parseInt -----

    #[test]
    fn parse_int_special_cases() {
        assert_same(int("-0", 0), -0.0, "-0");
        assert_same(int("-0", 16), -0.0, "-0");
        assert_same(int("-000", 2), -0.0, "-000");
        assert_same(int("-0x0", 0), -0.0, "-0x0");
        assert_same(int("0", 0), 0.0, "0");
        assert_same(int("  -42px", 0), -42.0, "-42px");
        assert_same(int("+42", 0), 42.0, "+42");
        assert_same(int("0x1F", 0), 31.0, "prefix, no radix");
        assert_same(int("0X1f", 16), 31.0, "prefix, radix 16");
        assert_same(int("-0x1f", 0), -31.0, "sign and prefix");
        assert_same(int("0x1f", 10), 0.0, "no prefix in radix 10");
        assert_same(int("0x1f", 36), 42819.0, "x is a digit in radix 36");
        assert_same(int("010", 0), 10.0, "no legacy octal");
        assert_same(int("010", 8), 8.0, "octal on request");
        assert_same(int("101", 2), 5.0, "binary");
        assert_same(int("12", 2), 1.0, "stops at the first other unit");
        assert_same(int("zZ", 36), 1295.0, "both cases");
        assert_same(int("3.99", 0), 3.0, "3.99");
        assert_same(int("1e3", 0), 1.0, "1e3");
        assert_same(int("1_000", 0), 1.0, "no separators");
        for (text, radix) in [
            ("", 0),
            ("  ", 0),
            ("-", 0),
            ("+", 10),
            ("0x", 0),
            ("0x", 16),
            ("0xg", 16),
            ("2", 2),
            ("z", 35),
            ("--1", 0),
            ("+-1", 0),
            ("- 1", 0),
            ("Infinity", 0),
            ("\u{180e}1", 0),
            ("\u{661}", 10),
            // A radix that is not 0 and not in 2..=36.
            ("10", 1),
            ("10", 37),
            ("10", -1),
            ("10", -16),
            ("10", i32::MAX),
            ("10", i32::MIN),
        ] {
            assert!(int(text, radix).is_nan(), "{text:?} in radix {radix}");
        }
        assert!(parse_int(&[0xD800], 36).is_nan());
        assert_same(parse_int(&[0x31, 0xD800], 10), 1.0, "junk after");
        // U+212A KELVIN SIGN lowercases to k; it is not a digit.
        assert_same(parse_int(&[0x31, 0x212A], 36), 1.0, "junk after");
    }

    #[test]
    fn parse_int_is_exact_in_radix_ten_and_powers_of_two() {
        assert_same(int("9007199254740993", 0), TWO_POW_53, "2^53 + 1");
        assert_same(int("9007199254740995", 10), TWO_POW_53 + 4.0, "2^53 + 3");
        assert_same(int("-9007199254740993", 10), -TWO_POW_53, "-(2^53 + 1)");
        // More than 20 significant digits, where the specification would
        // allow zeros for the rest: 2^70 + 2^17 is a tie, and the 22nd digit
        // puts the second number above it.
        assert_same(int("1180591620717411434496", 10), pow2(70), "a tie");
        assert_same(
            int("1180591620717411434497", 10),
            pow2(70) + pow2(18),
            "above a tie by the 22nd digit",
        );
        let long = "9".repeat(309);
        assert_same(int(&long, 10), f64::INFINITY, "309 nines");
        let long = format!("{}1", "0".repeat(5000));
        assert_same(int(&long, 10), 1.0, "leading zeros");

        assert_same(int("20000000000001", 16), TWO_POW_53, "hex tie");
        assert_same(int("0x20000000000003", 0), TWO_POW_53 + 4.0, "hex tie");
        assert_same(int("-20000000000003", 16), -TWO_POW_53 - 4.0, "hex tie");
        assert_same(int("2000000000000081", 16), pow2(61) + 256.0, "hex");
        assert_same(int("400000000000000001", 8), TWO_POW_53, "octal tie");
        assert_same(int("80000000001", 32), TWO_POW_53, "radix 32 tie");
        assert_same(int("80000000003", 32), TWO_POW_53 + 4.0, "radix 32 tie");
        assert_same(
            int("2000000000000000000000000010", 4),
            pow2(55),
            "radix 4 tie, even below",
        );
        assert_same(
            int("2000000000000000000000000030", 4),
            pow2(55) + 16.0,
            "radix 4 tie, even above",
        );
        assert_same(
            int("2000000000000000000000000011", 4),
            pow2(55) + 8.0,
            "radix 4 above a tie",
        );
        let binary = format!("1{}1", "0".repeat(52));
        assert_same(int(&binary, 2), TWO_POW_53, "binary tie");
        let long = "v".repeat(5000);
        assert_same(int(&long, 32), f64::INFINITY, "5000 digits");
        let max = format!("fffffffffffff8{}", "0".repeat(242));
        assert_same(int(&max, 16), MAX, "largest finite");
        let tie = format!("-fffffffffffffc{}", "0".repeat(242));
        assert_same(int(&tie, 16), f64::NEG_INFINITY, "the overflow tie");
    }

    #[test]
    fn parse_int_in_other_radixes_is_exact_up_to_two_pow_53() {
        // 36^10 < 2^53 < 36^11.
        assert_same(int("zzzzzzzzzz", 36), 3_656_158_440_062_975.0, "36^10 - 1");
        assert_same(int("2gosa7pa2gv", 36), TWO_POW_53 - 1.0, "2^53 - 1");
        assert_same(int("2gosa7pa2gw", 36), TWO_POW_53, "2^53");
        // 3^33 < 2^53.
        assert_same(
            int("222222222222222222222222222222222", 3),
            5_559_060_566_555_522.0,
            "3^33 - 1",
        );
        // Beyond 2^53 the result is V8's: digits in runs of at most 32 bits.
        assert_same(int("zzzzzzzzzzzzz", 36), 1.705817281795782e20, "36^13 - 1");
        let long = "z".repeat(5000);
        assert_same(int(&long, 36), f64::INFINITY, "5000 digits");
        let long = format!("{}12", "0".repeat(5000));
        assert_same(int(&long, 7), 9.0, "leading zeros");
    }

    #[test]
    fn parse_int_reads_what_a_simple_formatter_writes() {
        for radix in 2..=36_u32 {
            for value in (0..2000_u32).chain([65_535, 16_777_216, 4_294_967_295]) {
                let mut digits = Vec::new();
                let mut rest = value;
                loop {
                    digits.push(char::from_digit(rest % radix, radix).unwrap());
                    rest /= radix;
                    if rest == 0 {
                        break;
                    }
                }
                let lower: String = digits.iter().rev().collect();
                let upper = lower.to_uppercase();
                let radix = radix as i32;
                assert_same(int(&lower, radix), f64::from(value), &lower);
                assert_same(int(&upper, radix), f64::from(value), &upper);
                let negative = format!("-{lower}");
                assert_same(int(&negative, radix), -f64::from(value), &negative);
            }
        }
    }

    // ----- Number.prototype.toString(radix) -----

    #[test]
    fn number_to_string_radix_special_cases() {
        for radix in 2..=36 {
            assert_eq!(number_to_string_radix(f64::NAN, radix), "NaN");
            assert_eq!(number_to_string_radix(f64::INFINITY, radix), "Infinity");
            assert_eq!(
                number_to_string_radix(f64::NEG_INFINITY, radix),
                "-Infinity"
            );
            assert_eq!(number_to_string_radix(0.0, radix), "0");
            assert_eq!(number_to_string_radix(-0.0, radix), "0");
            assert_eq!(number_to_string_radix(1.0, radix), "1");
            assert_eq!(number_to_string_radix(-1.0, radix), "-1");
            let base = f64::from(radix);
            assert_eq!(number_to_string_radix(base, radix), "10");
            assert_eq!(number_to_string_radix(-base * base, radix), "-100");
            assert_eq!(number_to_string_radix(1.0 / base, radix), "0.1");
        }
        assert_eq!(number_to_string_radix(0.5, 2), "0.1");
        assert_eq!(number_to_string_radix(255.0, 16), "ff");
        assert_eq!(number_to_string_radix(-255.0, 2), "-11111111");
        assert_eq!(number_to_string_radix(35.0, 36), "z");
        assert_eq!(number_to_string_radix(-7.75, 2), "-111.11");
        assert_eq!(number_to_string_radix(255.5, 16), "ff.8");
        assert_eq!(number_to_string_radix(123456789.125, 36), "21i3v9.4i");
    }

    #[test]
    fn number_to_string_radix_writes_fractions_as_v8_does() {
        // Digits until the rest is below half the distance to the next
        // number, the last one rounded.
        assert_eq!(
            number_to_string_radix(0.1, 3),
            "0.0022002200220022002200220022002201"
        );
        assert_eq!(
            number_to_string_radix(0.1, 2),
            "0.0001100110011001100110011001100110011001100110011001101"
        );
        assert_eq!(number_to_string_radix(0.000001, 16), "0.000010c6f7a0b5ed8d");
        // The smallest number takes 1074 binary digits, and 208 in radix 36.
        let smallest = number_to_string_radix(MIN_SUBNORMAL, 2);
        assert_eq!(smallest, format!("0.{}1", "0".repeat(1073)));
        assert_eq!(number_to_string_radix(MIN_SUBNORMAL, 36).len(), 210);
        // The largest number below 1 in binary: 53 ones.
        assert_eq!(
            number_to_string_radix(1.0 - f64::EPSILON / 2.0, 2),
            format!("0.{}", "1".repeat(53))
        );
    }

    #[test]
    fn number_to_string_radix_ten_and_bad_radixes_are_number_to_string() {
        for value in [
            0.0,
            -0.0,
            0.5,
            -1.5,
            1e21,
            1e-7,
            123456789.125,
            0.1 + 0.2,
            MAX,
            MIN_SUBNORMAL,
            f64::NAN,
            f64::INFINITY,
            f64::NEG_INFINITY,
        ] {
            let expected = crate::number_to_string(value);
            for radix in [10, 0, 1, 37, 100, u32::MAX] {
                assert_eq!(number_to_string_radix(value, radix), expected);
            }
        }
    }

    /// The integer that `text` writes in `radix`, by Horner's rule.
    fn big_from_text(text: &str, radix: u32) -> BigUint {
        let mut big = BigUint::from_u64(0);
        for digit in text.chars() {
            big.mul_small(radix);
            // Add the digit, with the carry.
            let mut carry = digit.to_digit(radix).unwrap();
            for limb in &mut big.limbs {
                let (sum, overflow) = limb.overflowing_add(carry);
                *limb = sum;
                carry = u32::from(overflow);
            }
            if carry != 0 {
                big.limbs.push(carry);
            }
        }
        big
    }

    #[test]
    fn number_to_string_radix_prints_large_integers_exactly() {
        assert_eq!(
            number_to_string_radix(TWO_POW_53, 2),
            format!("1{}", "0".repeat(53))
        );
        assert_eq!(
            number_to_string_radix(TWO_POW_53 + 2.0, 2),
            format!("1{}10", "0".repeat(51))
        );
        assert_eq!(
            number_to_string_radix(TWO_POW_53 + 4.0, 16),
            "20000000000004"
        );
        assert_eq!(
            number_to_string_radix(-(TWO_POW_53 + 2.0), 4),
            "-200000000000000000000000002"
        );
        // V8 prints 5v1j4f4ds7c000, 5135235413265003022600000 and
        // 21200101122222021102111220121112210000 for the next three.
        assert_eq!(number_to_string_radix(1e21, 36), "5v1j4f4ds79m9s");
        assert_eq!(number_to_string_radix(1e21, 7), "5135235413265003022550266");
        assert_eq!(
            number_to_string_radix(pow2(60), 3),
            "21200101122222021102111220121112212101"
        );
        assert_eq!(
            number_to_string_radix(MAX, 2),
            format!("{}{}", "1".repeat(53), "0".repeat(971))
        );
        assert_eq!(
            number_to_string_radix(-MAX, 16),
            format!("-fffffffffffff8{}", "0".repeat(242))
        );
        // 199 digits in radix 36; all of them are checked below.
        let max = number_to_string_radix(MAX, 36);
        assert_eq!(max.len(), 199);
        assert!(max.starts_with("1a1e4vngaiku6scyil2a1vcbg6qvbzjfseu5nty6qyr6ft0fmxyr3nmw"));
        assert!(max.ends_with("45uo1rspbz2qhhhvhwp0k4z956e50710y4rp9wvby29lpsvd8xlurk"));

        // In every radix the digits, read back exactly, are the number.
        let mut random = Random(0x0123_4567_89AB_CDEF);
        let mut values = vec![TWO_POW_53, TWO_POW_53 + 2.0, 1e21, 1e22, 1e100, MAX];
        while values.len() < 60 {
            let value = random.finite().abs();
            if value >= TWO_POW_53 {
                values.push(value);
            }
        }
        for value in values {
            let (mantissa, exponent) = decompose(value);
            let mut exact = BigUint::from_u64(mantissa);
            exact.mul_pow(2, exponent.unsigned_abs());
            for radix in (2..=36).filter(|&radix| radix != 10) {
                let text = number_to_string_radix(value, radix);
                assert_eq!(
                    big_from_text(&text, radix).limbs,
                    exact.limbs,
                    "{value:e} in radix {radix}"
                );
                assert!(!text.starts_with('0'), "{text}");
                assert_eq!(number_to_string_radix(-value, radix), format!("-{text}"));
            }
        }
    }

    #[test]
    fn number_to_string_radix_writes_integers_as_a_simple_formatter_does() {
        let mut random = Random(0xFEED_FACE_CAFE_BEEF);
        let mut values: Vec<u64> = (0..3000).collect();
        values.extend([u64::from(u32::MAX), 1 << 32, (1 << 53) - 1, (1 << 52) + 1]);
        values.extend((0..500).map(|_| random.below(1 << 53)));
        for value in values {
            for radix in 2..=36_u32 {
                let mut digits = Vec::new();
                let mut rest = value;
                loop {
                    let digit = (rest % u64::from(radix)) as u32;
                    digits.push(char::from_digit(digit, radix).unwrap());
                    rest /= u64::from(radix);
                    if rest == 0 {
                        break;
                    }
                }
                let expected: String = digits.iter().rev().collect();
                assert_eq!(number_to_string_radix(value as f64, radix), expected);
                // And parseInt reads it back.
                assert_same(int(&expected, radix as i32), value as f64, &expected);
            }
        }
    }

    #[test]
    fn number_to_string_radix_writes_short_binary_fractions_exactly() {
        // n / 1024 has ten binary digits after the point, which every radix
        // that is a power of two writes in full.
        for n in 1..4096_u32 {
            let value = f64::from(n) / 1024.0;
            for bits in 1..=5 {
                let radix = 1 << bits;
                let digit = |value: u32| char::from_digit(value, radix).unwrap();
                let mut expected = String::new();
                let mut integer: Vec<char> = Vec::new();
                let mut rest = n >> 10;
                loop {
                    integer.push(digit(rest % radix));
                    rest /= radix;
                    if rest == 0 {
                        break;
                    }
                }
                expected.extend(integer.iter().rev());
                // The ten fraction bits, padded to whole digits.
                let padding = (bits - 10 % bits) % bits;
                let mut fraction = (n & 1023) << padding;
                let count = (10 + padding) / bits;
                let mut digits: Vec<char> = Vec::new();
                for _ in 0..count {
                    digits.push(digit(fraction % radix));
                    fraction /= radix;
                }
                digits.reverse();
                while digits.last() == Some(&'0') {
                    digits.pop();
                }
                if !digits.is_empty() {
                    expected.push('.');
                    expected.extend(digits);
                }
                assert_eq!(number_to_string_radix(value, radix), expected);
                assert_eq!(
                    number_to_string_radix(-value, radix),
                    format!("-{expected}")
                );
            }
        }
    }

    // ----- toFixed -----

    #[test]
    fn to_fixed_special_cases() {
        assert_eq!(to_fixed(f64::NAN, 2), "NaN");
        assert_eq!(to_fixed(f64::INFINITY, 2), "Infinity");
        assert_eq!(to_fixed(f64::NEG_INFINITY, 0), "-Infinity");
        assert_eq!(to_fixed(0.0, 0), "0");
        assert_eq!(to_fixed(0.0, 2), "0.00");
        // -0 has no sign, but a negative number that rounds to zero has.
        assert_eq!(to_fixed(-0.0, 2), "0.00");
        assert_eq!(to_fixed(-0.0, 0), "0");
        assert_eq!(to_fixed(-0.0000001, 2), "-0.00");
        assert_eq!(to_fixed(-1e-300, 0), "-0");
        assert_eq!(
            to_fixed(-MIN_SUBNORMAL, 100),
            format!("-0.{}", "0".repeat(100))
        );
        // From 10^21 on the result is Number::toString's.
        assert_eq!(to_fixed(1e21, 2), "1e+21");
        assert_eq!(to_fixed(-1e21, 2), "-1e+21");
        assert_eq!(to_fixed(1.5e300, 100), "1.5e+300");
        assert_eq!(to_fixed(MAX, 2), "1.7976931348623157e+308");
        // The largest number below 10^21.
        assert_eq!(
            to_fixed(999999999999999900000.0, 2),
            "999999999999999868928.00"
        );
        // The example of the specification's note: toString gives the
        // shortest digits, toFixed the exact ones.
        assert_eq!(to_fixed(1000000000000000128.0, 0), "1000000000000000128");
        assert_eq!(
            crate::number_to_string(1000000000000000128.0),
            "1000000000000000100"
        );
        // MDN's examples.
        assert_eq!(to_fixed(123.456, 2), "123.46");
        assert_eq!(to_fixed(0.004, 2), "0.00");
        assert_eq!(to_fixed(1.23e-10, 2), "0.00");
        assert_eq!(to_fixed(12345.6789, 0), "12346");
        assert_eq!(to_fixed(12345.6789, 1), "12345.7");
        assert_eq!(to_fixed(12345.6789, 6), "12345.678900");
        assert_eq!(to_fixed(1.23e20, 2), "123000000000000000000.00");
        assert_eq!(to_fixed(2.34, 1), "2.3");
        assert_eq!(to_fixed(2.35, 1), "2.4");
        assert_eq!(to_fixed(2.55, 1), "2.5");
        assert_eq!(to_fixed(-2.34, 1), "-2.3");
        assert_eq!(to_fixed(6.02e23, 50), "6.02e+23");
        // A digit count out of range is taken as 100.
        assert_eq!(to_fixed(0.5, 101), to_fixed(0.5, 100));
        assert_eq!(to_fixed(-1234.5678, u32::MAX), to_fixed(-1234.5678, 100));
    }

    #[test]
    fn to_fixed_rounds_the_exact_value_and_ties_up() {
        for (value, digits, expected) in [
            // The numbers nearest to 1.005 and 1.45 are below them; the one
            // nearest to 8.345 is above.
            (1.005, 2, "1.00"),
            (1.45, 1, "1.4"),
            (8.345, 2, "8.35"),
            (9.995, 2, "9.99"),
            (0.95, 1, "0.9"),
            (4.35, 1, "4.3"),
            (0.045, 2, "0.04"),
            // Exact ties: the larger n, so away from zero.
            (0.5, 0, "1"),
            (1.5, 0, "2"),
            (2.5, 0, "3"),
            (-0.5, 0, "-1"),
            (-2.5, 0, "-3"),
            (0.125, 2, "0.13"),
            (0.375, 2, "0.38"),
            (-0.625, 2, "-0.63"),
            (0.25, 1, "0.3"),
            (0.75, 1, "0.8"),
            (1.25, 1, "1.3"),
            // Just below a tie.
            (0.49999999999999994, 0, "0"),
            (-0.49999999999999994, 0, "-0"),
            (2.4999999999999996, 0, "2"),
            // Carries into a new digit.
            (0.9995, 3, "1.000"),
            (0.99, 1, "1.0"),
            (99.99, 1, "100.0"),
            (9.5, 0, "10"),
            (-999.9996, 3, "-1000.000"),
            // The first digit is the one that rounds.
            (5e-10, 9, "0.000000001"),
            (4.9e-10, 9, "0.000000000"),
            (1e-10, 10, "0.0000000001"),
            (0.05, 1, "0.1"),
            (0.04, 1, "0.0"),
        ] {
            assert_eq!(
                to_fixed(value, digits),
                expected,
                "({value}).toFixed({digits})"
            );
        }
    }

    #[test]
    fn to_fixed_shows_the_exact_expansion() {
        let tenth = "0.1000000000000000055511151231257827021181583404541015625";
        assert_eq!(to_fixed(0.1, 55), tenth);
        assert_eq!(to_fixed(0.1, 100), format!("{tenth}{}", "0".repeat(45)));
        assert_eq!(to_fixed(0.1, 20), "0.10000000000000000555");
        assert_eq!(
            to_fixed(1.0 / 3.0, 54),
            "0.333333333333333314829616256247390992939472198486328125"
        );
        assert_eq!(to_fixed(pow2(-30), 30), "0.000000000931322574615478515625");
        assert_eq!(
            to_fixed(123456789012345680000.0, 1),
            "123456789012345683968.0"
        );
        assert_eq!(to_fixed(0.1 + 0.2, 17), "0.30000000000000004");
        assert_eq!(to_fixed(1.0000000000000002, 16), "1.0000000000000002");
        assert_eq!(to_fixed(1.0000000000000002, 15), "1.000000000000000");
    }

    #[test]
    fn to_fixed_agrees_with_integer_arithmetic_on_eighths() {
        // n / 8 is exact, and so is n × 10^f / 8 in integers: every third
        // decimal digit of an odd n is a tie.
        for n in 0..4000_u64 {
            for digits in 0..=4_u32 {
                let scale = 10_u64.pow(digits);
                let rounded = (n * scale + 4) / 8;
                let mut expected = (rounded / scale).to_string();
                if digits > 0 {
                    let width = digits as usize;
                    expected.push_str(&format!(".{:0width$}", rounded % scale));
                }
                let value = n as f64 / 8.0;
                assert_eq!(to_fixed(value, digits), expected);
                if n > 0 {
                    assert_eq!(to_fixed(-value, digits), format!("-{expected}"));
                }
            }
        }
    }

    // ----- toExponential -----

    #[test]
    fn to_exponential_special_cases() {
        for digits in [None, Some(0), Some(7), Some(100)] {
            assert_eq!(to_exponential(f64::NAN, digits), "NaN");
            assert_eq!(to_exponential(f64::INFINITY, digits), "Infinity");
            assert_eq!(to_exponential(f64::NEG_INFINITY, digits), "-Infinity");
        }
        assert_eq!(to_exponential(0.0, None), "0e+0");
        assert_eq!(to_exponential(0.0, Some(0)), "0e+0");
        assert_eq!(to_exponential(0.0, Some(2)), "0.00e+0");
        assert_eq!(to_exponential(-0.0, None), "0e+0");
        assert_eq!(to_exponential(-0.0, Some(1)), "0.0e+0");
        assert_eq!(to_exponential(1.0, None), "1e+0");
        assert_eq!(to_exponential(10.0, Some(0)), "1e+1");
        assert_eq!(to_exponential(0.000001, None), "1e-6");
        assert_eq!(to_exponential(-1.5e-7, Some(3)), "-1.500e-7");
        assert_eq!(to_exponential(MAX, None), "1.7976931348623157e+308");
        assert_eq!(to_exponential(-MAX, Some(0)), "-2e+308");
        assert_eq!(to_exponential(MIN_SUBNORMAL, None), "5e-324");
        assert_eq!(to_exponential(MIN_SUBNORMAL, Some(2)), "4.94e-324");
        assert_eq!(to_exponential(0.1 + 0.2, None), "3.0000000000000004e-1");
        assert_eq!(to_exponential(1e21, None), "1e+21");
        // MDN's examples.
        assert_eq!(to_exponential(77.1234, None), "7.71234e+1");
        assert_eq!(to_exponential(77.1234, Some(4)), "7.7123e+1");
        assert_eq!(to_exponential(77.1234, Some(2)), "7.71e+1");
        assert_eq!(to_exponential(77.0, None), "7.7e+1");
        assert_eq!(to_exponential(123456.0, Some(2)), "1.23e+5");
        // All the digits of the smallest number that fit.
        assert_eq!(
            to_exponential(MIN_SUBNORMAL, Some(100)),
            "4.94065645841246544176568792868221372365059802614324764425585682500675507270\
             20875186529983636163599238e-324"
        );
        // A digit count out of range is taken as 100.
        assert_eq!(
            to_exponential(1.0 / 3.0, Some(101)),
            to_exponential(1.0 / 3.0, Some(100))
        );
        assert_eq!(
            to_exponential(-1.0 / 3.0, Some(u32::MAX)),
            to_exponential(-1.0 / 3.0, Some(100))
        );
    }

    #[test]
    fn to_exponential_rounds_the_exact_value_and_ties_up() {
        for (value, digits, expected) in [
            (25.0, 0, "3e+1"),
            (35.0, 0, "4e+1"),
            (2.5, 0, "3e+0"),
            (1.5, 0, "2e+0"),
            (0.5, 0, "5e-1"),
            (-25.0, 0, "-3e+1"),
            (12345.0, 3, "1.235e+4"),
            (-12345.0, 3, "-1.235e+4"),
            (1.25, 1, "1.3e+0"),
            // Not ties: the numbers are below 1.45 and 0.00015.
            (1.45, 1, "1.4e+0"),
            (0.00015, 0, "1e-4"),
            (1.005, 2, "1.00e+0"),
            // The rounding carries into the exponent.
            (9.5, 0, "1e+1"),
            (99.5, 1, "1.0e+2"),
            (999999.0, 2, "1.00e+6"),
            (0.999999, 2, "1.00e+0"),
            // The number nearest to 10^23 is 9.9999999999999991611392e22.
            (1e23, 0, "1e+23"),
            (9.96e-7, 1, "1.0e-6"),
        ] {
            assert_eq!(
                to_exponential(value, Some(digits)),
                expected,
                "({value}).toExponential({digits})"
            );
        }
    }

    #[test]
    fn shortest_digits_take_the_even_neighbour_on_a_tie() {
        // 2600497088106.78125 exactly: …7812 and …7813 are equally near and
        // both identify it. The standard library prints the upper one
        // (`{:e}` gives 2.6004970881067813e12 as of Rust 1.92).
        assert_eq!(
            to_exponential(2600497088106.7812, None),
            "2.6004970881067812e+12"
        );
        assert_eq!(
            to_exponential(-3.7352371215820313, None),
            "-3.7352371215820312e+0"
        );
        assert_eq!(
            to_exponential(999949000000000.2, None),
            "9.999490000000002e+14"
        );
        // 20197935370793.9375 exactly: the even neighbour is the upper one.
        assert_eq!(
            to_exponential(20197935370793.938, None),
            "2.0197935370793938e+13"
        );
        let (digits, exponent) = shortest_digits(664286500708368.2);
        assert_eq!(digits, [6, 6, 4, 2, 8, 6, 5, 0, 0, 7, 0, 8, 3, 6, 8, 2]);
        assert_eq!(exponent, 14);
        // No tie where the digits are all needed, or all there are.
        assert_eq!(shortest_digits(0.5), (vec![5], -1));
        assert_eq!(shortest_digits(2.5), (vec![2, 5], 0));
        assert_eq!(shortest_digits(0.0), (vec![0], 0));
        assert_eq!(shortest_digits(1e21), (vec![1], 21));
        assert_eq!(shortest_digits(123456.0), (vec![1, 2, 3, 4, 5, 6], 5));
        assert_eq!(shortest_digits(MIN_SUBNORMAL), (vec![5], -324));
        assert_eq!(shortest_digits(TWO_POW_53).1, 15);
        // The longest expansion that can be a tie: 2^-25 is
        // 2.98023223876953125e-8, of 18 digits.
        assert_eq!(to_exponential(pow2(-25), None), "2.9802322387695312e-8");
        assert_eq!(to_exponential(pow2(-26), None), "1.4901161193847656e-8");
        // The sign is ignored, and what is not finite has no digits.
        assert_eq!(shortest_digits(-2.5), (vec![2, 5], 0));
        assert_eq!(
            shortest_digits(-2600497088106.7812),
            shortest_digits(2600497088106.7812)
        );
        assert_eq!(shortest_digits(f64::NAN), (vec![0], 0));
        assert_eq!(shortest_digits(f64::NEG_INFINITY), (vec![0], 0));
    }

    // ----- toPrecision -----

    #[test]
    fn to_precision_special_cases() {
        for precision in [1, 2, 21, 100] {
            assert_eq!(to_precision(f64::NAN, precision), "NaN");
            assert_eq!(to_precision(f64::INFINITY, precision), "Infinity");
            assert_eq!(to_precision(f64::NEG_INFINITY, precision), "-Infinity");
        }
        assert_eq!(to_precision(0.0, 1), "0");
        assert_eq!(to_precision(0.0, 3), "0.00");
        assert_eq!(to_precision(-0.0, 2), "0.0");
        assert_eq!(to_precision(-1.5, 3), "-1.50");
        assert_eq!(to_precision(MAX, 5), "1.7977e+308");
        assert_eq!(to_precision(MIN_SUBNORMAL, 3), "4.94e-324");
        assert_eq!(to_precision(0.1 + 0.2, 17), "0.30000000000000004");
        assert_eq!(to_precision(0.1 + 0.2, 16), "0.3000000000000000");
        // MDN's examples.
        assert_eq!(to_precision(5.123456, 5), "5.1235");
        assert_eq!(to_precision(5.123456, 2), "5.1");
        assert_eq!(to_precision(5.123456, 1), "5");
        assert_eq!(to_precision(0.000123, 5), "0.00012300");
        assert_eq!(to_precision(0.000123, 2), "0.00012");
        assert_eq!(to_precision(0.000123, 1), "0.0001");
        assert_eq!(to_precision(1.23e5, 2), "1.2e+5");
        // All the digits of the extreme numbers that fit.
        assert_eq!(
            to_precision(MIN_SUBNORMAL, 100),
            "4.94065645841246544176568792868221372365059802614324764425585682500675507270\
             2087518652998363616359924e-324"
        );
        assert_eq!(
            to_precision(MAX, 100),
            "1.79769313486231570814527423731704356798070567525844996598917476803157260780\
             0285387605895586327668782e+308"
        );
        // A precision out of range is taken as the nearest bound.
        assert_eq!(to_precision(123.456, 0), to_precision(123.456, 1));
        assert_eq!(to_precision(123.456, 101), to_precision(123.456, 100));
        assert_eq!(
            to_precision(-123.456, u32::MAX),
            to_precision(-123.456, 100)
        );
    }

    #[test]
    fn to_precision_chooses_between_fixed_and_exponential_form() {
        for (value, precision, expected) in [
            // Exponential when the exponent is below -6…
            (0.000001, 1, "0.000001"),
            (0.0000001, 1, "1e-7"),
            (0.00000123, 2, "0.0000012"),
            (0.000000123, 2, "1.2e-7"),
            (1e-7, 3, "1.00e-7"),
            // …or not below the precision.
            (123456.0, 7, "123456.0"),
            (123456.0, 6, "123456"),
            (123456.0, 5, "1.2346e+5"),
            (123456.0, 1, "1e+5"),
            (1e21, 22, "1000000000000000000000"),
            (1e21, 21, "1.00000000000000000000e+21"),
            (10.0, 1, "1e+1"),
            (10.0, 2, "10"),
            (10.0, 3, "10.0"),
            // The exponent is that of the rounded digits.
            (99.99, 4, "99.99"),
            (99.99, 3, "100"),
            (99.99, 2, "1.0e+2"),
            (999999.5, 6, "1.00000e+6"),
            (999999.4, 6, "999999"),
            (9.9999e-7, 6, "9.99990e-7"),
            (9.9999e-7, 2, "0.0000010"),
            (0.9999995, 6, "1.00000"),
        ] {
            assert_eq!(
                to_precision(value, precision),
                expected,
                "({value}).toPrecision({precision})"
            );
        }
    }

    #[test]
    fn to_precision_rounds_the_exact_value_and_ties_up() {
        for (value, precision, expected) in [
            (2.5, 1, "3"),
            (-2.5, 1, "-3"),
            (25.0, 1, "3e+1"),
            (15.0, 1, "2e+1"),
            (35.0, 1, "4e+1"),
            (1.25, 2, "1.3"),
            (12345.0, 4, "1.235e+4"),
            (0.125, 2, "0.13"),
            (9.5, 1, "1e+1"),
            // Not ties: the numbers are below 1.45 and 0.95, and above 1.35.
            (1.45, 2, "1.4"),
            (0.95, 1, "0.9"),
            (1.35, 2, "1.4"),
            (4.35, 2, "4.3"),
            (1.0000000000000002, 17, "1.0000000000000002"),
            (1.0000000000000002, 16, "1.000000000000000"),
        ] {
            assert_eq!(
                to_precision(value, precision),
                expected,
                "({value}).toPrecision({precision})"
            );
        }
    }

    // ----- Tables from Node.js -----
    //
    // Each table starts with inputs chosen by hand and ends with
    // pseudo-random ones; the results are what Node.js 24 (V8 13.6) answers,
    // except where the table says otherwise.

    /// `(string, Number(string))`.
    #[rustfmt::skip]
    const STRING_TO_NUMBER: &[(&str, f64)] = &[
        ("", 0.0),
        (" ", 0.0),
        ("  42  ", 42.0),
        ("\u{feff}42\u{2029}", 42.0),
        ("\u{180e}42", f64::NAN),
        ("42\u{180e}", f64::NAN),
        ("\u{200b}42", f64::NAN),
        ("4 2", f64::NAN),
        ("0", 0.0),
        ("-0", -0.0),
        ("+0", 0.0),
        ("-0.0", -0.0),
        ("-.0", -0.0),
        ("+.0e5", 0.0),
        ("1", 1.0),
        ("-1", -1.0),
        ("+1", 1.0),
        ("1.", 1.0),
        (".1", 0.1),
        ("1.5", 1.5),
        ("-1.5", -1.5),
        ("1e3", 1000.0),
        ("1E3", 1000.0),
        ("1e+3", 1000.0),
        ("1e-3", 0.001),
        ("1.e3", 1000.0),
        (".5e1", 5.0),
        ("5.e-1", 0.5),
        ("010", 10.0),
        ("-010.50", -10.5),
        ("00", 0.0),
        ("1e", f64::NAN),
        ("1e+", f64::NAN),
        ("e1", f64::NAN),
        (".e1", f64::NAN),
        (".", f64::NAN),
        ("+", f64::NAN),
        ("-", f64::NAN),
        ("+-1", f64::NAN),
        ("--1", f64::NAN),
        ("1 2", f64::NAN),
        ("1,5", f64::NAN),
        ("1_000", f64::NAN),
        ("1n", f64::NAN),
        ("0n", f64::NAN),
        ("1f", f64::NAN),
        ("0.1", 0.1),
        ("0.30000000000000004", 0.30000000000000004),
        ("5e-324", 5e-324),
        ("4.9e-324", 5e-324),
        ("2.4703282292062327e-324", 0.0),
        ("2.4703282292062328e-324", 5e-324),
        ("1.7976931348623157e308", 1.7976931348623157e+308),
        ("1.7976931348623158e308", 1.7976931348623157e+308),
        ("1.7976931348623159e308", f64::INFINITY),
        ("1e309", f64::INFINITY),
        ("-1e309", f64::NEG_INFINITY),
        ("1e-400", 0.0),
        ("-1e-400", -0.0),
        ("1e999999999999", f64::INFINITY),
        ("1e-999999999999", 0.0),
        ("-1e-999999999999", -0.0),
        ("9007199254740993", 9007199254740992.0),
        ("9007199254740993.000000000000000000001", 9007199254740994.0),
        ("9007199254740995", 9007199254740996.0),
        ("123456789012345678901234567890", 1.2345678901234568e+29),
        ("0.000000000000000000000000000001e30", 1.0),
        ("Infinity", f64::INFINITY),
        ("+Infinity", f64::INFINITY),
        ("-Infinity", f64::NEG_INFINITY),
        (" Infinity ", f64::INFINITY),
        ("infinity", f64::NAN),
        ("INFINITY", f64::NAN),
        ("Infinit", f64::NAN),
        ("Infinityx", f64::NAN),
        ("Infinity e", f64::NAN),
        ("Inf", f64::NAN),
        ("inf", f64::NAN),
        ("+inf", f64::NAN),
        ("nan", f64::NAN),
        ("NaN", f64::NAN),
        ("-NaN", f64::NAN),
        ("0x10", 16.0),
        ("0X1f", 31.0),
        ("0xFF", 255.0),
        ("0x", f64::NAN),
        ("0x1g", f64::NAN),
        ("+0x10", f64::NAN),
        ("-0x10", f64::NAN),
        ("0x1.8", f64::NAN),
        ("0x1p3", f64::NAN),
        (" 0x10 ", 16.0),
        ("0x1e1", 481.0),
        ("0x0", 0.0),
        ("0x00000000000000000000000001", 1.0),
        ("0o17", 15.0),
        ("0O17", 15.0),
        ("0o8", f64::NAN),
        ("0o", f64::NAN),
        ("0b101", 5.0),
        ("0B101", 5.0),
        ("0b2", f64::NAN),
        ("0b", f64::NAN),
        ("0b1e1", f64::NAN),
        ("0x20000000000000", 9007199254740992.0),
        ("0x20000000000001", 9007199254740992.0),
        ("0x20000000000002", 9007199254740994.0),
        ("0x20000000000003", 9007199254740996.0),
        ("0x1fffffffffffff", 9007199254740991.0),
        ("0x3fffffffffffff", 18014398509481984.0),
        ("0x40000000000001", 18014398509481984.0),
        ("0x40000000000002", 18014398509481984.0),
        ("0x40000000000003", 18014398509481988.0),
        ("0x200000000000008", 144115188075855870.0),
        ("0x200000000000009", 144115188075855870.0),
        ("0x2000000000000080000000000000000001", 1.0889035741470031e+40),
        ("0x200000000000018", 144115188075855900.0),
        ("0x20000000000001800000", 1.5111572745182868e+23),
        ("0o400000000000000001", 9007199254740992.0),
        ("0o400000000000000002", 9007199254740994.0),
        ("0o400000000000000003", 9007199254740996.0),
        ("0b100000000000000000000000000000000000000000000000000001", 9007199254740992.0),
        ("0b100000000000000000000000000000000000000000000000000011", 9007199254740996.0),
        ("\u{ff11}\u{ff12}", f64::NAN),
        ("\u{663}", f64::NAN),
        ("1\u{0}", f64::NAN),
        ("\u{0}1", f64::NAN),
        // Pseudo-random inputs.
        ("Infnit_y", f64::NAN),
        ("\u{c}\u{feff}\u{3000}0X40000000000001 \u{1680}\u{202f}", 18014398509481984.0),
        ("4112563677976678.27512870", 4112563677976678.5),
        ("0X398eac0d85106b0000000\u{2001}\u{200a}\u{a0}", 4.3489075982990613e+24),
        ("0xa7", 167.0),
        ("-484.9220656921378331\u{9}\u{c}\u{2001}", -484.92206569213783),
        ("\u{9}", 0.0),
        ("N2", f64::NAN),
        ("0O400000000000000002", 9007199254740994.0),
        ("\u{16ba}\u{60de}\u{fbd0}\u{4a51}", f64::NAN),
        ("0o0001161626351767431637", 22018164067808160.0),
        ("-7185597577682165.49999999999", -7185597577682165.0),
        ("18061252319103891741E720605074499562\u{2001}", f64::INFINITY),
        ("\u{1f}49.55e0\u{2000}\u{2002}", f64::NAN),
        ("E32", f64::NAN),
        ("00010670x9955685255330", f64::NAN),
        ("\u{3000}\u{2004}0B00000", 0.0),
        ("+NaN", f64::NAN),
        ("\u{77b1}", f64::NAN),
        ("+436", 436.0),
        ("76.e774", f64::INFINITY),
        ("\u{9}\u{9}\u{200a}\u{a6bd}\u{1ada}\u{75d7}", f64::NAN),
        ("\u{2007}\u{b}", 0.0),
        ("0X2_1\u{202f}\u{a}\u{3000}", f64::NAN),
        ("00E\u{2009}\u{2008}\u{2005}", f64::NAN),
        ("\u{feff}\u{2004}\u{2029}+100000000000000040960.o0000000001", f64::NAN),
        ("-19970", -19970.0),
        ("1322744", 1322744.0),
        ("\u{1dc7}\u{63f7}\u{2ef2}", f64::NAN),
        ("0000835948686157424360", 835948686157424400.0),
        ("+e9", f64::NAN),
        ("1418084947236303192051558277913840866393E83", 1.4180849472363032e+122),
        ("4.5115e+150\u{2007}", 4.5115e+150),
        ("16177834975884473.000000001\u{1680}\u{2002}\u{205f}", 16177834975884474.0),
        ("+9277797667101958.4", 9277797667101958.0),
        ("6311492188293858313654735131106482459837", 6.311492188293859e+39),
        ("0b1", 1.0),
        ("\u{2005}\u{205f}\u{2006}.9\u{a}\u{a0}", 0.9),
        ("29897777084842788041.834\u{2002}\u{2009}", 29897777084842787000.0),
        ("", 0.0),
    ];

    /// `(string, parseFloat(string))`.
    #[rustfmt::skip]
    const PARSE_FLOAT: &[(&str, f64)] = &[
        ("3.5", 3.5),
        ("-0", -0.0),
        ("-0.0000", -0.0),
        ("+0", 0.0),
        ("1e", 1.0),
        ("1e+", 1.0),
        ("1e+x", 1.0),
        ("1e-", 1.0),
        ("1e-5", 0.00001),
        ("1e 5", 1.0),
        (".5x", 0.5),
        ("0x10", 0.0),
        ("-.5e-2x", -0.005),
        ("Infinity", f64::INFINITY),
        ("-Infinity", f64::NEG_INFINITY),
        ("+Infinity", f64::INFINITY),
        ("Infinityx", f64::INFINITY),
        ("Infinity5", f64::INFINITY),
        ("infinity", f64::NAN),
        ("Infinit", f64::NAN),
        ("-Infinit", f64::NAN),
        ("  \u{a} 2.75abc", 2.75),
        ("", f64::NAN),
        ("   ", f64::NAN),
        ("-", f64::NAN),
        ("+", f64::NAN),
        (".", f64::NAN),
        ("-.", f64::NAN),
        ("e5", f64::NAN),
        (".e5", f64::NAN),
        ("1.e5", 100000.0),
        ("5.", 5.0),
        ("5..", 5.0),
        ("5.5.5", 5.5),
        (".5.", 0.5),
        ("++1", f64::NAN),
        ("- 1", f64::NAN),
        ("-+1", f64::NAN),
        ("1_000", 1.0),
        ("1,000", 1.0),
        ("1e1000", f64::INFINITY),
        ("-1e1000", f64::NEG_INFINITY),
        ("1e-1000", 0.0),
        ("-1e-1000", -0.0),
        ("0.0000001", 1e-7),
        ("00012.50", 12.5),
        ("1.5e3e3", 1500.0),
        ("1.5E+3", 1500.0),
        ("1ee5", 1.0),
        ("1e5", 100000.0),
        ("NaN", f64::NAN),
        ("abc", f64::NAN),
        ("0b11", 0.0),
        ("0o17", 0.0),
        ("\u{feff}\u{3000} 7", 7.0),
        ("\u{180e}7", f64::NAN),
        ("7\u{180e}", 7.0),
        ("+.5", 0.5),
        ("9007199254740993", 9007199254740992.0),
        ("123abc", 123.0),
        ("12 34", 12.0),
        ("4.9e-324", 5e-324),
        ("2e-324", 0.0),
        ("3e-324", 5e-324),
        ("1.7976931348623159e308", f64::INFINITY),
        ("\u{ff11}\u{ff12}", f64::NAN),
        ("\u{663}", f64::NAN),
        ("1n", 1.0),
        ("1.5n", 1.5),
        ("-0x10", -0.0),
        ("-0e5", -0.0),
        ("-.0", -0.0),
        (".0", 0.0),
        ("0.1e-0", 0.1),
        ("1.7976931348623157e+308junk", 1.7976931348623157e+308),
        ("1e309", f64::INFINITY),
        ("12e", 12.0),
        ("12e-", 12.0),
        ("12E+3.5", 12000.0),
        ("\u{a0}-12.5e1", -125.0),
        // Pseudo-random inputs.
        ("\u{85}-.6381117667283e-241", f64::NAN),
        ("-1.669277112413768e-234", -1.669277112413768e-234),
        ("\u{3000}\u{2029}0099732.38218212927199445383", 99732.38218212927),
        ("\u{2006}640", 640.0),
        ("0O02061655_1", 0.0),
        ("52757342281534832", 52757342281534830.0),
        ("\u{2029}\u{1680}0o47364563065322755100", 0.0),
        (".29180520e316", f64::INFINITY),
        ("7.8E-499798474625023", 0.0),
        (" \u{2004}\u{2006}\u{d4a2}\u{902b}\u{46b3}\u{3000}", f64::NAN),
        ("0x4C2AAF2266E605782C78", 0.0),
        ("+Infinity", f64::INFINITY),
        ("\u{1f}2.5eIE218", f64::NAN),
        ("1", 1.0),
        ("27058746455836547487.948827554854079238\u{2029}\u{205f}\u{2007}", 27058746455836550000.0),
        ("0x000003b7aebbbe7aa5a\u{2004}", 0.0),
        ("000.2006877641303745\u{2008}\u{1680}", 0.2006877641303745),
        ("+0.152E-861", 0.0),
        ("f303n", f64::NAN),
        ("\u{202f}\u{2006}\u{2004}Infinitye5.", f64::INFINITY),
        ("454.5031200", 454.50312),
        ("0b11101110101111111\u{a}", 0.0),
        ("\u{a}\u{2005}\u{2004}4.6200000000000001065814\u{b}\u{2005}\u{9}", 4.62),
        ("\u{200c} 7", f64::NAN),
        ("+", f64::NAN),
        ("\u{2002}\u{2028}0954946719184434831451538e-05\u{2028}", 9549467191844348000.0),
        ("\u{2004}\u{3000}Eyo", f64::NAN),
        ("+1138415454662591851821163.24724", 1.1384154546625919e+24),
        ("9.00719925474099e+15\u{2008}", 9007199254740990.0),
        ("\u{200a}XaE ", f64::NAN),
        ("+37.", 37.0),
        ("\u{b}\u{2005}\u{b}9.1897", 9.1897),
        ("9007199254740997\u{205f}\u{2008}", 9007199254740996.0),
        ("\u{a}006", 6.0),
        ("0.0994999899999998\u{2008}", 0.0994999899999998),
        ("\u{2008}\u{b}\u{2007}-", f64::NAN),
        ("\u{feff}\u{2006}\u{2001}+38941342692911358\u{85}\u{2028}\u{202f}", 38941342692911360.0),
        ("\u{2005}\u{1680}\u{c}_-eEo.", f64::NAN),
        ("-92074790956639561e+312", f64::NEG_INFINITY),
        ("99999.99999\u{2007}\u{2006}\u{205f}", 99999.99999),
    ];

    /// `(string, radix, parseInt(string, radix))`.
    #[rustfmt::skip]
    const PARSE_INT: &[(&str, i32, f64)] = &[
        ("42", 0, 42.0),
        ("  42  ", 0, 42.0),
        ("-42", 0, -42.0),
        ("+42", 0, 42.0),
        ("-0", 0, -0.0),
        ("0", 0, 0.0),
        ("+0", 0, 0.0),
        ("", 0, f64::NAN),
        ("   ", 0, f64::NAN),
        ("-", 0, f64::NAN),
        ("+", 0, f64::NAN),
        ("0x1f", 0, 31.0),
        ("0X1F", 0, 31.0),
        ("0x1f", 16, 31.0),
        ("-0x1f", 0, -31.0),
        ("+0x1f", 16, 31.0),
        ("0x", 0, f64::NAN),
        ("0x", 16, f64::NAN),
        ("0xg", 0, f64::NAN),
        ("0x1f", 10, 0.0),
        ("0x1f", 36, 42819.0),
        ("0x1f", 34, 38197.0),
        ("010", 0, 10.0),
        ("010", 8, 8.0),
        ("010", 10, 10.0),
        ("08", 0, 8.0),
        ("08", 8, 0.0),
        ("1010", 2, 10.0),
        ("12", 2, 1.0),
        ("2", 2, f64::NAN),
        ("z", 36, 35.0),
        ("Z", 36, 35.0),
        ("zz", 36, 1295.0),
        ("z", 35, f64::NAN),
        ("10", 1, f64::NAN),
        ("10", 37, f64::NAN),
        ("10", -1, f64::NAN),
        ("10", 36, 36.0),
        ("10", 2, 2.0),
        ("3.99", 0, 3.0),
        ("-3.99", 0, -3.0),
        ("1e3", 0, 1.0),
        ("1e3", 16, 483.0),
        ("123abc", 0, 123.0),
        ("abc", 0, f64::NAN),
        ("abc", 16, 2748.0),
        ("Infinity", 0, f64::NAN),
        ("Infinity", 36, 1461559270678.0),
        ("NaN", 36, 30191.0),
        ("  \u{9}\u{a}-ff", 16, -255.0),
        ("- 1", 0, f64::NAN),
        ("--1", 0, f64::NAN),
        ("+-1", 0, f64::NAN),
        ("1_000", 0, 1.0),
        ("1n", 0, 1.0),
        ("9007199254740993", 0, 9007199254740992.0),
        ("9007199254740993", 10, 9007199254740992.0),
        ("9007199254740995", 10, 9007199254740996.0),
        ("18446744073709551616", 0, 18446744073709552000.0),
        ("123456789012345678901234567890", 0, 1.2345678901234568e+29),
        ("20000000000001", 16, 9007199254740992.0),
        ("20000000000003", 16, 9007199254740996.0),
        ("100000000000000000000000000000000000000000000000000001", 2, 9007199254740992.0),
        ("100000000000000000000000000000000000000000000000000011", 2, 9007199254740996.0),
        ("400000000000000001", 8, 9007199254740992.0),
        ("400000000000000003", 8, 9007199254740996.0),
        ("200000000001", 32, 72057594037927940.0),
        ("200000000003", 32, 72057594037927940.0),
        ("2000000000000000000000000002", 4, 36028797018963970.0),
        ("zzzzzzzzzzzzz", 36, 170581728179578200000.0),
        ("zzzzzzzzzzzzzzzzzzzz", 36, 1.3367494538843734e+31),
        ("2222222222222222222222222222222222222", 3, 450283905890997400.0),
        ("123456789abcdefghijklmnopqrstuvwxyz", 36, 8.684682361119716e+52),
        ("9999999999999999999999", 11, 7.326247444815579e+22),
        ("\u{a0}\u{feff}12", 0, 12.0),
        ("\u{180e}12", 0, f64::NAN),
        ("0x10", 0, 16.0),
        ("00x10", 0, 0.0),
        ("0 x10", 0, 0.0),
        ("-0x0", 0, -0.0),
        ("-0", 2, -0.0),
        ("-00", 36, -0.0),
        ("-z", 10, f64::NAN),
        ("12", 3, 5.0),
        ("\u{661}\u{662}", 10, f64::NAN),
        ("12", 2147483647, f64::NAN),
        ("12", -2147483648, f64::NAN),
        ("ff", 16, 255.0),
        ("FF", 16, 255.0),
        ("fF", 16, 255.0),
        ("1.9e30", 0, 1.0),
        ("077", 0, 77.0),
        ("0b11", 0, 0.0),
        ("0b11", 2, 0.0),
        ("0b11", 12, 1597.0),
        ("0o17", 0, 0.0),
        ("0o17", 25, 15032.0),
        ("7fffffff", 16, 2147483647.0),
        ("-80000000", 16, -2147483648.0),
        ("4294967296", 0, 4294967296.0),
        ("12\u{e9}", 0, 12.0),
        ("\u{e9}12", 0, f64::NAN),
        // Pseudo-random inputs.
        ("\u{1c}--00003f6e73540fdee50", 16, f64::NAN),
        ("\u{b}--0227130002088190257 1", 11, f64::NAN),
        ("00030865000000000000", 10, 30865000000000000.0),
        ("03tqP7G6uKW5bgpm258k8089VGGn6cuPE34", 33, 5.039636080394514e+50),
        ("\u{2003}\u{2029}0x211031200033211", 4, 0.0),
        ("33421042423033203202434\u{e9}", 5, 9007199254740994.0),
        ("0X000b4c34aaccadc4a_", 14, 0.0),
        ("+-0x0003e905936137d41\u{c}\u{2007}\u{2006}", 0, f64::NAN),
        ("-001101101111011001101001011000", 2, -230529624.0),
        ("--0X13214642801193854", 10, f64::NAN),
        ("23225309006134158", 0, 23225309006134160.0),
        ("\u{3000}\u{d}\u{202f}+-010111010011010011110101111010", 2, f64::NAN),
        ("\u{2002}\u{2029}\u{2008}000rvlpad7uk1q1", 32, 1008447134051731300.0),
        ("\u{2005}\u{2001}\u{85}+9khh2\u{e9}", 21, f64::NAN),
        ("\u{180e}480a1ace7e05hn", 20, f64::NAN),
        ("\u{c}\u{2028}-6656360261132612016", 7, -11363536395007846.0),
        ("-12e5", 8, -10.0),
        ("+00al5jcb09a5l425d302cg01", 22, 1.7019735473312145e+29),
        ("302695084714000961", 10, 302695084714000960.0),
        ("\u{2007}\u{2029}0x00e15e03a494645e4", 16, 1014963831983982100.0),
        ("--3h0ff0725iga89hb0b78db", 19, f64::NAN),
        ("3le5cd04gq64pl0h6d1sm7ohjc", 29, 1.358121153623887e+37),
        ("\u{2028}\u{1680}\u{205f}bpg4bmu23ts.", 32, 13282250483371964.0),
        ("000400000000000000033", 8, 9007199254741020.0),
        ("--a", 16, f64::NAN),
        ("5t2d3e17ria_", 33, 9007199254740961.0),
        ("G56A271EC24bCAb3", 17, 46705994524501190000.0),
        ("", 0, f64::NAN),
        ("--a72b6q9dg0kg2p3441", 27, f64::NAN),
        ("\u{202f}\u{202f}--6cqja9h89lf1", 27, f64::NAN),
        ("00002409500\u{e9}", 10, 2409500.0),
        ("00okdairgsrlh2uo3b9\u{e9}", 32, 2.9785536678355633e+25),
        ("\u{2007}+1a46F9bn45DIC", 24, 52008317931482370.0),
        ("\u{2009}\u{9}-0X11111101011111010", 2, -0.0),
        ("0nX46c", 16, 0.0),
        ("-j0gc13f95m955ahj98c7", 26, -1.4581544489654759e+28),
        ("+35701011444315775", 10, 35701011444315776.0),
        ("\u{c}\u{9}\u{b}4324013597168615369", 0, 4324013597168615400.0),
        ("--988d081a15d92c", 0, f64::NAN),
        ("+720939134326657", 0, 720939134326657.0),
    ];

    /// `(number, radix, number.toString(radix))`, except for the integers
    /// from 2^53 on in a radix other than 10, where the string is that of
    /// `BigInt(number).toString(radix)`: all the digits.
    #[rustfmt::skip]
    const TO_STRING_RADIX: &[(f64, u32, &str)] = &[
        (0.5, 2, "0.1"),
        (255.0, 16, "ff"),
        (-255.0, 2, "-11111111"),
        (0.1, 3, "0.0022002200220022002200220022002201"),
        (1e+21, 36, "5v1j4f4ds79m9s"),
        (0.0, 2, "0"),
        (-0.0, 16, "0"),
        (f64::NAN, 2, "NaN"),
        (f64::INFINITY, 16, "Infinity"),
        (f64::NEG_INFINITY, 36, "-Infinity"),
        (0.1, 2, "0.0001100110011001100110011001100110011001100110011001101"),
        (0.3333333333333333, 3, "0.1"),
        (0.6666666666666666, 3, "0.2"),
        (0.5, 10, "0.5"),
        (-1.5, 10, "-1.5"),
        (1e+21, 10, "1e+21"),
        (1e-7, 10, "1e-7"),
        (9007199254740992.0, 2, "100000000000000000000000000000000000000000000000000000"),
        (9007199254740994.0, 4, "200000000000000000000000002"),
        (9007199254740996.0, 16, "20000000000004"),
        (9007199254740991.0, 36, "2gosa7pa2gv"),
        (1e+21, 7, "5135235413265003022550266"),
        (1152921504606847000.0, 3, "21200101122222021102111220121112212101"),
        (-1.1805916207174113e+21, 9, "-11708574574581543623307"),
        (-1.5, 2, "-1.1"),
        (35.0, 36, "z"),
        (36.0, 36, "10"),
        (1.0, 2, "1"),
        (-1.0, 36, "-1"),
        (0.000001, 16, "0.000010c6f7a0b5ed8d"),
        (123.456, 8, "173.3513615237574734"),
        (255.5, 16, "ff.8"),
        (-7.75, 2, "-111.11"),
        (4294967295.0, 16, "ffffffff"),
        (4294967296.0, 32, "4000000"),
        (0.9999999999999999, 2, "0.11111111111111111111111111111111111111111111111111111"),
        (0.9999999999999999, 3, "0.222222222222222222222222222222222"),
        (0.9999999999999999, 36, "0.zzzzzzzzzza"),
        (0.30000000000000004, 5, "0.12222222222222222222223"),
        (123456789.12345679, 36, "21i3v9.4g"),
        (0.0009765625, 2, "0.0000000001"),
        (1e-10, 7, "0.0000000000012455202342600253"),
        (0.2, 5, "0.1"),
        (0.04, 5, "0.01"),
        (0.14285714285714285, 7, "0.1"),
        (-0.1, 16, "-0.1999999999999a"),
        (100.0, 3, "10201"),
        (1000000000000000.5, 12, "941a684881b854.6"),
        (4503599627370495.5, 36, "18ce53un18f.i"),
        (2251799813685247.8, 3, "101221021221221220201002022002121.2"),
        (0.3, 30, "0.9"),
        (1e+100, 36, "2hqbczu2ow57j46d371zzrpm03hnv97r2mqahencmlupg94n4h970fec9qpp0p69s"),
        (1e+100, 32, "4i9lkip9grt00000000000000000000000000000000000000000000000000000000"),
        // Pseudo-random inputs.
        (-1.6074637008709774e-18, 7, "-0.0000000000000000000006166501442340432"),
        (7.534, 28, "7.eqia8e9bboa"),
        (5056.46035498, 31, "583.e8cdf79q"),
        (0.30000000000000004, 11, "0.3333333333333336"),
        (949999900000000000.0, 11, "197471277053771868"),
        (72616500000000.0, 8, "2040553053772400"),
        (1e+165, 10, "1e+165"),
        (1.0000000000000004e+21, 4, "31203113021223130113132221200000000"),
        (2.492963963076255e+54, 31, "534fo864qorb3m12jc7sdk2h6p36ad8tuhei2"),
        (-64999999999999.984, 22, "-29iahi85739.le"),
        (9950000000000000000.0, 16, "8a1580485b230000"),
        (-100.0, 14, "-72"),
        (8.15e-19, 10, "8.15e-19"),
        (8.414999999999999e-14, 29, "0.0000000016bjeq835o6l"),
        (70933085141849040.0, 13, "15027862c5753876"),
        (852875.0, 4, "3100032023"),
        (-1e+21, 20, "-1aa70ca0000000000"),
        (-2312292026.0, 33, "-1q2purb"),
        (2499572909.0, 2, "10010100111111000111010010101101"),
        (5e-16, 18, "0.000000000000a775de0c3a2h6"),
        (-0.00000900935, 28, "-0.0005f1eec40ldoi"),
        (-9999995000010004.0, 9, "-53511035008202621"),
        (5.000000000000001e-10, 34, "0.000000q8ugtrsqksb"),
        (-0.00001, 3, "-0.00000000001202211101211210021122111222221"),
        (-255721031.0, 28, "-eo12lr"),
        (9788.55559737, 35, "7yn.jfl8allc"),
        (-0.22090530395507812, 5, "-0.102301310313441314222"),
        (7.868921437232898e+61, 12, "24b5b090a64922268503abb4880a3b30089a076a848980108967a50540"),
        (1.0000000000000004e+21, 10, "1.0000000000000004e+21"),
        (-219191213994392260.0, 19, "-540bh68b6ic7ah"),
        (-603.20412, 24, "-113.4ldi2jb1ec"),
        (1225214546.0, 10, "1225214546"),
        (1.5, 28, "1.e"),
        (1.0000000000000002e+22, 3, "10101101120122002111101201110222101101212200200"),
        (1.0228642715908958e+21, 34, "ckl133q1csv47a"),
        (-9.999951e-9, 10, "-9.999951e-9"),
        (31636275371960908.0, 31, "17iguhj1b8ku"),
        (452.6708984375, 26, "ha.hbdicfb9jd"),
        (9.99499999e+22, 12, "220a285a5660b511191768"),
        (1.0000000000000004e+22, 35, "2ej96cy9g0lu3hy"),
    ];

    /// `(number, digits, number.toFixed(digits))`.
    #[rustfmt::skip]
    const TO_FIXED: &[(f64, u32, &str)] = &[
        (1.005, 2, "1.00"),
        (1.45, 1, "1.4"),
        (8.345, 2, "8.35"),
        (0.5, 0, "1"),
        (1.5, 0, "2"),
        (2.5, 0, "3"),
        (-2.5, 0, "-3"),
        (-0.5, 0, "-1"),
        (-1.5, 0, "-2"),
        (0.49999999999999994, 0, "0"),
        (-1e-7, 2, "-0.00"),
        (-0.0, 2, "0.00"),
        (0.0, 0, "0"),
        (0.0, 2, "0.00"),
        (123.456, 2, "123.46"),
        (0.004, 2, "0.00"),
        (1.23e-10, 2, "0.00"),
        (2.34, 1, "2.3"),
        (2.35, 1, "2.4"),
        (2.55, 1, "2.5"),
        (-2.34, 1, "-2.3"),
        (12345.6789, 0, "12346"),
        (12345.6789, 1, "12345.7"),
        (12345.6789, 6, "12345.678900"),
        (123000000000000000000.0, 2, "123000000000000000000.00"),
        (6.02e+23, 50, "6.02e+23"),
        (1e+21, 2, "1e+21"),
        (-1e+21, 2, "-1e+21"),
        (1.5e+21, 5, "1.5e+21"),
        (999999999999999900000.0, 2, "999999999999999868928.00"),
        (1000000000000000100.0, 0, "1000000000000000128"),
        (123456789012345680000.0, 1, "123456789012345683968.0"),
        (0.000001, 7, "0.0000010"),
        (0.1, 20, "0.10000000000000000555"),
        (0.1, 55, "0.1000000000000000055511151231257827021181583404541015625"),
        (0.30000000000000004, 17, "0.30000000000000004"),
        (5e-324, 2, "0.00"),
        (1.7976931348623157e+308, 2, "1.7976931348623157e+308"),
        (f64::NAN, 2, "NaN"),
        (f64::INFINITY, 2, "Infinity"),
        (f64::NEG_INFINITY, 0, "-Infinity"),
        (0.125, 2, "0.13"),
        (0.375, 2, "0.38"),
        (0.625, 2, "0.63"),
        (1.25, 1, "1.3"),
        (9.995, 2, "9.99"),
        (0.9995, 3, "1.000"),
        (99.99, 1, "100.0"),
        (0.05, 1, "0.1"),
        (0.045, 2, "0.04"),
        (10.0, 0, "10"),
        (100.0, 2, "100.00"),
        (1e-10, 10, "0.0000000001"),
        (1e-10, 9, "0.000000000"),
        (5e-10, 9, "0.000000001"),
        (4.9e-10, 9, "0.000000000"),
        (-5e-10, 9, "-0.000000001"),
        (0.99, 1, "1.0"),
        (0.95, 1, "0.9"),
        (-0.95, 0, "-1"),
        (0.5, 1, "0.5"),
        (0.25, 1, "0.3"),
        (0.75, 1, "0.8"),
        (100000000000000000000.0, 3, "100000000000000000000.000"),
        (9007199254740992.0, 1, "9007199254740992.0"),
        (4.35, 1, "4.3"),
        (1.0000000000000002, 16, "1.0000000000000002"),
        (1.0000000000000002, 15, "1.000000000000000"),
        (9.5367431640625e-7, 20, "0.00000095367431640625"),
        (9.5367431640625e-7, 19, "0.0000009536743164063"),
        (9.5367431640625e-7, 6, "0.000001"),
        // Pseudo-random inputs.
        (-3.73345299155074e-208, 10, "-0.0000000000"),
        (84.0, 0, "84"),
        (1.0231763283403755e+169, 2, "1.0231763283403755e+169"),
        (-8.411775e-18, 23, "-0.00000000000000000841178"),
        (1.0000000000000004e+256, 2, "1.0000000000000004e+256"),
        (1.5499999999999993e-17, 3, "0.000"),
        (1.7499575917404362e+254, 13, "1.7499575917404362e+254"),
        (275.6445, 0, "276"),
        (9.9999999999999e-10, 50, "0.00000000099999999999998992931908768319083924414059"),
        (2135.3974645, 42, "2135.397464499999841791577637195587158203125000"),
        (-6.425000000000002e-16, 5, "-0.00000"),
        (-1.4456796603088463e+172, 26, "-1.4456796603088463e+172"),
        (-1e+22, 3, "-1e+22"),
        (-237806801080413660.0, 10, "-237806801080413664.0000000000"),
        (-8.879729860560417e+307, 2, "-8.879729860560417e+307"),
        (-194.00497545, 3, "-194.005"),
        (1.2092665556748563e+35, 0, "1.2092665556748563e+35"),
        (74.704963, 3, "74.705"),
        (-6447.2, 21, "-6447.199999999999818101060"),
        (2.9476119866624636e-152, 42, "0.000000000000000000000000000000000000000000"),
        (3.7937426797227515e-197, 2, "0.00"),
        (5e-7, 5, "0.00000"),
        (9007199254740998.0, 2, "9007199254740998.00"),
        (-7.572438005405986e-280, 10, "-0.0000000000"),
        (-9.999999999990003, 0, "-10"),
        (1.3820364235812032e+285, 20, "1.3820364235812032e+285"),
        (1.5, 5, "1.50000"),
        (4.096511582750483e+59, 5, "4.096511582750483e+59"),
        (0.0004585, 3, "0.000"),
        (0.21393263339996338, 2, "0.21"),
        (-252.5598864, 5, "-252.55989"),
        (9007199254740994.0, 8, "9007199254740994.00000000"),
        (-4999.999999999999, 0, "-5000"),
        (1.0000000000000001e-271, 2, "0.00"),
        (-5354508010667326.0, 10, "-5354508010667326.0000000000"),
        (1.0000000000000002e-304, 21, "0.000000000000000000000"),
        (-9.999999995e+28, 20, "-9.999999995e+28"),
        (1.6738264428328485e+65, 0, "1.6738264428328485e+65"),
        (849999.9999999999, 5, "850000.00000"),
        (-9.999999999999993e+27, 35, "-9.999999999999993e+27"),
    ];

    /// `(number, digits, number.toExponential(digits))`; `None` is
    /// `undefined`.
    #[rustfmt::skip]
    const TO_EXPONENTIAL: &[(f64, Option<u32>, &str)] = &[
        (77.1234, None, "7.71234e+1"),
        (77.1234, Some(4), "7.7123e+1"),
        (77.1234, Some(2), "7.71e+1"),
        (77.0, None, "7.7e+1"),
        (123456.0, Some(2), "1.23e+5"),
        (0.0, None, "0e+0"),
        (0.0, Some(0), "0e+0"),
        (0.0, Some(2), "0.00e+0"),
        (-0.0, Some(1), "0.0e+0"),
        (-0.0, None, "0e+0"),
        (1.0, None, "1e+0"),
        (1.0, Some(0), "1e+0"),
        (10.0, Some(0), "1e+1"),
        (25.0, Some(0), "3e+1"),
        (35.0, Some(0), "4e+1"),
        (2.5, Some(0), "3e+0"),
        (0.5, Some(0), "5e-1"),
        (1.5, Some(0), "2e+0"),
        (9.5, Some(0), "1e+1"),
        (99.5, Some(1), "1.0e+2"),
        (0.000001, None, "1e-6"),
        (1e+21, None, "1e+21"),
        (1.7976931348623157e+308, None, "1.7976931348623157e+308"),
        (5e-324, None, "5e-324"),
        (5e-324, Some(2), "4.94e-324"),
        (5e-324, Some(40), "4.9406564584124654417656879286822137236506e-324"),
        (123.456, Some(10), "1.2345600000e+2"),
        (-1.5e-7, Some(3), "-1.500e-7"),
        (0.1, Some(20), "1.00000000000000005551e-1"),
        (f64::NAN, Some(2), "NaN"),
        (f64::NAN, None, "NaN"),
        (f64::INFINITY, None, "Infinity"),
        (f64::NEG_INFINITY, Some(5), "-Infinity"),
        (3.7352371215820312, None, "3.7352371215820312e+0"),
        (999949000000000.2, None, "9.999490000000002e+14"),
        (25.731399536132812, None, "2.5731399536132812e+1"),
        (1.45, Some(1), "1.4e+0"),
        (1.25, Some(1), "1.3e+0"),
        (1.35, Some(1), "1.4e+0"),
        (0.00015, Some(0), "1e-4"),
        (12345.0, Some(3), "1.235e+4"),
        (-12345.0, Some(3), "-1.235e+4"),
        (0.30000000000000004, None, "3.0000000000000004e-1"),
        (0.30000000000000004, Some(16), "3.0000000000000004e-1"),
        (123456789.0, Some(0), "1e+8"),
        (999999.0, Some(2), "1.00e+6"),
        (0.999999, Some(2), "1.00e+0"),
        (1e+23, Some(0), "1e+23"),
        (1e+23, Some(22), "9.9999999999999991611392e+22"),
        (9007199254740992.0, None, "9.007199254740992e+15"),
        (9007199254740992.0, Some(15), "9.007199254740992e+15"),
        (-0.00000123, None, "-1.23e-6"),
        (4.35, Some(1), "4.3e+0"),
        (1e-7, Some(0), "1e-7"),
        (1e+100, Some(3), "1.000e+100"),
        // Pseudo-random inputs.
        (0.00001, None, "1e-5"),
        (0.0075463056564331055, Some(21), "7.546305656433105468750e-3"),
        (321.0, None, "3.21e+2"),
        (-3.869098019975716e-44, None, "-3.869098019975716e-44"),
        (872.0354441, None, "8.720354441e+2"),
        (-1.0000000000000001e+123, Some(21), "-1.000000000000000124494e+123"),
        (-8.171769868990214e-90, Some(2), "-8.17e-90"),
        (1e+22, None, "1e+22"),
        (93640954049360450.0, Some(10), "9.3640954049e+16"),
        (-9752.62285851, Some(54), "-9.752622858509999787202104926109313964843750000000000000e+3"),
        (-1.4501460567791799e+174, Some(17), "-1.45014605677917989e+174"),
        (8713917390697621.0, None, "8.713917390697621e+15"),
        (28.5, None, "2.85e+1"),
        (5.52, Some(12), "5.520000000000e+0"),
        (6297.61328125, Some(1), "6.3e+3"),
        (-1.9681666071668073e-131, Some(0), "-2e-131"),
        (-3.058532408772593e+155, None, "-3.058532408772593e+155"),
        (1.0000000000000003e-102, Some(21), "1.000000000000000329304e-102"),
        (-2232800461022352000.0, None, "-2.232800461022352e+18"),
        (-0.0010996805503964424, Some(2), "-1.10e-3"),
        (-3.7170667275869734e+41, Some(21), "-3.717066727586973412163e+41"),
        (-9.552693726918293e+237, Some(1), "-9.6e+237"),
        (-3.633349545890578e-108, Some(10), "-3.6333495459e-108"),
        (7.184826741314152e+267, Some(5), "7.18483e+267"),
        (14883016765150345000.0, None, "1.4883016765150345e+19"),
        (-1.3259654672177585e+92, Some(3), "-1.326e+92"),
        (9.516523835237634e-260, None, "9.516523835237634e-260"),
        (9.5, Some(9), "9.500000000e+0"),
        (8431.169, Some(0), "8e+3"),
        (129.576369, Some(5), "1.29576e+2"),
        (-6.0726386, None, "-6.0726386e+0"),
        (3.650957387002925e-308, Some(0), "4e-308"),
        (-784.4489622, None, "-7.844489622e+2"),
        (2.67886810796257e-309, Some(5), "2.67887e-309"),
        (9.5, None, "9.5e+0"),
        (1.9774254088233264e+129, Some(2), "1.98e+129"),
        (1563307919698914600.0, Some(10), "1.5633079197e+18"),
        (953.0, Some(5), "9.53000e+2"),
        (-2393171883.0, None, "-2.393171883e+9"),
        (-661.0, Some(1), "-6.6e+2"),
    ];

    /// `(number, precision, number.toPrecision(precision))`.
    #[rustfmt::skip]
    const TO_PRECISION: &[(f64, u32, &str)] = &[
        (5.123456, 5, "5.1235"),
        (5.123456, 2, "5.1"),
        (5.123456, 1, "5"),
        (0.000123, 5, "0.00012300"),
        (0.000123, 2, "0.00012"),
        (0.000123, 1, "0.0001"),
        (123000.0, 2, "1.2e+5"),
        (1.45, 2, "1.4"),
        (1.25, 2, "1.3"),
        (1.35, 2, "1.4"),
        (0.0, 1, "0"),
        (0.0, 3, "0.00"),
        (-0.0, 2, "0.0"),
        (123456.0, 2, "1.2e+5"),
        (123456.0, 6, "123456"),
        (123456.0, 7, "123456.0"),
        (0.000001, 1, "0.000001"),
        (1e-7, 1, "1e-7"),
        (0.00000123, 2, "0.0000012"),
        (1.23e-7, 2, "1.2e-7"),
        (1e+21, 21, "1.00000000000000000000e+21"),
        (1e+21, 22, "1000000000000000000000"),
        (1e+21, 1, "1e+21"),
        (99.99, 3, "100"),
        (99.99, 2, "1.0e+2"),
        (99.99, 4, "99.99"),
        (9.5, 1, "1e+1"),
        (0.95, 1, "0.9"),
        (2.5, 1, "3"),
        (25.0, 1, "3e+1"),
        (15.0, 1, "2e+1"),
        (35.0, 1, "4e+1"),
        (5e-324, 3, "4.94e-324"),
        (1.7976931348623157e+308, 5, "1.7977e+308"),
        (f64::NAN, 3, "NaN"),
        (f64::INFINITY, 3, "Infinity"),
        (f64::NEG_INFINITY, 1, "-Infinity"),
        (-1.5, 3, "-1.50"),
        (0.1, 25, "0.1000000000000000055511151"),
        (1e-7, 3, "1.00e-7"),
        (0.00001, 3, "0.0000100"),
        (-0.000001234, 2, "-0.0000012"),
        (0.000001, 2, "0.0000010"),
        (9.9999e-7, 2, "0.0000010"),
        (9.9999e-7, 6, "9.99990e-7"),
        (999999.5, 6, "1.00000e+6"),
        (999999.4, 6, "999999"),
        (0.9999995, 6, "1.00000"),
        (12345.0, 4, "1.235e+4"),
        (-12345.0, 4, "-1.235e+4"),
        (1.0, 1, "1"),
        (10.0, 1, "1e+1"),
        (10.0, 2, "10"),
        (10.0, 3, "10.0"),
        (100.0, 1, "1e+2"),
        (100000.0, 6, "100000"),
        (100000.0, 5, "1.0000e+5"),
        (0.30000000000000004, 17, "0.30000000000000004"),
        (0.30000000000000004, 16, "0.3000000000000000"),
        (9007199254740992.0, 16, "9007199254740992"),
        (9007199254740992.0, 17, "9007199254740992.0"),
        (4.35, 2, "4.3"),
        (1.0000000000000002, 17, "1.0000000000000002"),
        (1.0000000000000002, 16, "1.000000000000000"),
        // Pseudo-random inputs.
        (0.8352842330932617, 3, "0.835"),
        (9007199254741000.0, 5, "9.0072e+15"),
        (-9007199254740994.0, 2, "-9.0e+15"),
        (623.3328021, 1, "6e+2"),
        (-6.526978836804977e+297, 51, "-6.52697883680497741681302660158904097198178795197096e+297"),
        (6527.7, 13, "6527.700000000"),
        (-249.0, 47, "-249.00000000000000000000000000000000000000000000"),
        (860.0, 17, "860.00000000000000"),
        (11212.4921875, 40, "11212.49218750000000000000000000000000000"),
        (9007199254740994.0, 5, "9.0072e+15"),
        (-9.999999999999999e-223, 16, "-9.999999999999999e-223"),
        (1.2257826, 16, "1.225782600000000"),
        (6.4789031, 22, "6.478903100000000137015"),
        (5000000000.0, 10, "5000000000"),
        (0.00005, 3, "0.0000500"),
        (1637.11, 1, "2e+3"),
        (39767950.0, 17, "39767950.000000000"),
        (9.9999e-23, 3, "1.00e-22"),
        (1.4899321366078194e-42, 1, "1e-42"),
        (-9.433431647049579e-197, 17, "-9.4334316470495787e-197"),
        (8.7726753653034e-301, 2, "8.8e-301"),
        (-8.712128891390233e-290, 1, "-9e-290"),
        (8.426249999999999e-13, 17, "8.4262499999999986e-13"),
        (66198236772860616.0, 12, "6.61982367729e+16"),
        (486604526.0, 3, "4.87e+8"),
        (-473.0, 22, "-473.0000000000000000000"),
        (1.1567718450120693e+299, 3, "1.16e+299"),
        (5e-324, 44, "4.9406564584124654417656879286822137236505980e-324"),
        (181.22166357022033, 2, "1.8e+2"),
        (0.00001, 1, "0.00001"),
        (-0.00006853095, 2, "-0.000069"),
        (9007199254740988.0, 1, "9e+15"),
        (-2.663550588460286e-309, 16, "-2.663550588460286e-309"),
        (0.00001, 2, "0.000010"),
        (0.0009149999999999998, 16, "0.0009149999999999998"),
        (-1488956368.0, 22, "-1488956368.000000000000"),
        (9007199254740991.0, 17, "9007199254740991.0"),
        (13089530564524700.0, 17, "13089530564524700"),
        (62.858489990234375, 1, "6e+1"),
        (-5.096889082765791e-86, 21, "-5.09688908276579084401e-86"),
    ];

    #[test]
    fn string_to_number_agrees_with_node() {
        for &(text, expected) in STRING_TO_NUMBER {
            assert_same(number(text), expected, &format!("Number({text:?})"));
        }
    }

    #[test]
    fn parse_float_agrees_with_node() {
        for &(text, expected) in PARSE_FLOAT {
            assert_same(float(text), expected, &format!("parseFloat({text:?})"));
        }
    }

    #[test]
    fn parse_int_agrees_with_node() {
        for &(text, radix, expected) in PARSE_INT {
            assert_same(
                int(text, radix),
                expected,
                &format!("parseInt({text:?}, {radix})"),
            );
        }
    }

    #[test]
    fn number_to_string_radix_agrees_with_node() {
        for &(value, radix, expected) in TO_STRING_RADIX {
            assert_eq!(
                number_to_string_radix(value, radix),
                expected,
                "({value:?}).toString({radix})"
            );
        }
    }

    #[test]
    fn to_fixed_agrees_with_node() {
        for &(value, digits, expected) in TO_FIXED {
            assert_eq!(
                to_fixed(value, digits),
                expected,
                "({value:?}).toFixed({digits})"
            );
        }
    }

    #[test]
    fn to_exponential_agrees_with_node() {
        for &(value, digits, expected) in TO_EXPONENTIAL {
            assert_eq!(
                to_exponential(value, digits),
                expected,
                "({value:?}).toExponential({digits:?})"
            );
        }
    }

    #[test]
    fn to_precision_agrees_with_node() {
        for &(value, precision, expected) in TO_PRECISION {
            assert_eq!(
                to_precision(value, precision),
                expected,
                "({value:?}).toPrecision({precision})"
            );
        }
    }

    // ----- Properties over pseudo-random numbers -----

    #[test]
    fn printed_numbers_parse_back_to_themselves() {
        let mut random = Random(0x9E37_79B9_7F4A_7C15);
        for _ in 0..3000 {
            let value = random.finite();
            if value == 0.0 {
                continue;
            }
            let shortest = to_exponential(value, None);
            assert_same(number(&shortest), value, &shortest);
            assert_same(float(&shortest), value, &shortest);
            // 17 significant digits identify any number.
            let seventeen = to_precision(value, 17);
            assert_same(number(&seventeen), value, &seventeen);
            let sixteen_more = to_exponential(value, Some(16));
            assert_same(number(&sixteen_more), value, &sixteen_more);
            let plain = crate::number_to_string(value);
            assert_same(number(&plain), value, &plain);
            assert_same(float(&plain), value, &plain);
            // And so do all the digits there are.
            let all = to_precision(value, 100);
            assert_same(number(&all), value, &all);
            if value.abs() < 1e21 && value.abs() > 1e-80 {
                let fixed = to_fixed(value, 100);
                assert_same(number(&fixed), value, &fixed);
            }
        }
    }

    #[test]
    fn shortest_digits_are_the_shortest() {
        // One digit less no longer identifies the number, whichever way it
        // is rounded.
        let mut random = Random(0x5DEE_CE66_D1CE_4E5D);
        for _ in 0..3000 {
            let value = random.finite().abs();
            let (digits, exponent) = shortest_digits(value);
            assert!((1..=17).contains(&digits.len()), "{value:e}");
            assert_ne!(digits.first(), Some(&0), "{value:e}");
            if digits.len() > 1 {
                assert_ne!(digits.last(), Some(&0), "{value:e}");
                let shorter = digits.len() - 1;
                let mut down = String::new();
                push_scientific(&mut down, digits.get(..shorter).unwrap(), exponent);
                assert!(!same(number(&down), value), "{down} for {value:e}");
                let up = to_exponential(value, Some(shorter as u32 - 1));
                assert!(!same(number(&up), value), "{up} for {value:e}");
            }
        }
    }

    /// The digits of a formatted number without sign, point, leading zeros
    /// and exponent.
    fn bare_digits(text: &str) -> String {
        let mantissa = text.split('e').next().unwrap();
        let digits: String = mantissa.chars().filter(char::is_ascii_digit).collect();
        digits.trim_start_matches('0').to_string()
    }

    #[test]
    fn the_three_formats_agree_on_the_digits() {
        let mut random = Random(0xDEAD_BEEF_0BAD_F00D);
        for _ in 0..3000 {
            let value = random.finite();
            if value == 0.0 {
                continue;
            }
            let precision = 1 + random.below(100) as u32;
            let by_precision = to_precision(value, precision);
            let by_exponent = to_exponential(value, Some(precision - 1));
            assert_eq!(
                bare_digits(&by_precision),
                bare_digits(&by_exponent),
                "({value:e}).toPrecision({precision})"
            );
            assert_eq!(by_precision.starts_with('-'), value < 0.0);
            assert_eq!(by_exponent.starts_with('-'), value < 0.0);

            // toFixed keeps the same digits when it keeps as many: a number
            // in [1, 10) with f digits after the point has f + 1.
            let unit = random.below(9_000_000) as f64 / 1_000_000.0 + 1.0;
            let fixed = to_fixed(unit, precision - 1);
            let by_precision = to_precision(unit, precision);
            if !fixed.starts_with("10") {
                assert_eq!(fixed, by_precision, "{unit}");
            }
        }
    }

    #[test]
    fn radix_strings_parse_back_to_the_number() {
        let mut random = Random(0x0DDB_A11C_0FFE_E000);
        for _ in 0..2000 {
            let radix = 2 + random.below(35) as u32;
            // Any integer up to 2^53 in any radix.
            let integer = (1 + (random.below(1 << 53) >> random.below(53))) as f64;
            let text = number_to_string_radix(-integer, radix);
            assert_same(int(&text, radix as i32), -integer, &text);
            // Any larger number in radix 10 and in the powers of two, where
            // both directions are exact.
            let large = random.finite();
            if large.abs() >= TWO_POW_53 {
                for radix in [2, 4, 8, 16, 32] {
                    let text = number_to_string_radix(large, radix);
                    assert_same(int(&text, radix as i32), large, &text);
                }
                let (digits, exponent) = shortest_digits(large.abs());
                let mut decimal = String::new();
                push_digits(&mut decimal, &digits);
                let zeros = exponent as usize + 1 - digits.len();
                decimal.extend(std::iter::repeat_n('0', zeros));
                assert_same(int(&decimal, 10), large.abs(), &decimal);
            }
        }
    }

    // ----- Robustness -----

    #[test]
    fn parsers_take_any_code_units_without_panicking() {
        let mut random = Random(0xC0FF_EE00_DEAD_C0DE);
        // Units that the grammars know, to get past their first steps.
        let alphabet = units("0123456789abcdefxXoObBeE+-._n \t\u{a0}\u{feff}Infinity");
        for round in 0..30_000 {
            let len = random.below(40) as usize;
            let text: Vec<u16> = (0..len)
                .map(|_| match random.below(8) {
                    // Any unit, lone surrogates included.
                    0 => random.next() as u16,
                    1 => 0xD800 + random.below(0x800) as u16,
                    _ => alphabet[random.below(alphabet.len() as u64) as usize],
                })
                .collect();
            let radix = match round % 4 {
                0 => 0,
                1 => random.below(40) as i32 - 2,
                2 => random.next() as i32,
                _ => 16,
            };
            let whole = string_to_number(&text);
            let prefix = parse_float(&text);
            let integer = parse_int(&text, radix);
            // What the whole string is, a decimal prefix of it is too,
            // unless the string is empty or a prefixed integer.
            let trimmed = trim_end(trim_start(&text));
            let prefixed = matches!(
                trimmed.get(1).copied().and_then(unit_char),
                Some('x' | 'X' | 'o' | 'O' | 'b' | 'B')
            );
            if !whole.is_nan() && !trimmed.is_empty() && !prefixed {
                assert!(same(whole, prefix), "{text:?}");
            }
            // An integer is never between two integers.
            assert!(integer.is_nan() || integer.is_infinite() || integer.fract() == 0.0);
        }
    }

    #[test]
    fn parsers_take_very_long_and_extreme_literals() {
        let nines = "9".repeat(5000);
        assert_same(number(&nines), f64::INFINITY, "5000 nines");
        assert_same(float(&nines), f64::INFINITY, "5000 nines");
        for radix in [0, 10, 11, 16, 32, 36] {
            assert_same(int(&nines, radix), f64::INFINITY, "5000 nines");
        }
        let negative = format!("-{nines}");
        assert_same(number(&negative), f64::NEG_INFINITY, "-5000 nines");
        assert_same(int(&negative, 13), f64::NEG_INFINITY, "-5000 nines");

        // 5000 digits whose value is ordinary.
        let almost_one = format!("0.{nines}");
        assert_same(number(&almost_one), 1.0, "0.999…");
        assert_same(float(&almost_one), 1.0, "0.999…");
        let scaled = format!("{nines}e-5000");
        assert_same(number(&scaled), 1.0, "999…e-5000");
        let tiny = format!("0.{}1e5001", "0".repeat(5000));
        assert_same(number(&tiny), 1.0, "0.000…1e5001");
        let zeros = format!("{}7.5", "0".repeat(5000));
        assert_same(number(&zeros), 7.5, "leading zeros");
        assert_same(float(&zeros), 7.5, "leading zeros");
        assert_same(int(&zeros, 0), 7.0, "leading zeros");
        let padded = format!("{}7.5{}", " ".repeat(5000), "\n".repeat(5000));
        assert_same(number(&padded), 7.5, "white space");

        // Exponents far outside any range.
        assert_same(number("1e999999999999"), f64::INFINITY, "huge exponent");
        assert_same(
            number("-1e999999999999"),
            f64::NEG_INFINITY,
            "huge exponent",
        );
        assert_same(number("1e-999999999999"), 0.0, "huge negative exponent");
        assert_same(number("-1e-999999999999"), -0.0, "huge negative exponent");
        assert_same(number("0e999999999999"), 0.0, "zero with a huge exponent");
        assert_same(
            number("0.0e-999999999999"),
            0.0,
            "zero with a huge exponent",
        );
        assert_same(float("1e999999999999x"), f64::INFINITY, "huge exponent");
        assert_same(float("-1e-999999999999x"), -0.0, "huge negative exponent");
        let exponent = format!("1e{nines}");
        assert_same(number(&exponent), f64::INFINITY, "5000 exponent digits");
        let exponent = format!("1e-{nines}");
        assert_same(number(&exponent), 0.0, "5000 exponent digits");
        let exponent = format!("0e{nines}");
        assert_same(number(&exponent), 0.0, "5000 exponent digits");
        let exponent = format!("1e+{}5", "0".repeat(5000));
        assert_same(number(&exponent), 100000.0, "exponent with leading zeros");
        // The digits and the exponent cancel out.
        let cancel = format!("1{}e-5000", "0".repeat(5000));
        assert_same(number(&cancel), 1.0, "1000…e-5000");
        let cancel = format!("0.{}1e+5000", "0".repeat(4999));
        assert_same(number(&cancel), 1.0, "0.000…1e+5000");

        // Prefixed integers of 5000 digits.
        for (prefix, digit) in [("0x", "f"), ("0o", "7"), ("0b", "1")] {
            let long = format!("{prefix}{}", digit.repeat(5000));
            assert_same(number(&long), f64::INFINITY, prefix);
            assert_same(float(&long), 0.0, prefix);
            let zeros = format!("{prefix}{}{digit}", "0".repeat(5000));
            assert!(number(&zeros) >= 1.0, "{prefix}");
        }

        // Lone surrogates anywhere.
        for text in [
            &[0xD800][..],
            &[0xDC00, 0x31],
            &[0x31, 0xDBFF],
            &[0x2D, 0xD800],
            &[0x30, 0x78, 0xDFFF],
            &[0x31, 0x65, 0xD800, 0x31],
            &[0x20, 0xD800, 0x20],
        ] {
            assert!(string_to_number(text).is_nan());
            let _ = parse_float(text);
            let _ = parse_int(text, 0);
            let _ = parse_int(text, 36);
        }
    }

    #[test]
    fn formatters_take_any_number_and_any_argument_without_panicking() {
        let mut random = Random(0xB16B_00B5_CAFE_F00D);
        let mut values = vec![
            0.0,
            -0.0,
            f64::NAN,
            f64::INFINITY,
            f64::NEG_INFINITY,
            MAX,
            -MAX,
            MIN_SUBNORMAL,
            -MIN_SUBNORMAL,
            f64::MIN_POSITIVE,
            f64::from_bits(0x000F_FFFF_FFFF_FFFF),
            TWO_POW_53,
            TWO_POW_53 - 1.0,
            1e21,
            1e21 - 131072.0,
            0.5,
            1.0 - f64::EPSILON / 2.0,
        ];
        values.extend((0..300).map(|_| f64::from_bits(random.next())));
        for value in values {
            for argument in [0, 1, 2, 9, 10, 16, 17, 36, 37, 99, 100, 101, 1000, u32::MAX] {
                let radix = number_to_string_radix(value, argument);
                let fixed = to_fixed(value, argument);
                let exponential = to_exponential(value, Some(argument));
                let precision = to_precision(value, argument);
                for text in [&radix, &fixed, &exponential, &precision] {
                    assert!(!text.is_empty() && text.is_ascii(), "{text:?}");
                    assert_eq!(text.starts_with('-'), value < 0.0, "{text:?}");
                }
            }
            assert!(!to_exponential(value, None).is_empty());
        }
    }

    // ----- The exact arithmetic underneath -----

    fn digit_string(digits: &[u8]) -> String {
        let mut text = String::new();
        push_digits(&mut text, digits);
        text
    }

    #[test]
    fn big_integers_multiply_divide_and_print() {
        assert!(BigUint::from_u64(0).is_zero());
        assert!(BigUint::from_u64(0).into_digits(10).is_empty());
        assert_eq!(
            digit_string(&BigUint::from_u64(u64::MAX).into_digits(10)),
            u64::MAX.to_string()
        );
        assert_eq!(
            digit_string(&BigUint::from_u64(u64::MAX).into_digits(16)),
            "f".repeat(16)
        );
        assert_eq!(
            digit_string(&BigUint::from_u64(1_000_000_000).into_digits(10)),
            "1000000000"
        );

        let mut big = BigUint::from_u64(1);
        big.mul_pow(2, 64);
        assert_eq!(big.limbs, [0, 0, 1]);
        let mut big = BigUint::from_u64(1);
        big.mul_pow(2, 200);
        assert_eq!(
            digit_string(&big.into_digits(10)),
            "1606938044258990275541962092341162602522202993782792835301376"
        );
        let mut big = BigUint::from_u64(1);
        big.mul_pow(10, 30);
        assert_eq!(big.div_rem_small(7), 1);
        // (10^30 - 1) / 7 = 142857 repeated five times.
        assert_eq!(digit_string(&big.into_digits(10)), "142857".repeat(5));
        let mut big = BigUint::from_u64(12345);
        big.mul_pow(5, 40);
        big.mul_pow(2, 40);
        assert_eq!(
            digit_string(&big.into_digits(10)),
            format!("12345{}", "0".repeat(40))
        );
        let mut big = BigUint::from_u64(u64::MAX);
        big.mul_small(0);
        assert!(big.is_zero());

        assert_eq!(largest_power(2), (1 << 31, 31));
        assert_eq!(largest_power(5), (1_220_703_125, 13));
        assert_eq!(largest_power(10), (1_000_000_000, 9));
        assert_eq!(largest_power(36), (2_176_782_336, 6));
    }

    #[test]
    fn exact_decimal_expansions() {
        let exact = |value: f64| {
            let exact = ExactDecimal::new(value);
            (digit_string(&exact.digits), exact.point)
        };
        assert_eq!(exact(1.0), ("1".to_string(), 1));
        assert_eq!(exact(0.5), ("5".to_string(), 0));
        assert_eq!(exact(0.0625), ("625".to_string(), -1));
        assert_eq!(exact(1e22), ("1".to_string(), 23));
        assert_eq!(exact(1e23), ("99999999999999991611392".to_string(), 23));
        assert_eq!(
            exact(0.1),
            (
                "1000000000000000055511151231257827021181583404541015625".to_string(),
                0
            )
        );
        // The smallest number, 2^-1074, is 5^1074 / 10^1074.
        let (digits, point) = exact(MIN_SUBNORMAL);
        assert_eq!(digits.len(), 751);
        assert_eq!(point, -323);
        assert!(digits.starts_with("494065645841246544176568792868221372365"));
        assert!(digits.ends_with("25"));
        // The largest subnormal has the longest expansion of all.
        let (digits, point) = exact(f64::from_bits(0x000F_FFFF_FFFF_FFFF));
        assert_eq!(digits.len(), 767);
        assert_eq!(point, -307);
        // The largest number is an integer of 309 digits.
        let (digits, point) = exact(MAX);
        assert_eq!(point, 309);
        assert!(digits.starts_with("17976931348623157081"));
        assert!(digits.ends_with("4124858368"));
        assert_eq!(digits.len(), 309);
    }

    #[test]
    fn rounding_half_up() {
        assert_eq!(round_half_up(&[1, 2, 3, 4, 5], 2), [1, 2]);
        assert_eq!(round_half_up(&[1, 2, 5], 2), [1, 3]);
        assert_eq!(round_half_up(&[1, 2, 4, 9, 9], 2), [1, 2]);
        assert_eq!(round_half_up(&[1, 9, 5], 2), [2, 0]);
        assert_eq!(round_half_up(&[9, 9, 5], 2), [1, 0, 0]);
        assert_eq!(round_half_up(&[9, 9, 4], 2), [9, 9]);
        assert_eq!(round_half_up(&[5], 0), [1]);
        assert_eq!(round_half_up(&[4, 9], 0), [0_u8; 0]);
        assert_eq!(round_half_up(&[1, 2], 5), [1, 2, 0, 0, 0]);
        assert_eq!(round_half_up(&[], 2), [0, 0]);
    }
}
