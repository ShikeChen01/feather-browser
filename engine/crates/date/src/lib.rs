//! Feather engine: the date and time algorithms of JavaScript `Date`
//! (ECMA-262, clause 21.4 and Annex B.2.3): time values, calendar arithmetic,
//! setters, parsing, and formatting.
//!
//! Pure functions on `f64` time values (milliseconds since the Unix epoch;
//! `f64::NAN` represents an invalid date). Local time comes from the caller
//! via the [`TimeZone`] trait, so this crate never queries the OS clock or
//! system time zone.

#![forbid(unsafe_code)]

mod format;
mod ops;
mod parse;
mod setters;

use std::fmt;

pub use format::{
    to_date_string, to_gmt_string, to_iso_string, to_json, to_string, to_string_with_name,
    to_time_string, to_time_string_with_name, to_utc_string,
};
pub use ops::{
    HOURS_PER_DAY, MAX_TIME_VALUE, MINUTES_PER_HOUR, MS_PER_DAY, MS_PER_HOUR, MS_PER_MINUTE,
    MS_PER_SECOND, SECONDS_PER_MINUTE, date_from_time, date_local, date_utc, day, day_from_year,
    day_within_year, days_in_year, get_date, get_day, get_full_year, get_hours, get_milliseconds,
    get_minutes, get_month, get_seconds, get_timezone_offset, get_utc_date, get_utc_day,
    get_utc_full_year, get_utc_hours, get_utc_milliseconds, get_utc_minutes, get_utc_month,
    get_utc_seconds, get_year, hour_from_time, in_leap_year, local_time, make_date, make_day,
    make_full_year, make_time, min_from_time, month_from_time, ms_from_time, sec_from_time,
    time_clip, time_from_year, time_within_day, to_integer_or_infinity, utc, week_day,
    year_from_time,
};
pub use parse::parse_date;
pub use setters::{
    set_date, set_full_year, set_hours, set_milliseconds, set_minutes, set_month, set_seconds,
    set_time, set_utc_date, set_utc_full_year, set_utc_hours, set_utc_milliseconds,
    set_utc_minutes, set_utc_month, set_utc_seconds, set_year,
};

/// Error returned by fallible Date operations such as [`to_iso_string`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DateError {
    /// Time value is `NaN`, non-finite, or outside `[-8.64e15, +8.64e15]` (`RangeError` in JS).
    InvalidTimeValue,
}

impl fmt::Display for DateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidTimeValue => f.write_str("Invalid time value"),
        }
    }
}

impl std::error::Error for DateError {}

/// Caller-supplied time-zone offset oracle.
///
/// **Sign convention:** offsets are `local_ms - utc_ms` in milliseconds
/// (positive east of UTC, negative west of UTC). For example:
/// - `UTC` -> `0.0`
/// - `Asia/Kolkata` (`UTC+05:30`) -> `+19_800_000.0`
/// - `America/New_York` EST (`UTC-05:00`) -> `-18_000_000.0`
/// - `Australia/Lord_Howe` standard (`UTC+10:30`) -> `+37_800_000.0`
pub trait TimeZone {
    /// Signed offset from UTC in milliseconds (`local - utc`) at UTC instant `utc_ms`.
    fn offset_for_utc(&self, utc_ms: f64) -> f64;

    /// Signed offset from UTC in milliseconds (`local - utc`) for a local wall-clock
    /// time `local_ms`, so `utc_ms = local_ms - offset_for_local(local_ms)`.
    ///
    /// The default implementation derives the local offset from [`Self::offset_for_utc`]
    /// using ECMA-262's `"compatible"` disambiguation rule:
    /// - **Repeated local times** (fall-back DST transition): picks the **earlier**
    ///   UTC instant (pre-transition offset).
    /// - **Skipped local times** (spring-forward DST gap): applies the **pre-transition**
    ///   offset, advancing the clock forward across the gap.
    ///
    /// Callers with direct local-time lookup tables may override this method.
    fn offset_for_local(&self, local_ms: f64) -> f64 {
        derive_offset_for_local(local_ms, |u| self.offset_for_utc(u))
    }

    /// Optional display name for `toString()` / `toTimeString()` (e.g. `"Eastern Standard Time"`).
    fn name_for_utc(&self, _utc_ms: f64) -> Option<String> {
        None
    }
}

/// Derive the ECMA-262 `"compatible"` local-to-UTC offset from any UTC-to-offset function.
pub fn derive_offset_for_local<F: Fn(f64) -> f64>(local_ms: f64, offset_for_utc: F) -> f64 {
    if !local_ms.is_finite() {
        return f64::NAN;
    }
    // Initial estimate within at most one transition delta of the true UTC instant.
    let est_off = offset_for_utc(local_ms);
    if !est_off.is_finite() {
        return f64::NAN;
    }
    let u_est = local_ms - est_off;

    // Probe a window around `u_est` to detect any DST transition (standard ±3h window;
    // widens to ±24h if neither endpoint matches and offsets still differ at `u_est`).
    for &half_window in &[3.0 * MS_PER_HOUR, 24.0 * MS_PER_HOUR] {
        let off_before = offset_for_utc(u_est - half_window);
        let off_after = offset_for_utc(u_est + half_window);

        if off_before == off_after {
            let off_mid = offset_for_utc(local_ms - off_before);
            if off_mid == off_before {
                return off_before;
            }
            // Rare: a very short transition occurred strictly inside the window.
            let u_mid = local_ms - off_mid;
            if offset_for_utc(u_mid) == off_mid {
                return off_mid;
            }
            continue;
        }

        let u1 = local_ms - off_before;
        let u2 = local_ms - off_after;
        let match_before = offset_for_utc(u1) == off_before;
        let match_after = offset_for_utc(u2) == off_after;

        match (match_before, match_after) {
            // Unambiguous before transition, OR repeated local time (pick earlier = pre-transition),
            // OR skipped local time gap (apply pre-transition offset per ECMA-262).
            (true, _) | (false, false) => return off_before,
            // Unambiguous after transition.
            (false, true) => return off_after,
        }
    }

    offset_for_utc(u_est)
}

/// Zero-offset UTC time zone.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct UtcTimeZone;

impl TimeZone for UtcTimeZone {
    #[inline]
    fn offset_for_utc(&self, _utc_ms: f64) -> f64 {
        0.0
    }

    #[inline]
    fn offset_for_local(&self, _local_ms: f64) -> f64 {
        0.0
    }

    fn name_for_utc(&self, _utc_ms: f64) -> Option<String> {
        Some("Coordinated Universal Time".to_string())
    }
}

/// Fixed-offset time zone implementation (no DST transitions), useful for tests
/// and constant-offset zones such as UTC+05:30 (`Asia/Kolkata`).
#[derive(Clone, Debug, PartialEq)]
pub struct FixedOffsetTimeZone {
    offset_ms: f64,
    name: Option<String>,
}

impl FixedOffsetTimeZone {
    /// Construct from a signed offset in milliseconds (`local - utc`).
    #[must_use]
    pub fn from_offset_ms(offset_ms: f64, name: Option<String>) -> Self {
        Self { offset_ms, name }
    }

    /// Construct from signed offset in minutes (`local - utc`), e.g. `+330` for UTC+05:30.
    #[must_use]
    pub fn from_offset_minutes(offset_minutes: i32, name: Option<String>) -> Self {
        Self {
            offset_ms: f64::from(offset_minutes) * MS_PER_MINUTE,
            name,
        }
    }

    /// The fixed offset in milliseconds (`local - utc`).
    #[inline]
    #[must_use]
    pub fn offset_ms(&self) -> f64 {
        self.offset_ms
    }
}

impl TimeZone for FixedOffsetTimeZone {
    #[inline]
    fn offset_for_utc(&self, _utc_ms: f64) -> f64 {
        self.offset_ms
    }

    #[inline]
    fn offset_for_local(&self, _local_ms: f64) -> f64 {
        self.offset_ms
    }

    fn name_for_utc(&self, _utc_ms: f64) -> Option<String> {
        self.name.clone()
    }
}

/// Closure-backed [`TimeZone`] adapter.
///
/// Takes a UTC-offset closure (and optional local-offset / display-name closures).
pub struct FnTimeZone<FUtc, FLocal, FName> {
    utc_fn: FUtc,
    local_fn: FLocal,
    name_fn: FName,
}

impl<FUtc> FnTimeZone<FUtc, fn(f64) -> f64, fn(f64) -> Option<String>>
where
    FUtc: Fn(f64) -> f64,
{
    /// Create a [`TimeZone`] from a single `offset_for_utc` closure; local offsets
    /// are derived automatically via [`derive_offset_for_local`].
    pub fn from_utc_fn(utc_fn: FUtc) -> UtcOnlyTimeZone<FUtc> {
        UtcOnlyTimeZone { utc_fn }
    }
}

impl<FUtc, FLocal, FName> FnTimeZone<FUtc, FLocal, FName>
where
    FUtc: Fn(f64) -> f64,
    FLocal: Fn(f64) -> f64,
    FName: Fn(f64) -> Option<String>,
{
    /// Create a [`TimeZone`] from explicit `offset_for_utc`, `offset_for_local`, and `name_for_utc` closures.
    pub fn new(utc_fn: FUtc, local_fn: FLocal, name_fn: FName) -> Self {
        Self {
            utc_fn,
            local_fn,
            name_fn,
        }
    }
}

impl<FUtc, FLocal, FName> TimeZone for FnTimeZone<FUtc, FLocal, FName>
where
    FUtc: Fn(f64) -> f64,
    FLocal: Fn(f64) -> f64,
    FName: Fn(f64) -> Option<String>,
{
    #[inline]
    fn offset_for_utc(&self, utc_ms: f64) -> f64 {
        (self.utc_fn)(utc_ms)
    }

    #[inline]
    fn offset_for_local(&self, local_ms: f64) -> f64 {
        (self.local_fn)(local_ms)
    }

    #[inline]
    fn name_for_utc(&self, utc_ms: f64) -> Option<String> {
        (self.name_fn)(utc_ms)
    }
}

/// Single-closure [`TimeZone`] whose `offset_for_local` uses the ECMA-262 default derivation.
pub struct UtcOnlyTimeZone<FUtc> {
    utc_fn: FUtc,
}

impl<FUtc: Fn(f64) -> f64> UtcOnlyTimeZone<FUtc> {
    /// Wrap a UTC-to-offset closure as a [`TimeZone`].
    #[inline]
    pub fn new(utc_fn: FUtc) -> Self {
        Self { utc_fn }
    }
}

impl<FUtc: Fn(f64) -> f64> TimeZone for UtcOnlyTimeZone<FUtc> {
    #[inline]
    fn offset_for_utc(&self, utc_ms: f64) -> f64 {
        (self.utc_fn)(utc_ms)
    }
}
