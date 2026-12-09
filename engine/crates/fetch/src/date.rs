//! HTTP-date (RFC 9110 §5.6.7) and Cookie-date (RFC 6265 §5.1.1) parsing and formatting.
//!
//! All timestamps are Unix epoch seconds (seconds since `1970-01-01 00:00:00 UTC`).
//! Calendar conversions use exact proleptic Gregorian arithmetic with checked/bounded
//! ranges so no untrusted input can ever overflow or panic.

use std::time::{SystemTime, UNIX_EPOCH};

/// Earliest year accepted by RFC 6265 §5.1.1 and HTTP-date parsing.
const MIN_YEAR: i64 = 1601;
/// Upper bound on parsed years to prevent overflow in timestamp arithmetic.
const MAX_YEAR: i64 = 9999;

const DAYS_OF_WEEK: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// Returns the current wall-clock time in whole seconds since the Unix epoch.
/// Returns `0` if the system clock is set prior to `1970-01-01T00:00:00Z`.
pub fn current_unix_seconds() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// Parses an RFC 9110 §5.6.7 HTTP-date in any of its three standard formats:
/// - IMF-fixdate: `Sun, 06 Nov 1994 08:49:37 GMT`
/// - Obsolete RFC 850: `Sunday, 06-Nov-94 08:49:37 GMT`
/// - ANSI C `asctime()`: `Sun Nov  6 08:49:37 1994`
///
/// Returns Unix epoch seconds (may be negative for valid dates before 1970).
pub fn parse_http_date(input: &str) -> Option<i64> {
    let trimmed = input.trim();
    if trimmed.is_empty() || trimmed.len() > 128 || !trimmed.is_ascii() {
        return None;
    }

    if let Some(ts) = parse_imf_fixdate(trimmed) {
        return Some(ts);
    }
    if let Some(ts) = parse_rfc850_date(trimmed) {
        return Some(ts);
    }
    parse_asctime_date(trimmed)
}

/// Parses a `Set-Cookie` `Expires` attribute value using the RFC 6265 §5.1.1 algorithm.
///
/// This accepts all three RFC 9110 HTTP-date formats as well as the legacy date
/// variations commonly sent in `Set-Cookie` headers.
pub fn parse_cookie_date(input: &str) -> Option<i64> {
    if input.is_empty() || input.len() > 256 {
        return None;
    }

    // RFC 6265 §5.1.1 Step 1: Split into date-tokens using delimiter set:
    // %x09 / %x20-2F / %x3B-40 / %x5B-60 / %x7B-7E
    let mut found_time: Option<(u32, u32, u32)> = None;
    let mut found_day: Option<u32> = None;
    let mut found_month: Option<u32> = None;
    let mut found_year: Option<i64> = None;

    let bytes = input.as_bytes();
    let mut i = 0;
    let mut token_count = 0usize;

    while i < bytes.len() {
        while i < bytes.len() && is_cookie_date_delimiter(bytes[i]) {
            i += 1;
        }
        let start = i;
        while i < bytes.len() && !is_cookie_date_delimiter(bytes[i]) {
            i += 1;
        }
        if start == i {
            break;
        }
        token_count += 1;
        if token_count > 32 {
            return None;
        }
        let token = input.get(start..i)?;

        // Step 2.1: time token (H:M:S with 1-2 digits per field, optionally followed by non-digits)
        if found_time.is_none()
            && let Some(hms) = parse_cookie_time_token(token)
        {
            found_time = Some(hms);
            continue;
        }

        // Step 2.2: day-of-month token (1-2 leading digits followed by optional non-digit suffix)
        if found_day.is_none()
            && let Some(day) = parse_leading_digits(token, 1, 2)
        {
            found_day = Some(day as u32);
            continue;
        }

        // Step 2.3: month token (first 3 ASCII letters match jan..dec)
        if found_month.is_none()
            && let Some(month) = parse_month_prefix(token)
        {
            found_month = Some(month);
            continue;
        }

        // Step 2.4: year token (2-4 leading digits followed by optional non-digit suffix)
        if found_year.is_none()
            && let Some(year) = parse_leading_digits(token, 2, 4)
        {
            found_year = Some(year);
            continue;
        }
    }

    let (hour, minute, second) = found_time?;
    let day = found_day?;
    let month = found_month?;
    let mut year = found_year?;

    // RFC 6265 §5.1.1 Steps 3-4: Two-digit year adjustment
    if (70..=99).contains(&year) {
        year += 1900;
    } else if (0..=69).contains(&year) {
        year += 2000;
    }

    // Step 5: Range validation
    if !(MIN_YEAR..=MAX_YEAR).contains(&year) || hour > 23 || minute > 59 || second > 59 {
        return None;
    }

    to_unix_seconds(year, month, day, hour, minute, second)
}

/// Formats a Unix timestamp (seconds since 1970-01-01T00:00:00Z) as an RFC 9110 IMF-fixdate.
///
/// Example: `784111777` -> `"Sun, 06 Nov 1994 08:49:37 GMT"`.
pub fn format_http_date(unix_secs: i64) -> Option<String> {
    let days = unix_secs.div_euclid(86_400);
    let secs_of_day = unix_secs.rem_euclid(86_400) as u32;
    let (year, month, day) = civil_from_days(days)?;
    if !(0..=9999).contains(&year) {
        return None;
    }
    let hour = secs_of_day / 3600;
    let minute = (secs_of_day % 3600) / 60;
    let second = secs_of_day % 60;
    // 1970-01-01 (days == 0) was Thursday (index 4 in Sun..Sat).
    let dow_idx = (days.rem_euclid(7) + 4) as usize % 7;
    let dow = DAYS_OF_WEEK.get(dow_idx)?;
    let mon = MONTHS.get(month.checked_sub(1)? as usize)?;
    Some(format!(
        "{dow}, {day:02} {mon} {year:04} {hour:02}:{minute:02}:{second:02} GMT"
    ))
}

/// IMF-fixdate: `Sun, 06 Nov 1994 08:49:37 GMT`
fn parse_imf_fixdate(s: &str) -> Option<i64> {
    // Fixed length is 29 ASCII bytes.
    if s.len() != 29 {
        return None;
    }
    let b = s.as_bytes();
    if b[3] != b','
        || b[4] != b' '
        || b[7] != b' '
        || b[11] != b' '
        || b[16] != b' '
        || b[19] != b':'
        || b[22] != b':'
        || b[25] != b' '
    {
        return None;
    }
    if !is_short_weekday(&s[0..3]) {
        return None;
    }
    if &s[26..29] != "GMT" {
        return None;
    }
    let day = parse_exact_digits(&s[5..7])? as u32;
    let month = parse_exact_month(&s[8..11])?;
    let year = parse_exact_digits(&s[12..16])?;
    let (hour, minute, second) = parse_hms(&s[17..25])?;
    if !(MIN_YEAR..=MAX_YEAR).contains(&year) {
        return None;
    }
    to_unix_seconds(year, month, day, hour, minute, second)
}

/// Obsolete RFC 850: `Sunday, 06-Nov-94 08:49:37 GMT`
fn parse_rfc850_date(s: &str) -> Option<i64> {
    let (weekday, rest) = s.split_once(", ")?;
    if !is_long_weekday(weekday) {
        return None;
    }
    // `06-Nov-94 08:49:37 GMT` is 22 bytes.
    if rest.len() != 22 {
        return None;
    }
    let b = rest.as_bytes();
    if b[2] != b'-' || b[6] != b'-' || b[9] != b' ' || b[18] != b' ' {
        return None;
    }
    if &rest[19..22] != "GMT" {
        return None;
    }
    let day = parse_exact_digits(&rest[0..2])? as u32;
    let month = parse_exact_month(&rest[3..6])?;
    let raw_year = parse_exact_digits(&rest[7..9])?;
    let year = if raw_year >= 70 {
        1900 + raw_year
    } else {
        2000 + raw_year
    };
    let (hour, minute, second) = parse_hms(&rest[10..18])?;
    to_unix_seconds(year, month, day, hour, minute, second)
}

/// ANSI C `asctime()`: `Sun Nov  6 08:49:37 1994` or `Sun Nov 16 08:49:37 1994`
fn parse_asctime_date(s: &str) -> Option<i64> {
    if s.len() != 24 {
        return None;
    }
    let b = s.as_bytes();
    if b[3] != b' ' || b[7] != b' ' || b[10] != b' ' || b[19] != b' ' {
        return None;
    }
    if !is_short_weekday(&s[0..3]) {
        return None;
    }
    let month = parse_exact_month(&s[4..7])?;
    let day_slice = &s[8..10];
    let day = if day_slice.starts_with(' ') {
        parse_exact_digits(&day_slice[1..2])? as u32
    } else {
        parse_exact_digits(day_slice)? as u32
    };
    let (hour, minute, second) = parse_hms(&s[11..19])?;
    let year = parse_exact_digits(&s[20..24])?;
    if !(MIN_YEAR..=MAX_YEAR).contains(&year) {
        return None;
    }
    to_unix_seconds(year, month, day, hour, minute, second)
}

fn is_short_weekday(s: &str) -> bool {
    matches!(s, "Mon" | "Tue" | "Wed" | "Thu" | "Fri" | "Sat" | "Sun")
}

fn is_long_weekday(s: &str) -> bool {
    matches!(
        s,
        "Monday" | "Tuesday" | "Wednesday" | "Thursday" | "Friday" | "Saturday" | "Sunday"
    )
}

fn parse_exact_month(s: &str) -> Option<u32> {
    match s {
        "Jan" => Some(1),
        "Feb" => Some(2),
        "Mar" => Some(3),
        "Apr" => Some(4),
        "May" => Some(5),
        "Jun" => Some(6),
        "Jul" => Some(7),
        "Aug" => Some(8),
        "Sep" => Some(9),
        "Oct" => Some(10),
        "Nov" => Some(11),
        "Dec" => Some(12),
        _ => None,
    }
}

fn parse_month_prefix(token: &str) -> Option<u32> {
    if token.len() < 3 {
        return None;
    }
    let prefix = token.get(0..3)?;
    if prefix.eq_ignore_ascii_case("jan") {
        Some(1)
    } else if prefix.eq_ignore_ascii_case("feb") {
        Some(2)
    } else if prefix.eq_ignore_ascii_case("mar") {
        Some(3)
    } else if prefix.eq_ignore_ascii_case("apr") {
        Some(4)
    } else if prefix.eq_ignore_ascii_case("may") {
        Some(5)
    } else if prefix.eq_ignore_ascii_case("jun") {
        Some(6)
    } else if prefix.eq_ignore_ascii_case("jul") {
        Some(7)
    } else if prefix.eq_ignore_ascii_case("aug") {
        Some(8)
    } else if prefix.eq_ignore_ascii_case("sep") {
        Some(9)
    } else if prefix.eq_ignore_ascii_case("oct") {
        Some(10)
    } else if prefix.eq_ignore_ascii_case("nov") {
        Some(11)
    } else if prefix.eq_ignore_ascii_case("dec") {
        Some(12)
    } else {
        None
    }
}

fn parse_exact_digits(s: &str) -> Option<i64> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let mut val: i64 = 0;
    for b in s.bytes() {
        val = val.checked_mul(10)?.checked_add(i64::from(b - b'0'))?;
    }
    Some(val)
}

fn parse_hms(s: &str) -> Option<(u32, u32, u32)> {
    if s.len() != 8 {
        return None;
    }
    let b = s.as_bytes();
    if b[2] != b':' || b[5] != b':' {
        return None;
    }
    let hour = parse_exact_digits(&s[0..2])? as u32;
    let minute = parse_exact_digits(&s[3..5])? as u32;
    let second = parse_exact_digits(&s[6..8])? as u32;
    if hour > 23 || minute > 59 || second > 59 {
        return None;
    }
    Some((hour, minute, second))
}

fn is_cookie_date_delimiter(b: u8) -> bool {
    b == 0x09
        || (0x20..=0x2F).contains(&b)
        || (0x3B..=0x40).contains(&b)
        || (0x5B..=0x60).contains(&b)
        || (0x7B..=0x7E).contains(&b)
}

/// RFC 6265 §5.1.1: `time = hms-time ( non-digit *OCTET )`
/// where `hms-time = 1*2DIGIT ":" 1*2DIGIT ":" 1*2DIGIT`.
fn parse_cookie_time_token(token: &str) -> Option<(u32, u32, u32)> {
    let b = token.as_bytes();
    let mut i = 0;

    let (hour, next) = take_1_to_2_digits(b, i)?;
    i = next;
    if b.get(i) != Some(&b':') {
        return None;
    }
    i += 1;

    let (minute, next) = take_1_to_2_digits(b, i)?;
    i = next;
    if b.get(i) != Some(&b':') {
        return None;
    }
    i += 1;

    let (second, next) = take_1_to_2_digits(b, i)?;
    i = next;

    // Must end or be followed by a non-digit.
    if let Some(&ch) = b.get(i)
        && ch.is_ascii_digit()
    {
        return None;
    }
    Some((hour, minute, second))
}

fn take_1_to_2_digits(b: &[u8], start: usize) -> Option<(u32, usize)> {
    let d0 = *b.get(start)?;
    if !d0.is_ascii_digit() {
        return None;
    }
    let mut val = u32::from(d0 - b'0');
    let mut idx = start + 1;
    if let Some(&d1) = b.get(idx)
        && d1.is_ascii_digit()
    {
        val = val * 10 + u32::from(d1 - b'0');
        idx += 1;
    }
    Some((val, idx))
}

/// Parses `min..=max` leading ASCII digits followed by either end-of-token or a non-digit.
fn parse_leading_digits(token: &str, min: usize, max: usize) -> Option<i64> {
    let b = token.as_bytes();
    let mut count = 0usize;
    let mut val: i64 = 0;
    while count < b.len() && b[count].is_ascii_digit() {
        if count >= max {
            return None;
        }
        val = val * 10 + i64::from(b[count] - b'0');
        count += 1;
    }
    if count < min {
        return None;
    }
    Some(val)
}

fn is_leap_year(year: i64) -> bool {
    (year % 4 == 0 && year % 100 != 0) || (year % 400 == 0)
}

fn days_in_month(year: i64, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if is_leap_year(year) {
                29
            } else {
                28
            }
        }
        _ => 0,
    }
}

/// Howard Hinnant's `days_from_civil` (days since 1970-01-01).
fn days_from_civil(year: i64, month: u32, day: u32) -> Option<i64> {
    if !(1..=12).contains(&month) {
        return None;
    }
    let max_day = days_in_month(year, month);
    if day == 0 || day > max_day {
        return None;
    }
    let y = year.checked_sub(i64::from(month <= 2))?;
    let era = if y >= 0 { y } else { y.checked_sub(399)? } / 400;
    let yoe = (y - era * 400) as u64;
    let m = u64::from(month);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + u64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era.checked_mul(146_097)?
        .checked_add(doe as i64)?
        .checked_sub(719_468)
}

/// Howard Hinnant's `civil_from_days` inverse conversion.
fn civil_from_days(z: i64) -> Option<(i64, u32, u32)> {
    let z = z.checked_add(719_468)?;
    let era = if z >= 0 { z } else { z.checked_sub(146_096)? } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64).checked_add(era.checked_mul(400)?)?;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = y.checked_add(i64::from(m <= 2))?;
    Some((y, m as u32, d as u32))
}

fn to_unix_seconds(
    year: i64,
    month: u32,
    day: u32,
    hour: u32,
    minute: u32,
    second: u32,
) -> Option<i64> {
    let days = days_from_civil(year, month, day)?;
    let day_secs = i64::from(hour) * 3600 + i64::from(minute) * 60 + i64::from(second);
    days.checked_mul(86_400)?.checked_add(day_secs)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_all_three_rfc9110_http_date_formats() {
        let expected = 784_111_777; // Sun, 06 Nov 1994 08:49:37 GMT
        assert_eq!(
            parse_http_date("Sun, 06 Nov 1994 08:49:37 GMT"),
            Some(expected)
        );
        assert_eq!(
            parse_http_date("Sunday, 06-Nov-94 08:49:37 GMT"),
            Some(expected)
        );
        assert_eq!(parse_http_date("Sun Nov  6 08:49:37 1994"), Some(expected));
        assert_eq!(
            format_http_date(expected).as_deref(),
            Some("Sun, 06 Nov 1994 08:49:37 GMT")
        );
    }

    #[test]
    fn epoch_and_leap_year_dates() {
        assert_eq!(parse_http_date("Thu, 01 Jan 1970 00:00:00 GMT"), Some(0));
        assert_eq!(
            format_http_date(0).as_deref(),
            Some("Thu, 01 Jan 1970 00:00:00 GMT")
        );

        // Leap day 2000-02-29 is valid; 1900-02-29 and 2023-02-29 are invalid.
        let leap_2000 = parse_http_date("Tue, 29 Feb 2000 12:00:00 GMT").unwrap();
        assert_eq!(
            format_http_date(leap_2000).as_deref(),
            Some("Tue, 29 Feb 2000 12:00:00 GMT")
        );
        assert_eq!(parse_http_date("Thu, 29 Feb 1900 12:00:00 GMT"), None);
        assert_eq!(parse_http_date("Wed, 29 Feb 2023 12:00:00 GMT"), None);

        // Pre-1970 valid date produces negative Unix timestamp.
        assert_eq!(
            parse_http_date("Wed, 31 Dec 1969 23:59:59 GMT"),
            Some(-1)
        );
    }

    #[test]
    fn rfc6265_cookie_date_variants_and_rejections() {
        let expected = 784_111_777;
        assert_eq!(
            parse_cookie_date("Sun, 06 Nov 1994 08:49:37 GMT"),
            Some(expected)
        );
        assert_eq!(
            parse_cookie_date("Sunday, 06-Nov-94 08:49:37 GMT"),
            Some(expected)
        );
        assert_eq!(
            parse_cookie_date("Sun Nov  6 08:49:37 1994"),
            Some(expected)
        );
        // Single-digit day and dash separators (very common in Set-Cookie).
        assert_eq!(
            parse_cookie_date("Wed, 9-Jun-2021 10:18:14 GMT"),
            parse_http_date("Wed, 09 Jun 2021 10:18:14 GMT")
        );
        // Two-digit year < 70 maps to 2000s.
        assert_eq!(
            parse_cookie_date("Mon, 15-Jun-26 00:00:00 GMT"),
            parse_http_date("Mon, 15 Jun 2026 00:00:00 GMT")
        );

        // Invalid dates must return None without panicking.
        for bad in [
            "",
            "0",
            "-1",
            "not a date",
            "Sun, 32 Nov 1994 08:49:37 GMT",
            "Sun, 06 Nov 1994 24:00:00 GMT",
            "Sun, 06 Nov 1994 08:60:00 GMT",
            "Sun, 06 Nov 1994 08:49:60 GMT",
            "Sun, 06 Nov 1600 08:49:37 GMT",
            "Sun, 06 Nov 1994 08:49:37 UTC", // strict HTTP-date rejects non-GMT
        ] {
            assert_eq!(parse_http_date(bad), None, "http_date {bad:?}");
        }
        assert_eq!(parse_cookie_date("Sun, 06 Nov 1600 08:49:37 GMT"), None);
        assert_eq!(parse_cookie_date("Sun, 06 Nov 1994 25:00:00 GMT"), None);
        assert_eq!(parse_cookie_date(&"a ".repeat(200)), None);
    }
}
