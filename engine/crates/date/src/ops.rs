//! ECMA-262 clause 21.4.1 abstract operations, getters, and field constructors.
//!
//! All time values are IEEE 754 `f64` milliseconds since 1970-01-01T00:00:00.000Z
//! (`f64::NAN` represents an invalid date).

use crate::TimeZone;

/// Milliseconds per second (`1_000`).
pub const MS_PER_SECOND: f64 = 1_000.0;
/// Milliseconds per minute (`60_000`).
pub const MS_PER_MINUTE: f64 = 60_000.0;
/// Milliseconds per hour (`3_600_000`).
pub const MS_PER_HOUR: f64 = 3_600_000.0;
/// Milliseconds per day (`86_400_000`).
pub const MS_PER_DAY: f64 = 86_400_000.0;
/// Hours per day (`24`).
pub const HOURS_PER_DAY: f64 = 24.0;
/// Minutes per hour (`60`).
pub const MINUTES_PER_HOUR: f64 = 60.0;
/// Seconds per minute (`60`).
pub const SECONDS_PER_MINUTE: f64 = 60.0;
/// Maximum valid time value magnitude (`8.64e15` ms = 100,000,000 days).
pub const MAX_TIME_VALUE: f64 = 8.64e15;

const MONTH_START_NON_LEAP: [f64; 12] = [
    0.0, 31.0, 59.0, 90.0, 120.0, 151.0, 181.0, 212.0, 243.0, 273.0, 304.0, 334.0,
];

/// Normalize `-0.0` to `+0.0`.
#[inline]
pub(crate) fn norm_zero(x: f64) -> f64 {
    if x == 0.0 { 0.0 } else { x }
}

/// Mathematical modulo `x modulo m` for positive `m`: always in `[0, m)` for finite `x`.
#[inline]
pub(crate) fn ecma_modulo(x: f64, m: f64) -> f64 {
    if !x.is_finite() {
        return f64::NAN;
    }
    let r = x % m;
    if r < 0.0 {
        let res = r + m;
        // Guard against tiny negative `r` where `r + m` rounds up to `m` in IEEE 754.
        if res == m { 0.0 } else { norm_zero(res) }
    } else {
        norm_zero(r)
    }
}

/// ECMA-262 7.1.5 `ToIntegerOrInfinity` on an `f64`.
///
/// Maps `NaN` and `±0.0` to `+0.0`, preserves `±Infinity`, and truncates finite
/// values toward zero (normalizing `-0.0` to `+0.0`).
#[inline]
#[must_use]
pub fn to_integer_or_infinity(x: f64) -> f64 {
    if x.is_nan() || x == 0.0 {
        0.0
    } else if !x.is_finite() {
        x
    } else {
        norm_zero(x.trunc())
    }
}

/// ECMA-262 21.4.1.2 `Day(t) = floor(t / msPerDay)`.
#[inline]
#[must_use]
pub fn day(t: f64) -> f64 {
    if !t.is_finite() {
        return f64::NAN;
    }
    norm_zero((t / MS_PER_DAY).floor())
}

/// ECMA-262 21.4.1.2 `TimeWithinDay(t) = t modulo msPerDay`.
#[inline]
#[must_use]
pub fn time_within_day(t: f64) -> f64 {
    ecma_modulo(t, MS_PER_DAY)
}

/// ECMA-262 21.4.1.3 `DaysInYear(y)`: `366.0` for leap years, `365.0` otherwise.
#[inline]
#[must_use]
pub fn days_in_year(y: f64) -> f64 {
    if !y.is_finite() {
        return f64::NAN;
    }
    if y % 4.0 != 0.0 {
        365.0
    } else if y % 100.0 != 0.0 {
        366.0
    } else if y % 400.0 != 0.0 {
        365.0
    } else {
        366.0
    }
}

/// ECMA-262 21.4.1.3 `DayFromYear(y)`.
#[inline]
#[must_use]
pub fn day_from_year(y: f64) -> f64 {
    if !y.is_finite() {
        return f64::NAN;
    }
    norm_zero(
        365.0 * (y - 1970.0)
            + ((y - 1969.0) / 4.0).floor()
            - ((y - 1901.0) / 100.0).floor()
            + ((y - 1601.0) / 400.0).floor(),
    )
}

/// ECMA-262 21.4.1.3 `TimeFromYear(y) = msPerDay * DayFromYear(y)`.
#[inline]
#[must_use]
pub fn time_from_year(y: f64) -> f64 {
    norm_zero(MS_PER_DAY * day_from_year(y))
}

/// ECMA-262 21.4.1.3 `YearFromTime(t)`: largest integer `y` with `TimeFromYear(y) <= t`.
#[must_use]
pub fn year_from_time(t: f64) -> f64 {
    if !t.is_finite() {
        return f64::NAN;
    }
    let d = day(t);
    // Exact Gregorian mean year length is 365.2425 days; discrepancy is < 2.5 days for all years.
    let mut y = (d / 365.2425).floor() + 1970.0;
    for _ in 0..8 {
        if day_from_year(y) > d {
            let next = y - 1.0;
            if next == y {
                break;
            }
            y = next;
        } else {
            break;
        }
    }
    for _ in 0..8 {
        let next = y + 1.0;
        if next == y {
            break;
        }
        if day_from_year(next) <= d {
            y = next;
        } else {
            break;
        }
    }
    norm_zero(y)
}

/// ECMA-262 21.4.1.3 `InLeapYear(t)`: `1.0` if `t` is in a leap year, `0.0` otherwise.
#[inline]
#[must_use]
pub fn in_leap_year(t: f64) -> f64 {
    if !t.is_finite() {
        return f64::NAN;
    }
    if days_in_year(year_from_time(t)) == 366.0 {
        1.0
    } else {
        0.0
    }
}

/// ECMA-262 21.4.1.4 `DayWithinYear(t) = Day(t) - DayFromYear(YearFromTime(t))`.
#[inline]
#[must_use]
pub fn day_within_year(t: f64) -> f64 {
    if !t.is_finite() {
        return f64::NAN;
    }
    norm_zero(day(t) - day_from_year(year_from_time(t)))
}

/// Helper returning `(month 0..=11, date 1..=31)` from `(day_within_year, is_leap)`.
pub(crate) fn month_and_date_from_day_within_year(dwy: f64, is_leap: bool) -> (usize, f64) {
    let leap = if is_leap { 1.0 } else { 0.0 };
    if dwy < 31.0 {
        (0, dwy + 1.0)
    } else if dwy < 59.0 + leap {
        (1, dwy - 30.0)
    } else if dwy < 90.0 + leap {
        (2, dwy - (58.0 + leap))
    } else if dwy < 120.0 + leap {
        (3, dwy - (89.0 + leap))
    } else if dwy < 151.0 + leap {
        (4, dwy - (119.0 + leap))
    } else if dwy < 181.0 + leap {
        (5, dwy - (150.0 + leap))
    } else if dwy < 212.0 + leap {
        (6, dwy - (180.0 + leap))
    } else if dwy < 243.0 + leap {
        (7, dwy - (211.0 + leap))
    } else if dwy < 273.0 + leap {
        (8, dwy - (242.0 + leap))
    } else if dwy < 304.0 + leap {
        (9, dwy - (272.0 + leap))
    } else if dwy < 334.0 + leap {
        (10, dwy - (303.0 + leap))
    } else {
        (11, dwy - (333.0 + leap))
    }
}

/// ECMA-262 21.4.1.4 `MonthFromTime(t)` (`0.0` = January .. `11.0` = December).
#[must_use]
pub fn month_from_time(t: f64) -> f64 {
    if !t.is_finite() {
        return f64::NAN;
    }
    let y = year_from_time(t);
    let dwy = day(t) - day_from_year(y);
    let (m, _) = month_and_date_from_day_within_year(dwy, days_in_year(y) == 366.0);
    m as f64
}

/// ECMA-262 21.4.1.5 `DateFromTime(t)` (`1.0` .. `31.0`).
#[must_use]
pub fn date_from_time(t: f64) -> f64 {
    if !t.is_finite() {
        return f64::NAN;
    }
    let y = year_from_time(t);
    let dwy = day(t) - day_from_year(y);
    let (_, d) = month_and_date_from_day_within_year(dwy, days_in_year(y) == 366.0);
    d
}

/// ECMA-262 21.4.1.6 `WeekDay(t)` (`0.0` = Sunday .. `6.0` = Saturday).
#[inline]
#[must_use]
pub fn week_day(t: f64) -> f64 {
    if !t.is_finite() {
        return f64::NAN;
    }
    ecma_modulo(day(t) + 4.0, 7.0)
}

/// ECMA-262 21.4.1.10 `HourFromTime(t)` (`0.0` .. `23.0`).
#[inline]
#[must_use]
pub fn hour_from_time(t: f64) -> f64 {
    if !t.is_finite() {
        return f64::NAN;
    }
    ecma_modulo((t / MS_PER_HOUR).floor(), HOURS_PER_DAY)
}

/// ECMA-262 21.4.1.10 `MinFromTime(t)` (`0.0` .. `59.0`).
#[inline]
#[must_use]
pub fn min_from_time(t: f64) -> f64 {
    if !t.is_finite() {
        return f64::NAN;
    }
    ecma_modulo((t / MS_PER_MINUTE).floor(), MINUTES_PER_HOUR)
}

/// ECMA-262 21.4.1.10 `SecFromTime(t)` (`0.0` .. `59.0`).
#[inline]
#[must_use]
pub fn sec_from_time(t: f64) -> f64 {
    if !t.is_finite() {
        return f64::NAN;
    }
    ecma_modulo((t / MS_PER_SECOND).floor(), SECONDS_PER_MINUTE)
}

/// ECMA-262 21.4.1.10 `msFromTime(t)` (`0.0` .. `999.0`).
#[inline]
#[must_use]
pub fn ms_from_time(t: f64) -> f64 {
    ecma_modulo(t, MS_PER_SECOND)
}

/// ECMA-262 21.4.1.11 `MakeTime(hour, min, sec, ms)`.
#[must_use]
pub fn make_time(hour: f64, min: f64, sec: f64, ms: f64) -> f64 {
    if !hour.is_finite() || !min.is_finite() || !sec.is_finite() || !ms.is_finite() {
        return f64::NAN;
    }
    let h = to_integer_or_infinity(hour);
    let m = to_integer_or_infinity(min);
    let s = to_integer_or_infinity(sec);
    let milli = to_integer_or_infinity(ms);
    let t = ((h * MS_PER_HOUR + m * MS_PER_MINUTE) + s * MS_PER_SECOND) + milli;
    norm_zero(t)
}

/// ECMA-262 21.4.1.12 `MakeDay(year, month, date)`.
#[must_use]
pub fn make_day(year: f64, month: f64, date: f64) -> f64 {
    if !year.is_finite() || !month.is_finite() || !date.is_finite() {
        return f64::NAN;
    }
    let y = to_integer_or_infinity(year);
    let m = to_integer_or_infinity(month);
    let dt = to_integer_or_infinity(date);

    let ym = y + (m / 12.0).floor();
    if !ym.is_finite() {
        return f64::NAN;
    }
    let mn = ecma_modulo(m, 12.0) as usize;
    let is_leap = days_in_year(ym) == 366.0;
    let month_offset = MONTH_START_NON_LEAP[mn] + if is_leap && mn >= 2 { 1.0 } else { 0.0 };

    let day_start = day_from_year(ym) + month_offset;
    // ECMA-262 21.4.1.12 step 7: requires a finite time value `t` for (ym, mn, 1).
    if !(day_start * MS_PER_DAY).is_finite() {
        return f64::NAN;
    }
    norm_zero((day_start + dt) - 1.0)
}

/// ECMA-262 21.4.1.13 `MakeDate(day, time)`.
#[inline]
#[must_use]
pub fn make_date(day_val: f64, time_val: f64) -> f64 {
    if !day_val.is_finite() || !time_val.is_finite() {
        return f64::NAN;
    }
    let tv = day_val * MS_PER_DAY + time_val;
    if !tv.is_finite() {
        f64::NAN
    } else {
        norm_zero(tv)
    }
}

/// ECMA-262 21.4.1.14 `MakeFullYear(year)`: maps truncated `0..=99` to `1900..=1999`.
#[inline]
#[must_use]
pub fn make_full_year(year: f64) -> f64 {
    if year.is_nan() {
        return f64::NAN;
    }
    let truncated = to_integer_or_infinity(year);
    if (0.0..=99.0).contains(&truncated) {
        1900.0 + truncated
    } else {
        truncated
    }
}

/// ECMA-262 21.4.1.15 `TimeClip(time)`.
///
/// Rejects non-finite values and magnitudes strictly exceeding `8.64e15`,
/// truncating valid values toward zero and normalizing `-0.0` to `+0.0`.
#[inline]
#[must_use]
pub fn time_clip(time: f64) -> f64 {
    if !time.is_finite() || time.abs() > MAX_TIME_VALUE {
        return f64::NAN;
    }
    to_integer_or_infinity(time)
}

/// ECMA-262 21.4.1.8 `LocalTime(t)`: converts UTC time value `t` to local time value.
#[inline]
#[must_use]
pub fn local_time<Z: TimeZone + ?Sized>(t: f64, tz: &Z) -> f64 {
    if !t.is_finite() {
        return f64::NAN;
    }
    norm_zero(t + tz.offset_for_utc(t))
}

/// ECMA-262 21.4.1.9 `UTC(t)`: converts local time value `t` to UTC time value
/// (using `tz.offset_for_local` with spec disambiguation for skipped/repeated times).
#[inline]
#[must_use]
pub fn utc<Z: TimeZone + ?Sized>(t: f64, tz: &Z) -> f64 {
    if !t.is_finite() {
        return f64::NAN;
    }
    norm_zero(t - tz.offset_for_local(t))
}

/// `Date.UTC(year, month=0, date=1, hours=0, minutes=0, seconds=0, ms=0)` (ECMA-262 21.4.3.4).
#[must_use]
pub fn date_utc(
    year: f64,
    month: Option<f64>,
    date: Option<f64>,
    hours: Option<f64>,
    minutes: Option<f64>,
    seconds: Option<f64>,
    ms: Option<f64>,
) -> f64 {
    let yr = make_full_year(year);
    let m = month.unwrap_or(0.0);
    let dt = date.unwrap_or(1.0);
    let h = hours.unwrap_or(0.0);
    let min = minutes.unwrap_or(0.0);
    let s = seconds.unwrap_or(0.0);
    let milli = ms.unwrap_or(0.0);
    time_clip(make_date(make_day(yr, m, dt), make_time(h, min, s, milli)))
}

/// `new Date(year, month, date=1, hours=0, minutes=0, seconds=0, ms=0)` in local time
/// (ECMA-262 21.4.2.1).
#[allow(clippy::too_many_arguments)]
#[must_use]
pub fn date_local<Z: TimeZone + ?Sized>(
    tz: &Z,
    year: f64,
    month: f64,
    date: Option<f64>,
    hours: Option<f64>,
    minutes: Option<f64>,
    seconds: Option<f64>,
    ms: Option<f64>,
) -> f64 {
    let yr = make_full_year(year);
    let dt = date.unwrap_or(1.0);
    let h = hours.unwrap_or(0.0);
    let min = minutes.unwrap_or(0.0);
    let s = seconds.unwrap_or(0.0);
    let milli = ms.unwrap_or(0.0);
    let final_date = make_date(make_day(yr, month, dt), make_time(h, min, s, milli));
    time_clip(utc(final_date, tz))
}

// ============================================================================
// UTC and Local Getters (ECMA-262 21.4.4.2–21.4.4.19 & Annex B.2.3.1)
// ============================================================================

/// `Date.prototype.getUTCFullYear()`.
#[inline]
#[must_use]
pub fn get_utc_full_year(t: f64) -> f64 {
    year_from_time(t)
}

/// `Date.prototype.getUTCMonth()`.
#[inline]
#[must_use]
pub fn get_utc_month(t: f64) -> f64 {
    month_from_time(t)
}

/// `Date.prototype.getUTCDate()`.
#[inline]
#[must_use]
pub fn get_utc_date(t: f64) -> f64 {
    date_from_time(t)
}

/// `Date.prototype.getUTCDay()`.
#[inline]
#[must_use]
pub fn get_utc_day(t: f64) -> f64 {
    week_day(t)
}

/// `Date.prototype.getUTCHours()`.
#[inline]
#[must_use]
pub fn get_utc_hours(t: f64) -> f64 {
    hour_from_time(t)
}

/// `Date.prototype.getUTCMinutes()`.
#[inline]
#[must_use]
pub fn get_utc_minutes(t: f64) -> f64 {
    min_from_time(t)
}

/// `Date.prototype.getUTCSeconds()`.
#[inline]
#[must_use]
pub fn get_utc_seconds(t: f64) -> f64 {
    sec_from_time(t)
}

/// `Date.prototype.getUTCMilliseconds()`.
#[inline]
#[must_use]
pub fn get_utc_milliseconds(t: f64) -> f64 {
    ms_from_time(t)
}

/// `Date.prototype.getFullYear()`.
#[inline]
#[must_use]
pub fn get_full_year<Z: TimeZone + ?Sized>(t: f64, tz: &Z) -> f64 {
    year_from_time(local_time(t, tz))
}

/// `Date.prototype.getMonth()`.
#[inline]
#[must_use]
pub fn get_month<Z: TimeZone + ?Sized>(t: f64, tz: &Z) -> f64 {
    month_from_time(local_time(t, tz))
}

/// `Date.prototype.getDate()`.
#[inline]
#[must_use]
pub fn get_date<Z: TimeZone + ?Sized>(t: f64, tz: &Z) -> f64 {
    date_from_time(local_time(t, tz))
}

/// `Date.prototype.getDay()`.
#[inline]
#[must_use]
pub fn get_day<Z: TimeZone + ?Sized>(t: f64, tz: &Z) -> f64 {
    week_day(local_time(t, tz))
}

/// `Date.prototype.getHours()`.
#[inline]
#[must_use]
pub fn get_hours<Z: TimeZone + ?Sized>(t: f64, tz: &Z) -> f64 {
    hour_from_time(local_time(t, tz))
}

/// `Date.prototype.getMinutes()`.
#[inline]
#[must_use]
pub fn get_minutes<Z: TimeZone + ?Sized>(t: f64, tz: &Z) -> f64 {
    min_from_time(local_time(t, tz))
}

/// `Date.prototype.getSeconds()`.
#[inline]
#[must_use]
pub fn get_seconds<Z: TimeZone + ?Sized>(t: f64, tz: &Z) -> f64 {
    sec_from_time(local_time(t, tz))
}

/// `Date.prototype.getMilliseconds()`.
#[inline]
#[must_use]
pub fn get_milliseconds<Z: TimeZone + ?Sized>(t: f64, tz: &Z) -> f64 {
    ms_from_time(local_time(t, tz))
}

/// `Date.prototype.getYear()` (Annex B.2.3.1): `YearFromTime(LocalTime(t)) - 1900`.
#[inline]
#[must_use]
pub fn get_year<Z: TimeZone + ?Sized>(t: f64, tz: &Z) -> f64 {
    if !t.is_finite() {
        return f64::NAN;
    }
    norm_zero(year_from_time(local_time(t, tz)) - 1900.0)
}

/// `Date.prototype.getTimezoneOffset()` (ECMA-262 21.4.4.18): `(t - LocalTime(t)) / msPerMinute`.
///
/// Note the ECMA-262 sign convention: positive west of UTC (e.g. `+300` for UTC-05:00),
/// negative east of UTC (e.g. `-330` for UTC+05:30).
#[inline]
#[must_use]
pub fn get_timezone_offset<Z: TimeZone + ?Sized>(t: f64, tz: &Z) -> f64 {
    if !t.is_finite() {
        return f64::NAN;
    }
    norm_zero((t - local_time(t, tz)) / MS_PER_MINUTE)
}
