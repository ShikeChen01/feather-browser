//! The arithmetic of Temporal that needs no script: ISO 8601 calendar
//! dates, wall-clock times, epoch nanoseconds, units and rounding.
//!
//! Dates are proleptic Gregorian with astronomical years. Epoch
//! nanoseconds and time durations are `i128`; every value here stays far
//! inside its range because the callers check the Temporal limits first.

/// Nanoseconds in a (24-hour) day.
pub(crate) const NS_PER_DAY: i128 = 86_400_000_000_000;
/// The largest magnitude of an instant (8.64 × 10^21 ns).
pub(crate) const NS_MAX_INSTANT: i128 = 8_640_000_000_000_000_000_000;
/// The largest magnitude of a time duration: 2^53 seconds, exclusive.
pub(crate) const MAX_TIME_DURATION: i128 = 9_007_199_254_740_992 * 1_000_000_000 - 1;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct IsoDate {
    pub year: i64,
    pub month: u8,
    pub day: u8,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(crate) struct Time {
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
    pub millisecond: u16,
    pub microsecond: u16,
    pub nanosecond: u16,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct IsoDateTime {
    pub date: IsoDate,
    pub time: Time,
}

pub(crate) const MIDNIGHT: Time = Time {
    hour: 0,
    minute: 0,
    second: 0,
    millisecond: 0,
    microsecond: 0,
    nanosecond: 0,
};

pub(crate) const NOON: Time = Time {
    hour: 12,
    minute: 0,
    second: 0,
    millisecond: 0,
    microsecond: 0,
    nanosecond: 0,
};

pub(crate) fn is_leap(year: i64) -> bool {
    year.rem_euclid(4) == 0 && (year.rem_euclid(100) != 0 || year.rem_euclid(400) == 0)
}

pub(crate) fn days_in_month(year: i64, month: u8) -> u8 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if is_leap(year) {
                29
            } else {
                28
            }
        }
        _ => 0,
    }
}

pub(crate) fn days_in_year(year: i64) -> u16 {
    if is_leap(year) { 366 } else { 365 }
}

/// Days from 1970-01-01 to `year-month-day` (`month` 1..=12; `day` may
/// be outside the month: it counts on from the first). `year` must be
/// within ±10^12.
pub(crate) fn epoch_days(year: i64, month: i64, day: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468 + (day - 1)
}

/// The date `days` days after 1970-01-01.
pub(crate) fn date_from_epoch_days(days: i64) -> IsoDate {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    IsoDate {
        year: if m <= 2 { y + 1 } else { y },
        month: m as u8,
        day: d as u8,
    }
}

/// BalanceISOYearMonth.
pub(crate) fn balance_year_month(year: i64, month: i64) -> (i64, i64) {
    let m0 = month - 1;
    (year + m0.div_euclid(12), m0.rem_euclid(12) + 1)
}

/// Inputs this far out are certainly outside the Temporal limits; the
/// arithmetic refuses them instead of overflowing.
const SANE: i64 = 1_000_000_000_000;

/// BalanceISODate: `None` when the date is absurdly far out (callers
/// treat that like a date outside the limits).
pub(crate) fn balance_date(year: i64, month: i64, day: i64) -> Option<IsoDate> {
    if year.abs() > SANE || month.abs() > SANE || day.abs() > SANE * 400 {
        return None;
    }
    let (y, m) = balance_year_month(year, month);
    if y.abs() > SANE {
        return None;
    }
    Some(date_from_epoch_days(epoch_days(y, m, day)))
}

pub(crate) fn date_epoch_days(date: IsoDate) -> i64 {
    epoch_days(date.year, i64::from(date.month), i64::from(date.day))
}

pub(crate) fn is_valid_date(year: f64, month: f64, day: f64) -> bool {
    if !(1.0..=12.0).contains(&month) || day < 1.0 || !year.is_finite() {
        return false;
    }
    let y = if year.abs() > 1e15 { 0 } else { year as i64 };
    day <= f64::from(days_in_month(y, month as u8))
}

pub(crate) fn is_valid_time(h: f64, m: f64, s: f64, ms: f64, us: f64, ns: f64) -> bool {
    (0.0..=23.0).contains(&h)
        && (0.0..=59.0).contains(&m)
        && (0.0..=59.0).contains(&s)
        && (0.0..=999.0).contains(&ms)
        && (0.0..=999.0).contains(&us)
        && (0.0..=999.0).contains(&ns)
}

/// Monday 1 ... Sunday 7.
pub(crate) fn day_of_week(date: IsoDate) -> u8 {
    // 1970-01-01 was a Thursday.
    ((date_epoch_days(date) + 3).rem_euclid(7) + 1) as u8
}

pub(crate) fn day_of_year(date: IsoDate) -> u16 {
    (date_epoch_days(date) - epoch_days(date.year, 1, 1) + 1) as u16
}

/// ISO 8601 week number and week-numbering year.
pub(crate) fn week_of_year(date: IsoDate) -> (u8, i64) {
    let doy = i64::from(day_of_year(date));
    let dow = i64::from(day_of_week(date));
    let week = (doy - dow + 10).div_euclid(7);
    if week < 1 {
        let prev = date.year - 1;
        let dec31 = IsoDate {
            year: prev,
            month: 12,
            day: 31,
        };
        return week_of_year(dec31);
    }
    let weeks_in_year = |y: i64| {
        let jan1 = day_of_week(IsoDate {
            year: y,
            month: 1,
            day: 1,
        });
        if jan1 == 4 || (jan1 == 3 && is_leap(y)) {
            53
        } else {
            52
        }
    };
    if week > weeks_in_year(date.year) {
        return (1, date.year + 1);
    }
    (week as u8, date.year)
}

pub(crate) fn compare_date(a: IsoDate, b: IsoDate) -> i32 {
    let ka = (a.year, a.month, a.day);
    let kb = (b.year, b.month, b.day);
    match ka.cmp(&kb) {
        std::cmp::Ordering::Less => -1,
        std::cmp::Ordering::Equal => 0,
        std::cmp::Ordering::Greater => 1,
    }
}

pub(crate) fn time_ns(t: Time) -> i128 {
    ((((i128::from(t.hour) * 60 + i128::from(t.minute)) * 60 + i128::from(t.second)) * 1000
        + i128::from(t.millisecond))
        * 1000
        + i128::from(t.microsecond))
        * 1000
        + i128::from(t.nanosecond)
}

pub(crate) fn compare_time(a: Time, b: Time) -> i32 {
    sign(time_ns(a) - time_ns(b))
}

pub(crate) fn compare_date_time(a: IsoDateTime, b: IsoDateTime) -> i32 {
    match compare_date(a.date, b.date) {
        0 => compare_time(a.time, b.time),
        c => c,
    }
}

pub(crate) fn sign(x: i128) -> i32 {
    match x.cmp(&0) {
        std::cmp::Ordering::Less => -1,
        std::cmp::Ordering::Equal => 0,
        std::cmp::Ordering::Greater => 1,
    }
}

/// A time of day from nanoseconds since midnight (any value): the days
/// carried and the time.
pub(crate) fn balance_time_ns(ns: i128) -> (i64, Time) {
    let days = ns.div_euclid(NS_PER_DAY);
    let rest = ns.rem_euclid(NS_PER_DAY);
    let t = Time {
        hour: (rest / 3_600_000_000_000) as u8,
        minute: (rest / 60_000_000_000 % 60) as u8,
        second: (rest / 1_000_000_000 % 60) as u8,
        millisecond: (rest / 1_000_000 % 1000) as u16,
        microsecond: (rest / 1000 % 1000) as u16,
        nanosecond: (rest % 1000) as u16,
    };
    (days as i64, t)
}

/// AddTime: the time `ns` nanoseconds after `t`, with the days carried.
pub(crate) fn add_time(t: Time, ns: i128) -> (i64, Time) {
    balance_time_ns(time_ns(t) + ns)
}

/// GetUTCEpochNanoseconds.
pub(crate) fn utc_epoch_ns(dt: IsoDateTime) -> i128 {
    i128::from(date_epoch_days(dt.date)) * NS_PER_DAY + time_ns(dt.time)
}

/// The date and time (in UTC) of an epoch nanosecond count.
pub(crate) fn date_time_from_epoch_ns(ns: i128) -> IsoDateTime {
    let days = ns.div_euclid(NS_PER_DAY);
    let (_, time) = balance_time_ns(ns.rem_euclid(NS_PER_DAY));
    IsoDateTime {
        date: date_from_epoch_days(days as i64),
        time,
    }
}

/// BalanceISODateTime with a nanosecond adjustment.
pub(crate) fn add_ns_to_date_time(dt: IsoDateTime, ns: i128) -> Option<IsoDateTime> {
    let (days, time) = add_time(dt.time, ns);
    let date = balance_date(dt.date.year, i64::from(dt.date.month), i64::from(dt.date.day) + days)?;
    Some(IsoDateTime { date, time })
}

pub(crate) fn is_valid_epoch_ns(ns: i128) -> bool {
    ns.abs() <= NS_MAX_INSTANT
}

/// ISODateTimeWithinLimits.
pub(crate) fn date_time_within_limits(dt: IsoDateTime) -> bool {
    if dt.date.year.abs() > 300_000 {
        return false;
    }
    let ns = utc_epoch_ns(dt);
    ns > -NS_MAX_INSTANT - NS_PER_DAY && ns < NS_MAX_INSTANT + NS_PER_DAY
}

/// ISODateWithinLimits (the date at noon).
pub(crate) fn date_within_limits(date: IsoDate) -> bool {
    date_time_within_limits(IsoDateTime { date, time: NOON })
}

/// ISOYearMonthWithinLimits.
pub(crate) fn year_month_within_limits(year: i64, month: u8) -> bool {
    if !(-271_821..=275_760).contains(&year) {
        return false;
    }
    !(year == -271_821 && month < 4 || year == 275_760 && month > 9)
}

/// CheckISODaysRange: false when the date is more than 10^8 days from
/// the epoch.
pub(crate) fn days_in_range(date: IsoDate) -> bool {
    date.year.abs() < 300_000 && date_epoch_days(date).abs() <= 100_000_000
}

// ----- units -----

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub(crate) enum Unit {
    Year = 0,
    Month,
    Week,
    Day,
    Hour,
    Minute,
    Second,
    Millisecond,
    Microsecond,
    Nanosecond,
}

pub(crate) const UNITS: [Unit; 10] = [
    Unit::Year,
    Unit::Month,
    Unit::Week,
    Unit::Day,
    Unit::Hour,
    Unit::Minute,
    Unit::Second,
    Unit::Millisecond,
    Unit::Microsecond,
    Unit::Nanosecond,
];

impl Unit {
    pub(crate) fn from_name(name: &str) -> Option<Unit> {
        Some(match name {
            "year" | "years" => Unit::Year,
            "month" | "months" => Unit::Month,
            "week" | "weeks" => Unit::Week,
            "day" | "days" => Unit::Day,
            "hour" | "hours" => Unit::Hour,
            "minute" | "minutes" => Unit::Minute,
            "second" | "seconds" => Unit::Second,
            "millisecond" | "milliseconds" => Unit::Millisecond,
            "microsecond" | "microseconds" => Unit::Microsecond,
            "nanosecond" | "nanoseconds" => Unit::Nanosecond,
            _ => return None,
        })
    }

    /// Nanoseconds in one of the unit (a day is 24 hours); 0 for the
    /// calendar units.
    pub(crate) fn ns(self) -> i128 {
        match self {
            Unit::Day => NS_PER_DAY,
            Unit::Hour => 3_600_000_000_000,
            Unit::Minute => 60_000_000_000,
            Unit::Second => 1_000_000_000,
            Unit::Millisecond => 1_000_000,
            Unit::Microsecond => 1000,
            Unit::Nanosecond => 1,
            _ => 0,
        }
    }

    /// Year, month or week.
    pub(crate) fn is_calendar(self) -> bool {
        matches!(self, Unit::Year | Unit::Month | Unit::Week)
    }

    /// TemporalUnitCategory is date.
    pub(crate) fn is_date(self) -> bool {
        self <= Unit::Day
    }

    pub(crate) fn larger(self, other: Unit) -> Unit {
        self.min(other)
    }

    /// MaximumTemporalDurationRoundingIncrement (`None`: unset).
    pub(crate) fn max_increment(self) -> Option<i128> {
        match self {
            Unit::Year | Unit::Month | Unit::Week | Unit::Day => None,
            Unit::Hour => Some(24),
            Unit::Minute | Unit::Second => Some(60),
            _ => Some(1000),
        }
    }
}

// ----- rounding -----

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum RoundingMode {
    Ceil,
    Floor,
    Expand,
    Trunc,
    HalfCeil,
    HalfFloor,
    HalfExpand,
    HalfTrunc,
    HalfEven,
}

impl RoundingMode {
    pub(crate) fn from_name(name: &str) -> Option<RoundingMode> {
        Some(match name {
            "ceil" => RoundingMode::Ceil,
            "floor" => RoundingMode::Floor,
            "expand" => RoundingMode::Expand,
            "trunc" => RoundingMode::Trunc,
            "halfCeil" => RoundingMode::HalfCeil,
            "halfFloor" => RoundingMode::HalfFloor,
            "halfExpand" => RoundingMode::HalfExpand,
            "halfTrunc" => RoundingMode::HalfTrunc,
            "halfEven" => RoundingMode::HalfEven,
            _ => return None,
        })
    }

    /// NegateRoundingMode.
    pub(crate) fn negate(self) -> RoundingMode {
        match self {
            RoundingMode::Ceil => RoundingMode::Floor,
            RoundingMode::Floor => RoundingMode::Ceil,
            RoundingMode::HalfCeil => RoundingMode::HalfFloor,
            RoundingMode::HalfFloor => RoundingMode::HalfCeil,
            other => other,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Unsigned {
    Zero,
    Infinity,
    HalfZero,
    HalfInfinity,
    HalfEven,
}

fn unsigned_mode(mode: RoundingMode, negative: bool) -> Unsigned {
    use RoundingMode::*;
    match (mode, negative) {
        (Ceil, false) | (Floor, true) | (Expand, _) => Unsigned::Infinity,
        (Ceil, true) | (Floor, false) | (Trunc, _) => Unsigned::Zero,
        (HalfCeil, false) | (HalfFloor, true) | (HalfExpand, _) => Unsigned::HalfInfinity,
        (HalfCeil, true) | (HalfFloor, false) | (HalfTrunc, _) => Unsigned::HalfZero,
        (HalfEven, _) => Unsigned::HalfEven,
    }
}

/// ApplyUnsignedRoundingMode on `r1 + num/den` (0 ≤ num < den, or num =
/// den): whether the result is `r1 + 1` rather than `r1`.
pub(crate) fn rounds_up(r1: i128, num: i128, den: i128, mode: RoundingMode, negative: bool) -> bool {
    if num == 0 {
        return false;
    }
    if num >= den {
        return true;
    }
    let twice = num * 2;
    match unsigned_mode(mode, negative) {
        Unsigned::Zero => false,
        Unsigned::Infinity => true,
        Unsigned::HalfZero => twice > den,
        Unsigned::HalfInfinity => twice >= den,
        Unsigned::HalfEven => twice > den || (twice == den && r1 % 2 != 0),
    }
}

/// RoundNumberToIncrement on an integer.
pub(crate) fn round_to_increment(x: i128, increment: i128, mode: RoundingMode) -> i128 {
    if increment <= 0 {
        return x;
    }
    let negative = x < 0;
    let ax = x.abs();
    let r1 = ax / increment;
    let rem = ax % increment;
    let q = if rounds_up(r1, rem, increment, mode, negative) {
        r1 + 1
    } else {
        r1
    };
    let result = q * increment;
    if negative { -result } else { result }
}

/// RoundNumberToIncrementAsIfPositive.
pub(crate) fn round_to_increment_as_if_positive(x: i128, increment: i128, mode: RoundingMode) -> i128 {
    if increment <= 0 {
        return x;
    }
    let r1 = x.div_euclid(increment);
    let rem = x.rem_euclid(increment);
    let q = if rounds_up(r1, rem, increment, mode, false) {
        r1 + 1
    } else {
        r1
    };
    q * increment
}

/// RoundTime: `t` rounded to `increment` of `unit` (day through
/// nanosecond): the days carried and the time.
pub(crate) fn round_time(t: Time, increment: i128, unit: Unit, mode: RoundingMode) -> (i64, Time) {
    let h = i128::from(t.hour);
    let mi = i128::from(t.minute);
    let s = i128::from(t.second);
    let ms = i128::from(t.millisecond);
    let us = i128::from(t.microsecond);
    let ns = i128::from(t.nanosecond);
    let quantity = match unit {
        Unit::Day | Unit::Hour => time_ns(t),
        Unit::Minute => (((mi * 60 + s) * 1000 + ms) * 1000 + us) * 1000 + ns,
        Unit::Second => ((s * 1000 + ms) * 1000 + us) * 1000 + ns,
        Unit::Millisecond => (ms * 1000 + us) * 1000 + ns,
        Unit::Microsecond => us * 1000 + ns,
        _ => ns,
    };
    let len = unit.ns().max(1);
    let result = round_to_increment(quantity, increment * len, mode) / len;
    let total = match unit {
        Unit::Day => result * NS_PER_DAY,
        Unit::Hour => result * 3_600_000_000_000,
        Unit::Minute => h * 3_600_000_000_000 + result * 60_000_000_000,
        Unit::Second => (h * 60 + mi) * 60_000_000_000 + result * 1_000_000_000,
        Unit::Millisecond => ((h * 60 + mi) * 60 + s) * 1_000_000_000 + result * 1_000_000,
        Unit::Microsecond => {
            (((h * 60 + mi) * 60 + s) * 1000 + ms) * 1_000_000 + result * 1000
        }
        _ => time_ns(Time { nanosecond: 0, ..t }) + result,
    };
    balance_time_ns(total)
}

// ----- formatting -----

/// PadISOYear.
pub(crate) fn pad_year(year: i64) -> String {
    if (0..=9999).contains(&year) {
        format!("{year:04}")
    } else {
        let sign = if year < 0 { '-' } else { '+' };
        format!("{sign}{:06}", year.abs())
    }
}

/// Precision of seconds in a string: `None` is "auto"; `Some(-1)` is
/// minutes only.
pub(crate) type Precision = Option<i8>;

pub(crate) const MINUTE_PRECISION: Precision = Some(-1);

/// FormatFractionalSeconds.
pub(crate) fn fractional_seconds(sub_ns: u32, precision: Precision) -> String {
    match precision {
        None => {
            if sub_ns == 0 {
                return String::new();
            }
            let digits = format!("{sub_ns:09}");
            format!(".{}", digits.trim_end_matches('0'))
        }
        Some(p) if p <= 0 => String::new(),
        Some(p) => {
            let digits = format!("{sub_ns:09}");
            format!(".{}", &digits[..(p as usize).min(9)])
        }
    }
}

/// FormatTimeString.
pub(crate) fn time_string(t: Time, precision: Precision) -> String {
    if precision == MINUTE_PRECISION {
        return format!("{:02}:{:02}", t.hour, t.minute);
    }
    let sub = u32::from(t.millisecond) * 1_000_000
        + u32::from(t.microsecond) * 1000
        + u32::from(t.nanosecond);
    format!(
        "{:02}:{:02}:{:02}{}",
        t.hour,
        t.minute,
        t.second,
        fractional_seconds(sub, precision)
    )
}

pub(crate) fn date_string(d: IsoDate) -> String {
    format!("{}-{:02}-{:02}", pad_year(d.year), d.month, d.day)
}

/// FormatUTCOffsetNanoseconds ("+05:30", "-04:56:02").
pub(crate) fn offset_string(offset_ns: i128) -> String {
    let sign = if offset_ns < 0 { '-' } else { '+' };
    let a = offset_ns.abs();
    let hours = a / 3_600_000_000_000;
    let minutes = a / 60_000_000_000 % 60;
    let seconds = a / 1_000_000_000 % 60;
    let sub = (a % 1_000_000_000) as u32;
    if seconds == 0 && sub == 0 {
        format!("{sign}{hours:02}:{minutes:02}")
    } else {
        format!(
            "{sign}{hours:02}:{minutes:02}:{seconds:02}{}",
            fractional_seconds(sub, None)
        )
    }
}

/// FormatDateTimeUTCOffsetRounded (to the minute).
pub(crate) fn offset_string_rounded(offset_ns: i128) -> String {
    let rounded = round_to_increment(offset_ns, 60_000_000_000, RoundingMode::HalfExpand);
    offset_string(rounded)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn epoch_days_round_trip() {
        for days in [-1_000_000i64, -719_468, -1, 0, 1, 11_016, 100_000_000, -100_000_001] {
            let d = date_from_epoch_days(days);
            assert_eq!(date_epoch_days(d), days);
        }
        assert_eq!(epoch_days(1970, 1, 1), 0);
        assert_eq!(epoch_days(2000, 3, 1), 11_017);
        assert_eq!(day_of_week(IsoDate { year: 2024, month: 1, day: 1 }), 1);
        assert_eq!(week_of_year(IsoDate { year: 2021, month: 1, day: 3 }), (53, 2020));
        assert_eq!(week_of_year(IsoDate { year: 2024, month: 12, day: 30 }), (1, 2025));
    }

    #[test]
    fn rounding_modes() {
        assert_eq!(round_to_increment(15, 10, RoundingMode::HalfEven), 20);
        assert_eq!(round_to_increment(25, 10, RoundingMode::HalfEven), 20);
        assert_eq!(round_to_increment(-15, 10, RoundingMode::HalfCeil), -10);
        assert_eq!(round_to_increment(-15, 10, RoundingMode::Floor), -20);
        assert_eq!(round_to_increment_as_if_positive(-15, 10, RoundingMode::Trunc), -20);
    }
}
