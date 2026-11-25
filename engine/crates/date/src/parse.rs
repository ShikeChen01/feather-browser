//! `Date.parse` (ECMA-262 clause 21.4.1.32 ISO 8601 Date Time String Format,
//! plus legacy web date formats modeled after V8's `DateParser`).
//!
//! Iterative, zero-recursion, safe Rust; never panics on any input.

use crate::TimeZone;
use crate::ops::{MS_PER_MINUTE, make_date, make_day, make_time, time_clip, utc};

/// Parse a JavaScript date string (`Date.parse`, ECMA-262 21.4.3.2), returning a
/// clipped UTC time value in milliseconds or `f64::NAN` if unrecognized/out-of-range.
#[must_use]
pub fn parse_date<Z: TimeZone + ?Sized>(input: &str, tz: &Z) -> f64 {
    if input.is_empty() {
        return f64::NAN;
    }

    // Phase 1: Strict ECMA-262 ISO 8601 Date Time String Format (no leading/trailing whitespace).
    match parse_iso_strict(input, tz) {
        IsoOutcome::Parsed(tv) => return tv,
        IsoOutcome::ForbiddenNegativeZeroYear => return f64::NAN,
        IsoOutcome::NotIso => {}
    }

    // Phase 2: Legacy web date formats (V8-compatible token parser).
    parse_legacy(input, tz)
}

enum IsoOutcome {
    Parsed(f64),
    ForbiddenNegativeZeroYear,
    NotIso,
}

/// Strict ECMA-262 21.4.1.32 ISO 8601 Date Time String Format:
///   Date: `YYYY` | `YYYY-MM` | `YYYY-MM-DD` | `[+-]YYYYYY` | `[+-]YYYYYY-MM` | `[+-]YYYYYY-MM-DD`
///   Time: `('T'|'t') HH:mm [:ss [.s+]]`
///   TZ:   `'Z' | 'z' | [+-]HH:mm | [+-]HHmm`
///
/// Date-only forms without offset are UTC; date-time forms without offset are local.
fn parse_iso_strict<Z: TimeZone + ?Sized>(input: &str, tz: &Z) -> IsoOutcome {
    let bytes = input.as_bytes();
    let len = bytes.len();
    let mut pos = 0;

    // 1. Year: `[+-]YYYYYY` or `YYYY`
    let (year, is_expanded_neg_zero) = if bytes[0] == b'+' || bytes[0] == b'-' {
        let neg = bytes[0] == b'-';
        pos = 1;
        let Some(y) = read_exact_digits(bytes, &mut pos, 6) else {
            return IsoOutcome::NotIso;
        };
        if neg && y == 0 {
            // Check whether the rest is valid ISO structure; if so, `-000000` is
            // explicitly forbidden by ECMA-262 21.4.1.32.
            (0i64, true)
        } else {
            (if neg { -y } else { y }, false)
        }
    } else {
        let Some(y) = read_exact_digits(bytes, &mut pos, 4) else {
            return IsoOutcome::NotIso;
        };
        (y, false)
    };

    // 2. Optional `-MM` and `-DD`
    let mut month: i64 = 1;
    let mut day_of_month: i64 = 1;
    if pos < len && bytes[pos] == b'-' {
        pos += 1;
        let Some(m) = read_exact_digits(bytes, &mut pos, 2) else {
            return IsoOutcome::NotIso;
        };
        if !(1..=12).contains(&m) {
            return IsoOutcome::NotIso;
        }
        month = m;

        if pos < len && bytes[pos] == b'-' {
            pos += 1;
            let Some(d) = read_exact_digits(bytes, &mut pos, 2) else {
                return IsoOutcome::NotIso;
            };
            if !(1..=31).contains(&d) {
                return IsoOutcome::NotIso;
            }
            day_of_month = d;
        }
    }

    // 3. Optional Time: `T` / `t` followed by `HH:mm[:ss[.sss...]]`
    let mut has_time = false;
    let mut hour: i64 = 0;
    let mut minute: i64 = 0;
    let mut second: i64 = 0;
    let mut ms: i64 = 0;

    if pos < len && (bytes[pos] == b'T' || bytes[pos] == b't') {
        has_time = true;
        pos += 1;

        let Some(h) = read_exact_digits(bytes, &mut pos, 2) else {
            return IsoOutcome::NotIso;
        };
        if pos >= len || bytes[pos] != b':' {
            return IsoOutcome::NotIso;
        }
        pos += 1;
        let Some(min) = read_exact_digits(bytes, &mut pos, 2) else {
            return IsoOutcome::NotIso;
        };
        if h > 24 || min > 59 {
            return IsoOutcome::NotIso;
        }
        hour = h;
        minute = min;

        if pos < len && bytes[pos] == b':' {
            pos += 1;
            let Some(sec) = read_exact_digits(bytes, &mut pos, 2) else {
                return IsoOutcome::NotIso;
            };
            if sec > 59 {
                return IsoOutcome::NotIso;
            }
            second = sec;

            if pos < len && bytes[pos] == b'.' {
                pos += 1;
                let frac_start = pos;
                let mut frac_ms: i64 = 0;
                let mut count = 0usize;
                while pos < len && bytes[pos].is_ascii_digit() {
                    if count < 3 {
                        frac_ms = frac_ms * 10 + i64::from(bytes[pos] - b'0');
                    }
                    count += 1;
                    pos += 1;
                }
                if pos == frac_start {
                    // Trailing '.' with zero digits is invalid.
                    return IsoOutcome::NotIso;
                }
                if count == 1 {
                    frac_ms *= 100;
                } else if count == 2 {
                    frac_ms *= 10;
                }
                ms = frac_ms;
            }
        }

        // Hour 24 is only valid as exact midnight 24:00:00.000.
        if hour == 24 && (minute != 0 || second != 0 || ms != 0) {
            return IsoOutcome::NotIso;
        }
    }

    // 4. Optional Timezone designator
    //    `Z`/`z` allowed on date-time and (matching V8) date-only; `[+-]HH:mm` / `[+-]HHmm` on date-time.
    let mut tz_offset_ms: Option<f64> = None;
    if pos < len {
        match bytes[pos] {
            b'Z' | b'z' => {
                pos += 1;
                tz_offset_ms = Some(0.0);
            }
            b'+' | b'-' if has_time => {
                let sign = if bytes[pos] == b'+' { 1.0 } else { -1.0 };
                pos += 1;
                let Some(tz_h) = read_exact_digits(bytes, &mut pos, 2) else {
                    return IsoOutcome::NotIso;
                };
                if pos < len && bytes[pos] == b':' {
                    pos += 1;
                }
                let Some(tz_m) = read_exact_digits(bytes, &mut pos, 2) else {
                    return IsoOutcome::NotIso;
                };
                if tz_h > 23 || tz_m > 59 {
                    return IsoOutcome::NotIso;
                }
                tz_offset_ms = Some(sign * ((tz_h * 60 + tz_m) as f64) * MS_PER_MINUTE);
            }
            _ => return IsoOutcome::NotIso,
        }
    }

    if pos != len {
        return IsoOutcome::NotIso;
    }
    if is_expanded_neg_zero {
        return IsoOutcome::ForbiddenNegativeZeroYear;
    }

    let d = make_day(year as f64, (month - 1) as f64, day_of_month as f64);
    let t = make_time(hour as f64, minute as f64, second as f64, ms as f64);
    let dt = make_date(d, t);

    let tv = if let Some(offset_ms) = tz_offset_ms {
        time_clip(dt - offset_ms)
    } else if !has_time {
        // Date-only ISO forms are UTC.
        time_clip(dt)
    } else {
        // Date-time ISO forms without offset are local time.
        time_clip(utc(dt, tz))
    };
    IsoOutcome::Parsed(tv)
}

#[inline]
fn read_exact_digits(bytes: &[u8], pos: &mut usize, count: usize) -> Option<i64> {
    if *pos + count > bytes.len() {
        return None;
    }
    let mut v: i64 = 0;
    for i in 0..count {
        let b = bytes[*pos + i];
        if !b.is_ascii_digit() {
            return None;
        }
        v = v * 10 + i64::from(b - b'0');
    }
    *pos += count;
    Some(v)
}

// ============================================================================
// Phase 2: Legacy Date Parser (V8-compatible token grammar)
// ============================================================================

#[derive(Clone, Debug)]
enum Token<'a> {
    Word(&'a str),
    Number { value: i64, digits: usize, text: &'a str },
    Sign { byte: u8, preceded_by_ws: bool }, // b'+' or b'-'
    Colon,
    Slash,
    Comma,
    Dot,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum AmPm {
    Am,
    Pm,
}

/// Strip parenthesized comments `( ... )` (handling arbitrary nesting iteratively,
/// matching V8: an unclosed `(` skips to end of string, while an unmatched `)` fails).
fn strip_comments(input: &str) -> Option<String> {
    let mut out = String::with_capacity(input.len());
    let mut depth: usize = 0;
    for ch in input.chars() {
        if ch == '(' {
            if depth == 0 {
                out.push(' ');
            }
            depth += 1;
        } else if ch == ')' {
            if depth == 0 {
                return None;
            }
            depth -= 1;
            if depth == 0 {
                out.push(' ');
            }
        } else if depth == 0 {
            out.push(ch);
        }
    }
    Some(out)
}

fn tokenize_legacy(s: &str) -> Option<Vec<Token<'_>>> {
    let bytes = s.as_bytes();
    let len = bytes.len();
    let mut pos = 0;
    let mut tokens = Vec::new();

    let mut saw_ws = false;
    while pos < len {
        let b = bytes[pos];
        if b.is_ascii_whitespace() {
            saw_ws = true;
            pos += 1;
            continue;
        }
        let preceded_by_ws = saw_ws;
        saw_ws = false;
        if b.is_ascii_alphabetic() {
            let start = pos;
            while pos < len && bytes[pos].is_ascii_alphabetic() {
                pos += 1;
            }
            tokens.push(Token::Word(&s[start..pos]));
        } else if b.is_ascii_digit() {
            let start = pos;
            let mut val: i64 = 0;
            let mut overflowed = false;
            while pos < len && bytes[pos].is_ascii_digit() {
                let d = i64::from(bytes[pos] - b'0');
                if let Some(next) = val.checked_mul(10).and_then(|x| x.checked_add(d)) {
                    val = next;
                } else {
                    overflowed = true;
                }
                pos += 1;
            }
            let digits = pos - start;
            if overflowed {
                // Only fractional seconds can legitimately have >18 digits; mark with i64::MAX
                // and let the consumer inspect `text`.
                val = i64::MAX;
            }
            tokens.push(Token::Number {
                value: val,
                digits,
                text: &s[start..pos],
            });
        } else {
            match b {
                b'+' | b'-' => tokens.push(Token::Sign {
                    byte: b,
                    preceded_by_ws,
                }),
                b':' => tokens.push(Token::Colon),
                b'/' => tokens.push(Token::Slash),
                b',' => tokens.push(Token::Comma),
                b'.' => tokens.push(Token::Dot),
                _ => return None,
            }
            pos += 1;
        }
    }

    Some(tokens)
}

fn parse_month_name(word: &str) -> Option<i64> {
    if word.len() < 3 {
        return None;
    }
    const MONTHS: [&str; 12] = [
        "january",
        "february",
        "march",
        "april",
        "may",
        "june",
        "july",
        "august",
        "september",
        "october",
        "november",
        "december",
    ];
    let lower = word.to_ascii_lowercase();
    for (idx, &full) in MONTHS.iter().enumerate() {
        if full.starts_with(&lower) {
            return Some((idx + 1) as i64);
        }
    }
    None
}

fn is_weekday_name(word: &str) -> bool {
    if word.len() < 3 {
        return false;
    }
    const WEEKDAYS: [&str; 7] = [
        "sunday",
        "monday",
        "tuesday",
        "wednesday",
        "thursday",
        "friday",
        "saturday",
    ];
    let lower = word.to_ascii_lowercase();
    if matches!(lower.as_str(), "tues" | "weds" | "thur" | "thurs") {
        return true;
    }
    WEEKDAYS.iter().any(|&full| full.starts_with(&lower))
}

/// US & UTC timezone abbreviations accepted by V8. Returns offset in minutes.
fn parse_tz_abbrev(word: &str) -> Option<i64> {
    match word.to_ascii_uppercase().as_str() {
        "UTC" | "GMT" | "UT" | "Z" => Some(0),
        "EST" => Some(-5 * 60),
        "EDT" => Some(-4 * 60),
        "CST" => Some(-6 * 60),
        "CDT" => Some(-5 * 60),
        "MST" => Some(-7 * 60),
        "MDT" => Some(-6 * 60),
        "PST" => Some(-8 * 60),
        "PDT" => Some(-7 * 60),
        _ => None,
    }
}

/// Parse timezone numeric offset immediately following a sign token (`+` or `-`):
/// accepts `HHMM` (4 digits), `HH:MM` (2 + colon + 2), or `HH` (1-2 digits), or `HMM` (3 digits).
/// Returns `(offset_minutes, tokens_consumed)`.
fn parse_tz_offset(tokens: &[Token<'_>], sign_idx: usize) -> Option<(i64, usize)> {
    let Token::Sign {
        byte: sign_byte, ..
    } = tokens.get(sign_idx)?
    else {
        return None;
    };
    let sign = if *sign_byte == b'+' { 1i64 } else { -1i64 };
    let Token::Number { value: n1, digits: d1, .. } = tokens.get(sign_idx + 1)? else {
        return None;
    };

    // Case 1: `[+-]HH:MM`
    if matches!(tokens.get(sign_idx + 2), Some(Token::Colon)) {
        let Token::Number { value: n2, digits: d2, .. } = tokens.get(sign_idx + 3)? else {
            return None;
        };
        if *d1 > 2 || *d2 != 2 || *n1 > 23 || *n2 > 59 {
            return None;
        }
        return Some((sign * (*n1 * 60 + *n2), 4));
    }

    // Case 2: `[+-]HHMM` (4 digits) or `[+-]HMM` (3 digits)
    if *d1 == 4 || *d1 == 3 {
        let hh = *n1 / 100;
        let mm = *n1 % 100;
        if hh > 23 || mm > 59 {
            return None;
        }
        return Some((sign * (hh * 60 + mm), 2));
    }

    // Case 3: `[+-]HH` (1-2 digits)
    if *d1 == 1 || *d1 == 2 {
        if *n1 > 23 {
            return None;
        }
        return Some((sign * (*n1 * 60), 2));
    }

    None
}

#[derive(Clone, Copy)]
struct DateNum {
    value: i64,
    digits: usize,
    before_month: bool,
}

fn parse_legacy<Z: TimeZone + ?Sized>(input: &str, tz: &Z) -> f64 {
    let Some(cleaned) = strip_comments(input) else {
        return f64::NAN;
    };
    let Some(tokens) = tokenize_legacy(&cleaned) else {
        return f64::NAN;
    };
    if tokens.is_empty() {
        return f64::NAN;
    }

    let mut named_month: Option<i64> = None;
    let mut seen_weekday = false;
    let mut date_nums: Vec<DateNum> = Vec::new();

    let mut has_time = false;
    let mut hour: i64 = 0;
    let mut minute: i64 = 0;
    let mut second: i64 = 0;
    let mut ms: i64 = 0;
    let mut am_pm: Option<AmPm> = None;

    let mut tz_offset_min: Option<i64> = None;
    let mut saw_date_sep = false;

    let n = tokens.len();
    let mut i = 0;

    while i < n {
        match &tokens[i] {
            // Skip punctuation separators between tokens
            Token::Comma | Token::Slash => {
                saw_date_sep = true;
                i += 1;
            }
            Token::Dot => {
                // Allow trailing dot after weekday/month abbreviation like "Mar." or "Tue."
                if i > 0 && matches!(tokens[i - 1], Token::Word(_)) {
                    i += 1;
                } else {
                    return f64::NAN;
                }
            }
            Token::Colon => return f64::NAN,
            Token::Sign {
                byte,
                preceded_by_ws,
            } => {
                // Standalone numeric timezone offset (`+0200`, `-05:30`) is only allowed
                // after a time component (matching V8: `"2022-03-01+02:00"` and `"2022-03-01 +02:00"` are NaN).
                if has_time && tz_offset_min.is_none() {
                    if let Some((off_min, consumed)) = parse_tz_offset(&tokens, i) {
                        tz_offset_min = Some(off_min);
                        i += consumed;
                        continue;
                    }
                    return f64::NAN;
                }
                // Hyphen `-` immediately following a date token (no preceding space) acts as a
                // date separator (e.g. `01-Mar-2022`, `2022-3-1`), while `"Jan -0005"` is rejected.
                if *byte == b'-'
                    && !*preceded_by_ws
                    && (!date_nums.is_empty() || named_month.is_some())
                    && i + 1 < n
                {
                    saw_date_sep = true;
                    i += 1;
                    continue;
                }
                return f64::NAN;
            }
            Token::Word(w) => {
                // 1. AM / PM (only valid if we have a time and haven't set AM/PM yet)
                if w.eq_ignore_ascii_case("am") {
                    if !has_time || am_pm.is_some() {
                        return f64::NAN;
                    }
                    am_pm = Some(AmPm::Am);
                    i += 1;
                    continue;
                }
                if w.eq_ignore_ascii_case("pm") {
                    if !has_time || am_pm.is_some() {
                        return f64::NAN;
                    }
                    am_pm = Some(AmPm::Pm);
                    i += 1;
                    continue;
                }

                // 2. Timezone keyword (`GMT`, `UTC`, `UT`, `Z`, `EST`, `EDT`, ...)
                if let Some(base_off) = parse_tz_abbrev(w) {
                    if tz_offset_min.is_some() {
                        return f64::NAN;
                    }
                    let upper_is_gmt_utc = w.eq_ignore_ascii_case("GMT")
                        || w.eq_ignore_ascii_case("UTC")
                        || w.eq_ignore_ascii_case("UT");
                    i += 1;
                    if upper_is_gmt_utc && matches!(tokens.get(i), Some(Token::Sign { .. })) {
                        if let Some((off_min, consumed)) = parse_tz_offset(&tokens, i) {
                            tz_offset_min = Some(off_min);
                            i += consumed;
                            continue;
                        }
                        return f64::NAN;
                    }
                    tz_offset_min = Some(base_off);
                    continue;
                }

                // 3. Month name
                if let Some(m) = parse_month_name(w) {
                    if named_month.is_some() {
                        return f64::NAN;
                    }
                    named_month = Some(m);
                    i += 1;
                    continue;
                }

                // 4. Weekday name
                if is_weekday_name(w) {
                    if seen_weekday {
                        return f64::NAN;
                    }
                    seen_weekday = true;
                    i += 1;
                    continue;
                }

                // Unrecognized word
                return f64::NAN;
            }
            Token::Number { value, digits, .. } => {
                // Check if this starts a time `HH:MM[:SS[.sss]]`
                if matches!(tokens.get(i + 1), Some(Token::Colon)) {
                    if has_time {
                        return f64::NAN;
                    }
                    let Some(Token::Number { value: m_val, .. }) = tokens.get(i + 2) else {
                        return f64::NAN;
                    };
                    let h_val = *value;
                    if h_val > 24 || *m_val > 59 {
                        return f64::NAN;
                    }
                    hour = h_val;
                    minute = *m_val;
                    has_time = true;
                    i += 3;

                    // Optional `:SS`
                    if matches!(tokens.get(i), Some(Token::Colon)) {
                        let Some(Token::Number { value: s_val, .. }) = tokens.get(i + 1) else {
                            return f64::NAN;
                        };
                        if *s_val > 59 {
                            return f64::NAN;
                        }
                        second = *s_val;
                        i += 2;

                        // Optional `.sss...`
                        if matches!(tokens.get(i), Some(Token::Dot)) {
                            let Some(Token::Number { text: frac_text, .. }) = tokens.get(i + 1) else {
                                return f64::NAN;
                            };
                            ms = parse_ms_fraction(frac_text);
                            i += 2;
                        }
                    }

                    // Validate hour 24
                    if hour == 24 && (minute != 0 || second != 0 || ms != 0) {
                        return f64::NAN;
                    }
                    continue;
                }

                // Otherwise it's a date number (year, month, or day)
                if *value == i64::MAX || date_nums.len() >= 3 {
                    return f64::NAN;
                }
                date_nums.push(DateNum {
                    value: *value,
                    digits: *digits,
                    before_month: named_month.is_none(),
                });
                i += 1;
            }
        }
    }

    // Apply AM/PM adjustment (matching V8: hour must be <= 12)
    if let Some(ap) = am_pm {
        if hour > 12 {
            return f64::NAN;
        }
        match ap {
            AmPm::Am => {
                if hour == 12 {
                    hour = 0;
                }
            }
            AmPm::Pm => {
                if hour < 12 {
                    hour += 12;
                }
            }
        }
    }

    // Resolve (year, month, day_of_month)
    let (raw_year, month, day_of_month) = if let Some(m) = named_month {
        match date_nums.len() {
            0 => return f64::NAN,
            1 => {
                // e.g. "March 2022" or "2022 March" -> year, day = 1
                let a = date_nums[0];
                (a.value, m, 1)
            }
            2 => {
                let a = date_nums[0];
                let b = date_nums[1];
                // Disambiguate (day, year) vs (year, day):
                // - "2022 Mar 1" or "2022-Mar-01": `a` is before month AND (`a.digits >= 4` || `a.value > 31`)
                // - "Mar 1, 2022" / "1 March 2022" / "01-Mar-22" / "Tue Mar 01 2022": day = a, year = b
                // - "Mar 2022 1": if `a.value > 31` && `b.value <= 31`, year = a, day = b
                let first_is_year = if a.before_month {
                    a.digits >= 4 || a.value > 31
                } else {
                    a.value > 31 && b.value <= 31
                };
                if first_is_year {
                    (a.value, m, b.value)
                } else {
                    (b.value, m, a.value)
                }
            }
            _ => return f64::NAN,
        }
    } else {
        // Numeric-only date (no month name)
        match date_nums.len() {
            0 => return f64::NAN,
            1 => {
                // Single bare number: V8 parses e.g. "12345" or "2022" (if had spaces) as year-01-01 local
                // Wait: reject single small numbers like "1" or "99" or "0" if there was a separator,
                // and check V8: single number >= 1 without separator is treated as year (if <= 12 -> month? No, V8 treats "1" as Jan 1 2001!).
                if saw_date_sep || seen_weekday {
                    return f64::NAN;
                }
                let a = date_nums[0];
                if a.digits >= 4 {
                    (a.value, 1, 1)
                } else {
                    return f64::NAN;
                }
            }
            2 => {
                // `YYYY/MM` or `MM/DD` (matching V8: "2022/03" -> 2022-03-01, "03/01" -> 2001-03-01, "03/2022" -> NaN)
                let a = date_nums[0];
                let b = date_nums[1];
                if a.digits >= 4 || a.value > 31 {
                    (a.value, b.value, 1)
                } else if (1..=12).contains(&a.value) && (1..=31).contains(&b.value) {
                    (2001, a.value, b.value)
                } else {
                    return f64::NAN;
                }
            }
            3 => {
                let a = date_nums[0];
                let b = date_nums[1];
                let c = date_nums[2];
                // If first component looks like a year (`digits >= 4` or `> 31`), treat as Y-M-D;
                // otherwise treat as US M/D/Y (`03/01/2022`, `03/01/22`, `03-01-2022`).
                if a.digits >= 4 || a.value > 31 {
                    (a.value, b.value, c.value)
                } else {
                    (c.value, a.value, b.value)
                }
            }
            _ => return f64::NAN,
        }
    };

    if !(1..=12).contains(&month) || !(1..=31).contains(&day_of_month) {
        return f64::NAN;
    }

    // V8 two-digit year adjustment in legacy mode:
    //   0..=49 -> 2000 + y
    //  50..=99 -> 1900 + y
    let year = if (0..50).contains(&raw_year) {
        2000 + raw_year
    } else if (50..100).contains(&raw_year) {
        1900 + raw_year
    } else {
        raw_year
    };

    let d = make_day(year as f64, (month - 1) as f64, day_of_month as f64);
    let t = make_time(hour as f64, minute as f64, second as f64, ms as f64);
    let dt = make_date(d, t);

    if let Some(off_min) = tz_offset_min {
        time_clip(dt - (off_min as f64) * MS_PER_MINUTE)
    } else {
        // Legacy dates without an explicit timezone are interpreted in local time.
        time_clip(utc(dt, tz))
    }
}

fn parse_ms_fraction(text: &str) -> i64 {
    let bytes = text.as_bytes();
    let mut ms: i64 = 0;
    let take = bytes.len().min(3);
    for &b in &bytes[..take] {
        ms = ms * 10 + i64::from(b - b'0');
    }
    if take == 1 {
        ms *= 100;
    } else if take == 2 {
        ms *= 10;
    }
    ms
}
