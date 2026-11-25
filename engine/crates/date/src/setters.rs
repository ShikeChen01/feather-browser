//! ECMA-262 clause 21.4.4.20–21.4.4.35 and Annex B.2.3.2 setter functions.
//!
//! Each function takes the old time value `t` and the new field value(s),
//! returning the updated clipped time value (or `f64::NAN`).

use crate::TimeZone;
use crate::ops::{
    date_from_time, day, hour_from_time, local_time, make_date, make_day, make_full_year,
    make_time, min_from_time, month_from_time, ms_from_time, sec_from_time, time_clip,
    time_within_day, utc, year_from_time,
};

/// `Date.prototype.setTime(time)` (ECMA-262 21.4.4.27).
#[inline]
#[must_use]
pub fn set_time(time: f64) -> f64 {
    time_clip(time)
}

/// `Date.prototype.setMilliseconds(ms)` (ECMA-262 21.4.4.23).
#[must_use]
pub fn set_milliseconds<Z: TimeZone + ?Sized>(t: f64, ms: f64, tz: &Z) -> f64 {
    let t = local_time(t, tz);
    if !t.is_finite() {
        return f64::NAN;
    }
    let time = make_time(hour_from_time(t), min_from_time(t), sec_from_time(t), ms);
    time_clip(utc(make_date(day(t), time), tz))
}

/// `Date.prototype.setUTCMilliseconds(ms)` (ECMA-262 21.4.4.32).
#[must_use]
pub fn set_utc_milliseconds(t: f64, ms: f64) -> f64 {
    if !t.is_finite() {
        return f64::NAN;
    }
    let time = make_time(hour_from_time(t), min_from_time(t), sec_from_time(t), ms);
    time_clip(make_date(day(t), time))
}

/// `Date.prototype.setSeconds(sec [, ms])` (ECMA-262 21.4.4.26).
#[must_use]
pub fn set_seconds<Z: TimeZone + ?Sized>(t: f64, sec: f64, ms: Option<f64>, tz: &Z) -> f64 {
    let t = local_time(t, tz);
    if !t.is_finite() {
        return f64::NAN;
    }
    let milli = ms.unwrap_or_else(|| ms_from_time(t));
    let time = make_time(hour_from_time(t), min_from_time(t), sec, milli);
    time_clip(utc(make_date(day(t), time), tz))
}

/// `Date.prototype.setUTCSeconds(sec [, ms])` (ECMA-262 21.4.4.35).
#[must_use]
pub fn set_utc_seconds(t: f64, sec: f64, ms: Option<f64>) -> f64 {
    if !t.is_finite() {
        return f64::NAN;
    }
    let milli = ms.unwrap_or_else(|| ms_from_time(t));
    let time = make_time(hour_from_time(t), min_from_time(t), sec, milli);
    time_clip(make_date(day(t), time))
}

/// `Date.prototype.setMinutes(min [, sec [, ms]])` (ECMA-262 21.4.4.24).
#[must_use]
pub fn set_minutes<Z: TimeZone + ?Sized>(
    t: f64,
    min: f64,
    sec: Option<f64>,
    ms: Option<f64>,
    tz: &Z,
) -> f64 {
    let t = local_time(t, tz);
    if !t.is_finite() {
        return f64::NAN;
    }
    let s = sec.unwrap_or_else(|| sec_from_time(t));
    let milli = ms.unwrap_or_else(|| ms_from_time(t));
    let time = make_time(hour_from_time(t), min, s, milli);
    time_clip(utc(make_date(day(t), time), tz))
}

/// `Date.prototype.setUTCMinutes(min [, sec [, ms]])` (ECMA-262 21.4.4.33).
#[must_use]
pub fn set_utc_minutes(t: f64, min: f64, sec: Option<f64>, ms: Option<f64>) -> f64 {
    if !t.is_finite() {
        return f64::NAN;
    }
    let s = sec.unwrap_or_else(|| sec_from_time(t));
    let milli = ms.unwrap_or_else(|| ms_from_time(t));
    let time = make_time(hour_from_time(t), min, s, milli);
    time_clip(make_date(day(t), time))
}

/// `Date.prototype.setHours(hour [, min [, sec [, ms]]])` (ECMA-262 21.4.4.22).
#[must_use]
pub fn set_hours<Z: TimeZone + ?Sized>(
    t: f64,
    hour: f64,
    min: Option<f64>,
    sec: Option<f64>,
    ms: Option<f64>,
    tz: &Z,
) -> f64 {
    let t = local_time(t, tz);
    if !t.is_finite() {
        return f64::NAN;
    }
    let m = min.unwrap_or_else(|| min_from_time(t));
    let s = sec.unwrap_or_else(|| sec_from_time(t));
    let milli = ms.unwrap_or_else(|| ms_from_time(t));
    let time = make_time(hour, m, s, milli);
    time_clip(utc(make_date(day(t), time), tz))
}

/// `Date.prototype.setUTCHours(hour [, min [, sec [, ms]]])` (ECMA-262 21.4.4.31).
#[must_use]
pub fn set_utc_hours(
    t: f64,
    hour: f64,
    min: Option<f64>,
    sec: Option<f64>,
    ms: Option<f64>,
) -> f64 {
    if !t.is_finite() {
        return f64::NAN;
    }
    let m = min.unwrap_or_else(|| min_from_time(t));
    let s = sec.unwrap_or_else(|| sec_from_time(t));
    let milli = ms.unwrap_or_else(|| ms_from_time(t));
    let time = make_time(hour, m, s, milli);
    time_clip(make_date(day(t), time))
}

/// `Date.prototype.setDate(date)` (ECMA-262 21.4.4.20).
#[must_use]
pub fn set_date<Z: TimeZone + ?Sized>(t: f64, date: f64, tz: &Z) -> f64 {
    let t = local_time(t, tz);
    if !t.is_finite() {
        return f64::NAN;
    }
    let new_date = make_date(
        make_day(year_from_time(t), month_from_time(t), date),
        time_within_day(t),
    );
    time_clip(utc(new_date, tz))
}

/// `Date.prototype.setUTCDate(date)` (ECMA-262 21.4.4.29).
#[must_use]
pub fn set_utc_date(t: f64, date: f64) -> f64 {
    if !t.is_finite() {
        return f64::NAN;
    }
    let new_date = make_date(
        make_day(year_from_time(t), month_from_time(t), date),
        time_within_day(t),
    );
    time_clip(new_date)
}

/// `Date.prototype.setMonth(month [, date])` (ECMA-262 21.4.4.25).
#[must_use]
pub fn set_month<Z: TimeZone + ?Sized>(t: f64, month: f64, date: Option<f64>, tz: &Z) -> f64 {
    let t = local_time(t, tz);
    if !t.is_finite() {
        return f64::NAN;
    }
    let dt = date.unwrap_or_else(|| date_from_time(t));
    let new_date = make_date(make_day(year_from_time(t), month, dt), time_within_day(t));
    time_clip(utc(new_date, tz))
}

/// `Date.prototype.setUTCMonth(month [, date])` (ECMA-262 21.4.4.34).
#[must_use]
pub fn set_utc_month(t: f64, month: f64, date: Option<f64>) -> f64 {
    if !t.is_finite() {
        return f64::NAN;
    }
    let dt = date.unwrap_or_else(|| date_from_time(t));
    let new_date = make_date(make_day(year_from_time(t), month, dt), time_within_day(t));
    time_clip(new_date)
}

/// `Date.prototype.setFullYear(year [, month [, date]])` (ECMA-262 21.4.4.21).
///
/// Per spec, if `t` is `NaN`, treats the base local time as `+0.0` (1970-01-01 00:00:00 local).
#[must_use]
pub fn set_full_year<Z: TimeZone + ?Sized>(
    t: f64,
    year: f64,
    month: Option<f64>,
    date: Option<f64>,
    tz: &Z,
) -> f64 {
    let base = if t.is_nan() { 0.0 } else { local_time(t, tz) };
    let m = month.unwrap_or_else(|| month_from_time(base));
    let dt = date.unwrap_or_else(|| date_from_time(base));
    let new_date = make_date(make_day(year, m, dt), time_within_day(base));
    time_clip(utc(new_date, tz))
}

/// `Date.prototype.setUTCFullYear(year [, month [, date]])` (ECMA-262 21.4.4.30).
///
/// Per spec, if `t` is `NaN`, treats the base UTC time as `+0.0` (1970-01-01 00:00:00 UTC).
#[must_use]
pub fn set_utc_full_year(t: f64, year: f64, month: Option<f64>, date: Option<f64>) -> f64 {
    let base = if t.is_nan() { 0.0 } else { t };
    let m = month.unwrap_or_else(|| month_from_time(base));
    let dt = date.unwrap_or_else(|| date_from_time(base));
    let new_date = make_date(make_day(year, m, dt), time_within_day(base));
    time_clip(new_date)
}

/// `Date.prototype.setYear(year)` (Annex B.2.3.2).
///
/// If `t` is `NaN`, base local time is `+0.0`. Applies `MakeFullYear` (`0..=99` -> `1900..=1999`).
#[must_use]
pub fn set_year<Z: TimeZone + ?Sized>(t: f64, year: f64, tz: &Z) -> f64 {
    let base = if t.is_nan() { 0.0 } else { local_time(t, tz) };
    if year.is_nan() {
        return f64::NAN;
    }
    let yyyy = make_full_year(year);
    let d = make_day(yyyy, month_from_time(base), date_from_time(base));
    let date = make_date(d, time_within_day(base));
    time_clip(utc(date, tz))
}
