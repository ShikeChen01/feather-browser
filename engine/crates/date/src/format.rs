//! ECMA-262 clause 21.4.4.35–21.4.4.43 Date formatting functions:
//! `toISOString`, `toJSON`, `toUTCString`, `toDateString`, `toTimeString`, `toString`.

use std::fmt::Write;

use crate::ops::{
    MAX_TIME_VALUE, MS_PER_MINUTE, day, day_from_year, days_in_year, hour_from_time, local_time,
    min_from_time, month_and_date_from_day_within_year, ms_from_time, sec_from_time, week_day,
    year_from_time,
};
use crate::{DateError, TimeZone};

const WEEKDAY_NAMES: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
const MONTH_NAMES: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

fn is_valid_tv(t: f64) -> bool {
    t.is_finite() && t.abs() <= MAX_TIME_VALUE
}

struct Parts {
    year: i64,
    month: usize,   // 0..=11
    date: u32,      // 1..=31
    weekday: usize, // 0..=6
    hour: u32,      // 0..=23
    minute: u32,    // 0..=59
    second: u32,    // 0..=59
    ms: u32,        // 0..=999
}

fn decompose(t: f64) -> Parts {
    let y = year_from_time(t);
    let dwy = day(t) - day_from_year(y);
    let (month, date) = month_and_date_from_day_within_year(dwy, days_in_year(y) == 366.0);
    Parts {
        year: y as i64,
        month,
        date: date as u32,
        weekday: week_day(t) as usize,
        hour: hour_from_time(t) as u32,
        minute: min_from_time(t) as u32,
        second: sec_from_time(t) as u32,
        ms: ms_from_time(t) as u32,
    }
}

/// Format year with at least 4 digits (`-0005`, `0005`, `2024`, `10000`, `-271821`).
/// Used by `toUTCString`, `toDateString`, and `toString`.
fn write_year_min4(buf: &mut String, year: i64) {
    if year < 0 {
        let abs_y = year.unsigned_abs();
        let _ = write!(buf, "-{abs_y:04}");
    } else {
        let _ = write!(buf, "{year:04}");
    }
}

/// `Date.prototype.toISOString()` (ECMA-262 21.4.4.36).
///
/// Returns `Err(DateError::InvalidTimeValue)` (corresponding to `RangeError` in JS)
/// if `t` is `NaN` or outside `[-8.64e15, 8.64e15]`.
pub fn to_iso_string(t: f64) -> Result<String, DateError> {
    if !is_valid_tv(t) {
        return Err(DateError::InvalidTimeValue);
    }
    let p = decompose(t);
    let mut out = String::with_capacity(28);
    if (0..=9999).contains(&p.year) {
        let _ = write!(out, "{:04}", p.year);
    } else if p.year < 0 {
        let abs_y = p.year.unsigned_abs();
        let _ = write!(out, "-{abs_y:06}");
    } else {
        let _ = write!(out, "+{:06}", p.year);
    }
    let _ = write!(
        out,
        "-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}Z",
        p.month + 1,
        p.date,
        p.hour,
        p.minute,
        p.second,
        p.ms
    );
    Ok(out)
}

/// `Date.prototype.toJSON()` rule (ECMA-262 21.4.4.37):
/// returns `None` (`null` in JS) for invalid dates, and `Some(to_iso_string(t))` otherwise.
#[must_use]
pub fn to_json(t: f64) -> Option<String> {
    to_iso_string(t).ok()
}

/// `Date.prototype.toUTCString()` (ECMA-262 21.4.4.43) and Annex B `toGMTString()`.
#[must_use]
pub fn to_utc_string(t: f64) -> String {
    if !is_valid_tv(t) {
        return "Invalid Date".to_string();
    }
    let p = decompose(t);
    let mut out = String::with_capacity(32);
    let _ = write!(
        out,
        "{}, {:02} {} ",
        WEEKDAY_NAMES[p.weekday], p.date, MONTH_NAMES[p.month]
    );
    write_year_min4(&mut out, p.year);
    let _ = write!(out, " {:02}:{:02}:{:02} GMT", p.hour, p.minute, p.second);
    out
}

/// Annex B.2.3.3 `Date.prototype.toGMTString()` (alias of `toUTCString`).
#[inline]
#[must_use]
pub fn to_gmt_string(t: f64) -> String {
    to_utc_string(t)
}

/// `Date.prototype.toDateString()` (ECMA-262 21.4.4.35 / `DateString(tv)`).
#[must_use]
pub fn to_date_string<Z: TimeZone + ?Sized>(t: f64, tz: &Z) -> String {
    if !is_valid_tv(t) {
        return "Invalid Date".to_string();
    }
    let local = local_time(t, tz);
    if !local.is_finite() {
        return "Invalid Date".to_string();
    }
    let p = decompose(local);
    let mut out = String::with_capacity(18);
    let _ = write!(
        out,
        "{} {} {:02} ",
        WEEKDAY_NAMES[p.weekday], MONTH_NAMES[p.month], p.date
    );
    write_year_min4(&mut out, p.year);
    out
}

/// Format `TimeString(tv) + TimeZoneString(tv)` with an explicit optional zone display name.
#[must_use]
pub fn to_time_string_with_name<Z: TimeZone + ?Sized>(
    t: f64,
    tz: &Z,
    tz_name: Option<&str>,
) -> String {
    if !is_valid_tv(t) {
        return "Invalid Date".to_string();
    }
    let offset_ms = tz.offset_for_utc(t);
    let local = t + offset_ms;
    if !local.is_finite() {
        return "Invalid Date".to_string();
    }
    let p = decompose(local);
    let mut out = String::with_capacity(48);
    let _ = write!(out, "{:02}:{:02}:{:02} ", p.hour, p.minute, p.second);
    write_tz_string(&mut out, offset_ms, tz_name);
    out
}

/// `Date.prototype.toTimeString()` (ECMA-262 21.4.4.42), obtaining any bracketed
/// time-zone name from `tz.name_for_utc(t)`.
#[must_use]
pub fn to_time_string<Z: TimeZone + ?Sized>(t: f64, tz: &Z) -> String {
    if !is_valid_tv(t) {
        return "Invalid Date".to_string();
    }
    let name = tz.name_for_utc(t);
    to_time_string_with_name(t, tz, name.as_deref())
}

/// `Date.prototype.toString()` (ECMA-262 21.4.4.41) with an explicit optional zone display name.
#[must_use]
pub fn to_string_with_name<Z: TimeZone + ?Sized>(
    t: f64,
    tz: &Z,
    tz_name: Option<&str>,
) -> String {
    if !is_valid_tv(t) {
        return "Invalid Date".to_string();
    }
    let offset_ms = tz.offset_for_utc(t);
    let local = t + offset_ms;
    if !local.is_finite() {
        return "Invalid Date".to_string();
    }
    let p = decompose(local);
    let mut out = String::with_capacity(64);
    let _ = write!(
        out,
        "{} {} {:02} ",
        WEEKDAY_NAMES[p.weekday], MONTH_NAMES[p.month], p.date
    );
    write_year_min4(&mut out, p.year);
    let _ = write!(out, " {:02}:{:02}:{:02} ", p.hour, p.minute, p.second);
    write_tz_string(&mut out, offset_ms, tz_name);
    out
}

/// `Date.prototype.toString()` (ECMA-262 21.4.4.41), obtaining any bracketed
/// time-zone name from `tz.name_for_utc(t)`.
#[must_use]
pub fn to_string<Z: TimeZone + ?Sized>(t: f64, tz: &Z) -> String {
    if !is_valid_tv(t) {
        return "Invalid Date".to_string();
    }
    let name = tz.name_for_utc(t);
    to_string_with_name(t, tz, name.as_deref())
}

/// ECMA-262 21.4.4.41.3 `TimeZoneString(tv)`: `GMT[+-]HHMM` + optional ` (Name)`.
fn write_tz_string(out: &mut String, offset_ms: f64, tz_name: Option<&str>) {
    let sign = if offset_ms >= 0.0 { '+' } else { '-' };
    let total_min = (offset_ms.abs() / MS_PER_MINUTE).floor() as u64;
    let hh = total_min / 60;
    let mm = total_min % 60;
    let _ = write!(out, "GMT{sign}{hh:02}{mm:02}");
    if let Some(name) = tz_name
        && !name.is_empty()
    {
        let _ = write!(out, " ({name})");
    }
}
