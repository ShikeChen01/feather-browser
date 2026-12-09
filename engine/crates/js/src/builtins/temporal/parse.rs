//! The ISO 8601 / RFC 9557 grammar of Temporal strings: dates, times,
//! date-times with offsets and bracketed annotations, durations, and
//! time zone identifiers. ASCII only; every function returns `None` for
//! a syntax error (a `RangeError` for the caller).

use super::iso::{self, Time};

/// What a date-time string said.
#[derive(Clone, Debug, Default)]
pub(crate) struct Parsed {
    /// `None`: a month-day string without a year.
    pub year: Option<i64>,
    pub month: u8,
    /// `None`: a year-month string without a day.
    pub day: Option<u8>,
    /// `None`: no time (start of day).
    pub time: Option<Time>,
    /// The UTC designator `Z`.
    pub z: bool,
    /// The offset as written, and its nanoseconds.
    pub offset: Option<(String, i128)>,
    /// Whether the offset has seconds.
    pub offset_sub_minute: bool,
    pub tz_annotation: Option<String>,
    pub calendar: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Goal {
    /// TemporalDateTimeString[~Zoned].
    DateTime,
    /// TemporalDateTimeString[+Zoned].
    Zoned,
    Instant,
    Time,
    YearMonth,
    MonthDay,
}

struct P<'a> {
    s: &'a [u8],
    i: usize,
}

impl<'a> P<'a> {
    fn new(s: &'a str) -> P<'a> {
        P {
            s: s.as_bytes(),
            i: 0,
        }
    }

    fn peek(&self) -> Option<u8> {
        self.s.get(self.i).copied()
    }

    fn peek_at(&self, k: usize) -> Option<u8> {
        self.s.get(self.i + k).copied()
    }

    fn eat(&mut self, c: u8) -> bool {
        if self.peek() == Some(c) {
            self.i += 1;
            true
        } else {
            false
        }
    }

    fn at_end(&self) -> bool {
        self.i >= self.s.len()
    }

    /// Exactly `n` digits.
    fn digits(&mut self, n: usize) -> Option<u32> {
        let mut v: u32 = 0;
        for k in 0..n {
            let c = self.peek_at(k)?;
            if !c.is_ascii_digit() {
                return None;
            }
            v = v * 10 + u32::from(c - b'0');
        }
        self.i += n;
        Some(v)
    }

    fn is_digit_at(&self, k: usize) -> bool {
        self.peek_at(k).is_some_and(|c| c.is_ascii_digit())
    }
}

fn year(p: &mut P<'_>) -> Option<i64> {
    match p.peek()? {
        b'+' | b'-' => {
            let negative = p.peek() == Some(b'-');
            p.i += 1;
            let v = p.digits(6)?;
            if negative && v == 0 {
                return None;
            }
            Some(if negative { -i64::from(v) } else { i64::from(v) })
        }
        _ => p.digits(4).map(i64::from),
    }
}

fn month(p: &mut P<'_>) -> Option<u8> {
    let m = p.digits(2)?;
    (1..=12).contains(&m).then_some(m as u8)
}

fn day(p: &mut P<'_>) -> Option<u8> {
    let d = p.digits(2)?;
    (1..=31).contains(&d).then_some(d as u8)
}

/// DateSpec: YYYY-MM-DD or YYYYMMDD.
fn date(p: &mut P<'_>) -> Option<(i64, u8, u8)> {
    let y = year(p)?;
    let extended = p.eat(b'-');
    let m = month(p)?;
    if extended && !p.eat(b'-') {
        return None;
    }
    let d = day(p)?;
    Some((y, m, d))
}

/// Time: HH[:MM[:SS[.fff]]] or HH[MM[SS[.fff]]].
fn time(p: &mut P<'_>) -> Option<Time> {
    let h = p.digits(2)?;
    if h > 23 {
        return None;
    }
    let mut t = Time {
        hour: h as u8,
        ..Time::default()
    };
    let extended = p.peek() == Some(b':');
    let has_minute = if extended {
        p.is_digit_at(1)
    } else {
        p.is_digit_at(0) && p.is_digit_at(1)
    };
    if !has_minute {
        return Some(t);
    }
    if extended {
        p.i += 1;
    }
    let mi = p.digits(2)?;
    if mi > 59 {
        return None;
    }
    t.minute = mi as u8;
    let has_second = if extended {
        p.peek() == Some(b':')
    } else {
        p.is_digit_at(0) && p.is_digit_at(1)
    };
    if !has_second {
        return Some(t);
    }
    if extended {
        p.i += 1;
    }
    let s = p.digits(2)?;
    if s > 60 {
        return None;
    }
    t.second = s.min(59) as u8;
    if matches!(p.peek(), Some(b'.') | Some(b',')) {
        p.i += 1;
        let (frac, n) = fraction(p)?;
        let ns = frac * 10u32.pow(9 - n as u32);
        t.millisecond = (ns / 1_000_000) as u16;
        t.microsecond = (ns / 1000 % 1000) as u16;
        t.nanosecond = (ns % 1000) as u16;
    }
    Some(t)
}

/// 1 to 9 digits: the value and the count.
fn fraction(p: &mut P<'_>) -> Option<(u32, usize)> {
    let mut v = 0u32;
    let mut n = 0usize;
    while let Some(c) = p.peek() {
        if !c.is_ascii_digit() {
            break;
        }
        if n == 9 {
            return None;
        }
        v = v * 10 + u32::from(c - b'0');
        n += 1;
        p.i += 1;
    }
    (n > 0).then_some((v, n))
}

/// UTCOffset: ±HH[:MM[:SS[.fff]]] (or without colons). With
/// `sub_minute` false, only ±HH[:MM]. Returns the nanoseconds and
/// whether seconds were given.
fn utc_offset(p: &mut P<'_>, sub_minute: bool) -> Option<(i128, bool)> {
    let negative = match p.peek()? {
        b'+' => false,
        b'-' => true,
        _ => return None,
    };
    p.i += 1;
    let h = p.digits(2)?;
    if h > 23 {
        return None;
    }
    let mut ns = i128::from(h) * 3_600_000_000_000;
    let mut seconds = false;
    let extended = p.peek() == Some(b':');
    let has_minute = if extended {
        p.is_digit_at(1)
    } else {
        p.is_digit_at(0) && p.is_digit_at(1)
    };
    if has_minute {
        if extended {
            p.i += 1;
        }
        let m = p.digits(2)?;
        if m > 59 {
            return None;
        }
        ns += i128::from(m) * 60_000_000_000;
        let has_second = if extended {
            p.peek() == Some(b':')
        } else {
            p.is_digit_at(0) && p.is_digit_at(1)
        };
        if has_second && sub_minute {
            if extended {
                p.i += 1;
            }
            let s = p.digits(2)?;
            if s > 59 {
                return None;
            }
            ns += i128::from(s) * 1_000_000_000;
            seconds = true;
            if matches!(p.peek(), Some(b'.') | Some(b',')) {
                p.i += 1;
                let (frac, n) = fraction(p)?;
                ns += i128::from(frac) * 10i128.pow(9 - n as u32);
            }
        }
    }
    Some((if negative { -ns } else { ns }, seconds))
}

/// ParseDateTimeUTCOffset: a whole string as an offset.
pub(crate) fn parse_offset(s: &str) -> Option<i128> {
    let mut p = P::new(s);
    let (ns, _) = utc_offset(&mut p, true)?;
    p.at_end().then_some(ns)
}

fn is_tz_leading(c: u8) -> bool {
    c.is_ascii_alphabetic() || c == b'.' || c == b'_'
}

fn is_tz_char(c: u8) -> bool {
    is_tz_leading(c) || c.is_ascii_digit() || c == b'-' || c == b'+'
}

/// TimeZoneIANAName.
fn is_iana_name(s: &str) -> bool {
    if s.is_empty() {
        return false;
    }
    s.split('/').all(|component| {
        let b = component.as_bytes();
        !b.is_empty()
            && is_tz_leading(b[0])
            && b.iter().all(|&c| is_tz_char(c))
            && component != "."
            && component != ".."
    })
}

/// A parsed TimeZoneIdentifier: an IANA name or an offset in minutes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum TzId {
    Name(String),
    OffsetMinutes(i64),
}

/// ParseTimeZoneIdentifier.
pub(crate) fn parse_tz_identifier(s: &str) -> Option<TzId> {
    if matches!(s.as_bytes().first(), Some(b'+') | Some(b'-')) {
        let mut p = P::new(s);
        let (ns, _) = utc_offset(&mut p, false)?;
        if !p.at_end() {
            return None;
        }
        return Some(TzId::OffsetMinutes((ns / 60_000_000_000) as i64));
    }
    is_iana_name(s).then(|| TzId::Name(s.to_string()))
}

/// The bracketed suffix: an optional time zone annotation, then key=value
/// annotations. Returns false on a syntax error or a critical unknown key.
fn annotations(p: &mut P<'_>, out: &mut Parsed) -> bool {
    let mut first = true;
    let mut calendars = 0;
    let mut critical_calendar = false;
    while p.peek() == Some(b'[') {
        let start = p.i + 1;
        let Some(len) = p.s[start..].iter().position(|&c| c == b']') else {
            return false;
        };
        let content = &p.s[start..start + len];
        p.i = start + len + 1;
        let (critical, body) = match content.first() {
            Some(b'!') => (true, &content[1..]),
            _ => (false, content),
        };
        let Ok(body) = std::str::from_utf8(body) else {
            return false;
        };
        if let Some(eq) = body.find('=') {
            let key = &body[..eq];
            let value = &body[eq + 1..];
            let kb = key.as_bytes();
            if kb.is_empty()
                || !(kb[0].is_ascii_lowercase() || kb[0] == b'_')
                || !kb
                    .iter()
                    .all(|&c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_' || c == b'-')
            {
                return false;
            }
            if value.is_empty()
                || !value
                    .split('-')
                    .all(|part| !part.is_empty() && part.bytes().all(|c| c.is_ascii_alphanumeric()))
            {
                return false;
            }
            if key == "u-ca" {
                calendars += 1;
                if critical {
                    critical_calendar = true;
                }
                if calendars == 1 {
                    out.calendar = Some(value.to_string());
                }
            } else if critical {
                return false;
            }
        } else {
            if !first {
                return false;
            }
            if parse_tz_identifier(body).is_none() {
                return false;
            }
            out.tz_annotation = Some(body.to_string());
        }
        first = false;
    }
    !(calendars > 1 && critical_calendar)
}

/// DateTimeUTCOffset after a time: `Z` (when allowed) or an offset.
fn date_time_offset(p: &mut P<'_>, out: &mut Parsed, z_allowed: bool) -> bool {
    match p.peek() {
        Some(b'Z') | Some(b'z') => {
            if !z_allowed {
                return false;
            }
            p.i += 1;
            out.z = true;
            true
        }
        Some(b'+') | Some(b'-') => {
            let start = p.i;
            match utc_offset(p, true) {
                Some((ns, seconds)) => {
                    let text = String::from_utf8_lossy(&p.s[start..p.i]).into_owned();
                    out.offset = Some((text, ns));
                    out.offset_sub_minute = seconds;
                    true
                }
                None => false,
            }
        }
        _ => true,
    }
}

/// AnnotatedDateTime[Zoned, TimeRequired] (and the instant form).
fn annotated_date_time(s: &str, zoned: bool, time_required: bool, instant: bool) -> Option<Parsed> {
    let mut p = P::new(s);
    let mut out = Parsed::default();
    let (y, m, d) = date(&mut p)?;
    out.year = Some(y);
    out.month = m;
    out.day = Some(d);
    if matches!(p.peek(), Some(b'T') | Some(b't') | Some(b' ')) {
        p.i += 1;
        out.time = Some(time(&mut p)?);
        if !date_time_offset(&mut p, &mut out, zoned || instant) {
            return None;
        }
    } else if time_required || instant {
        return None;
    }
    if instant && !out.z && out.offset.is_none() {
        return None;
    }
    if !annotations(&mut p, &mut out) || !p.at_end() {
        return None;
    }
    if zoned && out.tz_annotation.is_none() {
        return None;
    }
    if !iso::is_valid_date(y as f64, f64::from(m), f64::from(d)) {
        return None;
    }
    Some(out)
}

fn valid_year_month_text(s: &[u8]) -> bool {
    let Ok(text) = std::str::from_utf8(s) else {
        return false;
    };
    let mut p = P::new(text);
    if year(&mut p).is_none() {
        return false;
    }
    p.eat(b'-');
    month(&mut p).is_some() && p.at_end()
}

fn valid_month_day_text(s: &[u8]) -> bool {
    let Ok(text) = std::str::from_utf8(s) else {
        return false;
    };
    let mut p = P::new(text);
    if text.starts_with("--") {
        p.i = 2;
    }
    let Some(m) = month(&mut p) else {
        return false;
    };
    p.eat(b'-');
    let Some(d) = day(&mut p) else {
        return false;
    };
    p.at_end() && d <= iso::days_in_month(1972, m)
}

fn annotated_time(s: &str) -> Option<Parsed> {
    let mut p = P::new(s);
    let mut out = Parsed::default();
    let designated = matches!(p.peek(), Some(b'T') | Some(b't'));
    if designated {
        p.i += 1;
    }
    let start = p.i;
    out.time = Some(time(&mut p)?);
    if !date_time_offset(&mut p, &mut out, false) {
        return None;
    }
    let end = p.i;
    if !designated {
        let text = &p.s[start..end];
        if valid_year_month_text(text) || valid_month_day_text(text) {
            return None;
        }
    }
    if !annotations(&mut p, &mut out) || !p.at_end() {
        return None;
    }
    Some(out)
}

fn annotated_year_month(s: &str) -> Option<Parsed> {
    let mut p = P::new(s);
    let mut out = Parsed::default();
    let y = year(&mut p)?;
    p.eat(b'-');
    let m = month(&mut p)?;
    if !annotations(&mut p, &mut out) || !p.at_end() {
        return None;
    }
    if let Some(cal) = &out.calendar
        && !cal.eq_ignore_ascii_case("iso8601")
    {
        return None;
    }
    out.year = Some(y);
    out.month = m;
    out.day = None;
    Some(out)
}

fn annotated_month_day(s: &str) -> Option<Parsed> {
    let mut p = P::new(s);
    let mut out = Parsed::default();
    if s.starts_with("--") {
        p.i = 2;
    }
    let m = month(&mut p)?;
    p.eat(b'-');
    let d = day(&mut p)?;
    if !annotations(&mut p, &mut out) || !p.at_end() {
        return None;
    }
    if let Some(cal) = &out.calendar
        && !cal.eq_ignore_ascii_case("iso8601")
    {
        return None;
    }
    if !iso::is_valid_date(1972.0, f64::from(m), f64::from(d)) {
        return None;
    }
    out.year = None;
    out.month = m;
    out.day = Some(d);
    Some(out)
}

/// ParseISODateTime against one goal symbol.
fn parse_goal(s: &str, goal: Goal) -> Option<Parsed> {
    match goal {
        Goal::DateTime => annotated_date_time(s, false, false, false),
        Goal::Zoned => annotated_date_time(s, true, false, false),
        Goal::Instant => annotated_date_time(s, false, true, true),
        Goal::Time => annotated_time(s).or_else(|| annotated_date_time(s, false, true, false)),
        Goal::YearMonth => {
            annotated_year_month(s).or_else(|| annotated_date_time(s, false, false, false))
        }
        Goal::MonthDay => {
            annotated_month_day(s).or_else(|| annotated_date_time(s, false, false, false))
        }
    }
}

/// ParseISODateTime: the first goal that matches.
pub(crate) fn parse_iso(s: &str, goals: &[Goal]) -> Option<Parsed> {
    if !s.is_ascii() || s.len() > 1000 {
        return None;
    }
    goals.iter().find_map(|&g| parse_goal(s, g))
}

/// A parsed duration: sign and each field (exact integers as `f64`;
/// minutes and smaller come from fractions exactly).
pub(crate) struct ParsedDuration {
    pub fields: [f64; 10],
}

fn decimal_digits(p: &mut P<'_>) -> Option<String> {
    let start = p.i;
    while p.peek().is_some_and(|c| c.is_ascii_digit()) {
        p.i += 1;
    }
    (p.i > start).then(|| String::from_utf8_lossy(&p.s[start..p.i]).into_owned())
}

fn digits_to_f64(d: &str) -> f64 {
    d.parse::<f64>().unwrap_or(f64::INFINITY)
}

/// ParseTemporalDurationString's grammar and values.
pub(crate) fn parse_duration(s: &str) -> Option<ParsedDuration> {
    if !s.is_ascii() || s.len() > 1000 {
        return None;
    }
    let mut p = P::new(s);
    let negative = match p.peek() {
        Some(b'-') => {
            p.i += 1;
            true
        }
        Some(b'+') => {
            p.i += 1;
            false
        }
        _ => false,
    };
    if !matches!(p.peek(), Some(b'P') | Some(b'p')) {
        return None;
    }
    p.i += 1;
    let mut f = [0f64; 10];
    let mut any = false;
    // Date part: Y, M, W, D in order, each optional.
    let date_units = [b'Y', b'M', b'W', b'D'];
    let mut next_date = 0;
    loop {
        if matches!(p.peek(), Some(b'T') | Some(b't')) || p.at_end() {
            break;
        }
        let d = decimal_digits(&mut p)?;
        let c = p.peek()?.to_ascii_uppercase();
        p.i += 1;
        let idx = date_units.iter().position(|&u| u == c)?;
        if idx < next_date {
            return None;
        }
        next_date = idx + 1;
        f[idx] = digits_to_f64(&d);
        any = true;
    }
    // Time part.
    let mut frac_ns: i128 = 0;
    let mut frac_unit: Option<usize> = None;
    if matches!(p.peek(), Some(b'T') | Some(b't')) {
        p.i += 1;
        let mut any_time = false;
        let time_units = [b'H', b'M', b'S'];
        let mut next_time = 0;
        while !p.at_end() {
            if frac_unit.is_some() {
                return None;
            }
            let d = decimal_digits(&mut p)?;
            let mut frac: Option<(u32, usize)> = None;
            if matches!(p.peek(), Some(b'.') | Some(b',')) {
                p.i += 1;
                frac = Some(fraction(&mut p)?);
            }
            let c = p.peek()?.to_ascii_uppercase();
            p.i += 1;
            let idx = time_units.iter().position(|&u| u == c)?;
            if idx < next_time {
                return None;
            }
            next_time = idx + 1;
            f[4 + idx] = digits_to_f64(&d);
            if let Some((v, n)) = frac {
                let unit_ns: i128 = match idx {
                    0 => 3_600_000_000_000,
                    1 => 60_000_000_000,
                    _ => 1_000_000_000,
                };
                frac_ns = i128::from(v) * unit_ns / 10i128.pow(n as u32);
                frac_unit = Some(idx);
            }
            any_time = true;
        }
        if !any_time {
            return None;
        }
        any = true;
    }
    if !any || !p.at_end() {
        return None;
    }
    // Distribute the fraction to the smaller units.
    if let Some(unit) = frac_unit {
        let mut rest = frac_ns;
        if unit == 0 {
            f[5] = (rest / 60_000_000_000) as f64;
            rest %= 60_000_000_000;
        }
        if unit <= 1 {
            f[6] = (rest / 1_000_000_000) as f64;
            rest %= 1_000_000_000;
        }
        f[7] = (rest / 1_000_000) as f64;
        f[8] = (rest / 1000 % 1000) as f64;
        f[9] = (rest % 1000) as f64;
    }
    if negative {
        for v in f.iter_mut() {
            if *v != 0.0 {
                *v = -*v;
            }
        }
    }
    Some(ParsedDuration { fields: f })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_strings() {
        let r = parse_iso("2020-01-01T12:30:45.123456789+05:30[Asia/Kolkata][u-ca=iso8601]", &[Goal::Zoned]);
        let r = r.expect("zoned");
        assert_eq!(r.year, Some(2020));
        assert_eq!(r.offset.as_ref().map(|o| o.1), Some(19_800_000_000_000));
        assert_eq!(r.tz_annotation.as_deref(), Some("Asia/Kolkata"));
        assert!(parse_iso("2021-12", &[Goal::Time]).is_none());
        assert!(parse_iso("0230", &[Goal::Time]).is_some());
        assert!(parse_iso("2020-01-01T00:00Z", &[Goal::DateTime]).is_none());
        assert!(parse_iso("2020-01-01T00:00Z", &[Goal::Instant]).is_some());
        assert!(parse_iso("-000000-01-01", &[Goal::DateTime]).is_none());
        let d = parse_duration("-PT1.5H").expect("duration");
        assert_eq!(d.fields[4], -1.0);
        assert_eq!(d.fields[5], -30.0);
        assert!(parse_duration("PT").is_none());
        assert!(parse_duration("P1M1Y").is_none());
    }
}
