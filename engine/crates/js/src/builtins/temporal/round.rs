//! Duration records and calendar arithmetic: adding durations to dates,
//! differences between dates and date-times, and the rounding of relative
//! durations (RoundRelativeDuration and its nudges). `Err(())` is a
//! `RangeError`.

use super::calendar::{self, Calendar};
use super::iso::{
    self, IsoDate, IsoDateTime, MAX_TIME_DURATION, NS_PER_DAY, RoundingMode, UNITS, Unit,
};
use super::zone::{self, Disambiguation};

/// The ten fields of a `Temporal.Duration`: years, months, weeks, days,
/// hours, minutes, seconds, milliseconds, microseconds, nanoseconds.
pub(crate) type Fields = [f64; 10];

/// A date duration record (years, months, weeks, days).
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub(crate) struct DateDur {
    pub y: i64,
    pub m: i64,
    pub w: i64,
    pub d: i64,
}

/// An internal duration record: a date duration and a time duration in
/// nanoseconds.
#[derive(Clone, Copy, Default, Debug)]
pub(crate) struct Internal {
    pub date: DateDur,
    pub time: i128,
}

const UNIT_NS: [i128; 10] = [
    0,
    0,
    0,
    NS_PER_DAY,
    3_600_000_000_000,
    60_000_000_000,
    1_000_000_000,
    1_000_000,
    1000,
    1,
];

const TWO_32: f64 = 4_294_967_296.0;

/// IsValidDuration.
pub(crate) fn is_valid(f: &Fields) -> bool {
    let mut sign = 0.0f64;
    for &v in f {
        if !v.is_finite() {
            return false;
        }
        if v != 0.0 {
            let s = v.signum();
            if sign != 0.0 && s != sign {
                return false;
            }
            sign = s;
        }
    }
    if f[0].abs() >= TWO_32 || f[1].abs() >= TWO_32 || f[2].abs() >= TWO_32 {
        return false;
    }
    let mut total: i128 = 0;
    for k in 3..10 {
        if f[k].abs() > 1e30 {
            return false;
        }
        let Some(part) = (f[k] as i128).checked_mul(UNIT_NS[k]) else {
            return false;
        };
        let Some(sum) = total.checked_add(part) else {
            return false;
        };
        total = sum;
    }
    total.abs() <= MAX_TIME_DURATION
}

/// DurationSign.
pub(crate) fn sign(f: &Fields) -> i32 {
    for &v in f {
        if v < 0.0 {
            return -1;
        }
        if v > 0.0 {
            return 1;
        }
    }
    0
}

/// DefaultTemporalLargestUnit.
pub(crate) fn default_largest_unit(f: &Fields) -> Unit {
    for (k, &v) in f.iter().enumerate() {
        if v != 0.0 {
            return UNITS[k];
        }
    }
    Unit::Nanosecond
}

fn time_part(f: &Fields) -> i128 {
    let mut total: i128 = 0;
    for k in 4..10 {
        total += (f[k] as i128) * UNIT_NS[k];
    }
    total
}

/// ToInternalDurationRecord (of a valid duration).
pub(crate) fn to_internal(f: &Fields) -> Internal {
    Internal {
        date: DateDur {
            y: f[0] as i64,
            m: f[1] as i64,
            w: f[2] as i64,
            d: f[3] as i64,
        },
        time: time_part(f),
    }
}

/// ToInternalDurationRecordWith24HourDays.
pub(crate) fn to_internal_24h(f: &Fields) -> Internal {
    Internal {
        date: DateDur {
            y: f[0] as i64,
            m: f[1] as i64,
            w: f[2] as i64,
            d: 0,
        },
        time: time_part(f) + (f[3] as i128) * NS_PER_DAY,
    }
}

/// Whether CreateDateDurationRecord accepts the record.
pub(crate) fn date_dur_valid(d: DateDur) -> bool {
    let f = [
        d.y as f64, d.m as f64, d.w as f64, d.d as f64, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0,
    ];
    is_valid(&f)
}

/// CreateDateDurationRecord.
pub(crate) fn date_dur(y: i64, m: i64, w: i64, d: i64) -> Result<DateDur, ()> {
    let r = DateDur { y, m, w, d };
    if date_dur_valid(r) { Ok(r) } else { Err(()) }
}

pub(crate) fn date_dur_sign(d: DateDur) -> i32 {
    for v in [d.y, d.m, d.w, d.d] {
        if v != 0 {
            return v.signum() as i32;
        }
    }
    0
}

/// InternalDurationSign.
pub(crate) fn internal_sign(d: &Internal) -> i32 {
    match date_dur_sign(d.date) {
        0 => iso::sign(d.time),
        s => s,
    }
}

/// CombineDateAndTimeDuration (with the checks of CreateDateDurationRecord).
pub(crate) fn combine(date: DateDur, time: i128) -> Result<Internal, ()> {
    if time.abs() > MAX_TIME_DURATION {
        return Err(());
    }
    Ok(Internal { date, time })
}

/// TemporalDurationFromInternal.
pub(crate) fn from_internal(d: &Internal, largest: Unit) -> Result<Fields, ()> {
    let s: i128 = if d.time < 0 { -1 } else { 1 };
    let mut ns = d.time.abs();
    let (mut days, mut hours, mut minutes, mut seconds, mut ms, mut us) = (0i128, 0, 0, 0, 0, 0);
    match largest {
        Unit::Year | Unit::Month | Unit::Week | Unit::Day => {
            us = ns / 1000;
            ns %= 1000;
            ms = us / 1000;
            us %= 1000;
            seconds = ms / 1000;
            ms %= 1000;
            minutes = seconds / 60;
            seconds %= 60;
            hours = minutes / 60;
            minutes %= 60;
            days = hours / 24;
            hours %= 24;
        }
        Unit::Hour => {
            us = ns / 1000;
            ns %= 1000;
            ms = us / 1000;
            us %= 1000;
            seconds = ms / 1000;
            ms %= 1000;
            minutes = seconds / 60;
            seconds %= 60;
            hours = minutes / 60;
            minutes %= 60;
        }
        Unit::Minute => {
            us = ns / 1000;
            ns %= 1000;
            ms = us / 1000;
            us %= 1000;
            seconds = ms / 1000;
            ms %= 1000;
            minutes = seconds / 60;
            seconds %= 60;
        }
        Unit::Second => {
            us = ns / 1000;
            ns %= 1000;
            ms = us / 1000;
            us %= 1000;
            seconds = ms / 1000;
            ms %= 1000;
        }
        Unit::Millisecond => {
            us = ns / 1000;
            ns %= 1000;
            ms = us / 1000;
            us %= 1000;
        }
        Unit::Microsecond => {
            us = ns / 1000;
            ns %= 1000;
        }
        Unit::Nanosecond => {}
    }
    let f = |v: i128| {
        let x = (v * s) as f64;
        if x == 0.0 { 0.0 } else { x }
    };
    let out = [
        d.date.y as f64,
        d.date.m as f64,
        d.date.w as f64,
        (i128::from(d.date.d) + days * s) as f64,
        f(hours),
        f(minutes),
        f(seconds),
        f(ms),
        f(us),
        f(ns),
    ];
    if is_valid(&out) { Ok(out) } else { Err(()) }
}

// ----- the ISO 8601 calendar -----

/// RegulateISODate with integer inputs.
pub(crate) fn regulate_date(year: i64, month: i64, day: i64, constrain: bool) -> Result<IsoDate, ()> {
    if constrain {
        let m = month.clamp(1, 12) as u8;
        let d = day.clamp(1, i64::from(iso::days_in_month(year, m))) as u8;
        return Ok(IsoDate {
            year,
            month: m,
            day: d,
        });
    }
    if !(1..=12).contains(&month) || day < 1 || day > i64::from(iso::days_in_month(year, month as u8)) {
        return Err(());
    }
    Ok(IsoDate {
        year,
        month: month as u8,
        day: day as u8,
    })
}

/// CalendarDateAdd (ISO 8601).
pub(crate) fn iso_date_add(date: IsoDate, d: DateDur, constrain: bool) -> Result<IsoDate, ()> {
    let y = date.year.checked_add(d.y).ok_or(())?;
    let m = i64::from(date.month).checked_add(d.m).ok_or(())?;
    let (y, m) = iso::balance_year_month(y, m);
    if y.abs() > 1_000_000 {
        return Err(());
    }
    let regulated = regulate_date(y, m, i64::from(date.day), constrain)?;
    let days = d.d.checked_add(d.w.checked_mul(7).ok_or(())?).ok_or(())?;
    let result = iso::balance_date(
        regulated.year,
        i64::from(regulated.month),
        i64::from(regulated.day).checked_add(days).ok_or(())?,
    )
    .ok_or(())?;
    if !iso::date_within_limits(result) {
        return Err(());
    }
    Ok(result)
}

/// CalendarDateAdd.
pub(crate) fn date_add(cal: Calendar, date: IsoDate, d: DateDur, constrain: bool) -> Result<IsoDate, ()> {
    calendar::date_add(cal, date, d, constrain)
}

fn surpasses(sign: i64, y1: i64, m1: i64, d1: i64, two: IsoDate) -> bool {
    if y1 != two.year {
        return sign * (y1 - two.year) > 0;
    }
    if m1 != i64::from(two.month) {
        return sign * (m1 - i64::from(two.month)) > 0;
    }
    if d1 != i64::from(two.day) {
        return sign * (d1 - i64::from(two.day)) > 0;
    }
    false
}

/// CalendarDateUntil (ISO 8601).
pub(crate) fn iso_date_until(one: IsoDate, two: IsoDate, largest: Unit) -> DateDur {
    let sign = -i64::from(iso::compare_date(one, two));
    if sign == 0 {
        return DateDur::default();
    }
    let mut years = 0i64;
    let mut months = 0i64;
    if largest == Unit::Year || largest == Unit::Month {
        let mut candidate_years = two.year - one.year;
        if candidate_years != 0 {
            candidate_years -= sign;
        }
        let mut guard = 0;
        while !surpasses(
            sign,
            one.year + candidate_years,
            i64::from(one.month),
            i64::from(one.day),
            two,
        ) && guard < 8
        {
            years = candidate_years;
            candidate_years += sign;
            guard += 1;
        }
        let mut candidate_months = sign;
        let (mut iy, mut im) = iso::balance_year_month(one.year + years, i64::from(one.month) + candidate_months);
        let mut guard = 0;
        while !surpasses(sign, iy, im, i64::from(one.day), two) && guard < 30 {
            months = candidate_months;
            candidate_months += sign;
            let b = iso::balance_year_month(iy, im + sign);
            iy = b.0;
            im = b.1;
            guard += 1;
        }
        if largest == Unit::Month {
            months += years * 12;
            years = 0;
        }
    }
    let (iy, im) = iso::balance_year_month(one.year + years, i64::from(one.month) + months);
    let constrained = regulate_date(iy, im, i64::from(one.day), true).unwrap_or(one);
    let mut days = iso::date_epoch_days(two) - iso::date_epoch_days(constrained);
    let mut weeks = 0;
    if largest == Unit::Week {
        weeks = days / 7;
        days %= 7;
    }
    DateDur {
        y: years,
        m: months,
        w: weeks,
        d: days,
    }
}

/// CalendarDateUntil.
pub(crate) fn date_until(cal: Calendar, one: IsoDate, two: IsoDate, largest: Unit) -> DateDur {
    calendar::date_until(cal, one, two, largest)
}

/// DifferenceTime: `t2 - t1` in nanoseconds.
pub(crate) fn difference_time(t1: iso::Time, t2: iso::Time) -> i128 {
    iso::time_ns(t2) - iso::time_ns(t1)
}

/// DifferenceISODateTime.
pub(crate) fn difference_date_time(cal: Calendar, a: IsoDateTime, b: IsoDateTime, largest: Unit) -> Result<Internal, ()> {
    let mut time = difference_time(a.time, b.time);
    let time_sign = iso::sign(time);
    let date_sign = iso::compare_date(a.date, b.date);
    let mut adjusted = b.date;
    if time_sign == date_sign && time_sign != 0 {
        adjusted = iso::balance_date(
            adjusted.year,
            i64::from(adjusted.month),
            i64::from(adjusted.day) + i64::from(time_sign),
        )
        .ok_or(())?;
        time -= i128::from(time_sign) * NS_PER_DAY;
    }
    let date_largest = Unit::Day.larger(largest);
    let mut diff = date_until(cal, a.date, adjusted, date_largest);
    if largest != date_largest {
        time += i128::from(diff.d) * NS_PER_DAY;
        diff.d = 0;
    }
    combine(date_dur(diff.y, diff.m, diff.w, diff.d)?, time)
}

/// DifferenceZonedDateTime.
pub(crate) fn difference_zoned(cal: Calendar, ns1: i128, ns2: i128, tz: &str, largest: Unit) -> Result<Internal, ()> {
    if ns1 == ns2 {
        return Ok(Internal::default());
    }
    let start = zone::date_time_for(tz, ns1);
    let end = zone::date_time_for(tz, ns2);
    if iso::compare_date(start.date, end.date) == 0 {
        return combine(DateDur::default(), ns2 - ns1);
    }
    let sign: i32 = if ns2 - ns1 < 0 { -1 } else { 1 };
    let max_correction = if sign == 1 { 2 } else { 1 };
    let mut correction = 0;
    let time = difference_time(start.time, end.time);
    if iso::sign(time) == -sign {
        correction += 1;
    }
    let mut found: Option<(IsoDateTime, i128)> = None;
    while correction <= max_correction {
        let date = iso::balance_date(
            end.date.year,
            i64::from(end.date.month),
            i64::from(end.date.day) - i64::from(correction * sign),
        )
        .ok_or(())?;
        let dt = IsoDateTime {
            date,
            time: start.time,
        };
        let ins = zone::epoch_ns_for(tz, dt, Disambiguation::Compatible)?;
        let remaining = ns2 - ins;
        if sign != -iso::sign(remaining) {
            found = Some((dt, remaining));
            break;
        }
        correction += 1;
    }
    let (dt, remaining) = found.ok_or(())?;
    let date_largest = largest.larger(Unit::Day);
    let diff = date_until(cal, start.date, dt.date, date_largest);
    combine(date_dur(diff.y, diff.m, diff.w, diff.d)?, remaining)
}

/// The epoch nanoseconds of a wall-clock time: in UTC without a zone.
fn epoch_of(tz: Option<&str>, dt: IsoDateTime) -> Result<i128, ()> {
    match tz {
        None => Ok(iso::utc_epoch_ns(dt)),
        Some(id) => zone::epoch_ns_for(id, dt, Disambiguation::Compatible),
    }
}

/// RoundTimeDurationToIncrement.
pub(crate) fn round_time_to_increment(d: i128, increment: i128, mode: RoundingMode) -> Result<i128, ()> {
    let r = iso::round_to_increment(d, increment, mode);
    if r.abs() > MAX_TIME_DURATION { Err(()) } else { Ok(r) }
}

/// RoundTimeDuration.
pub(crate) fn round_time_duration(d: i128, increment: i128, unit: Unit, mode: RoundingMode) -> Result<i128, ()> {
    round_time_to_increment(d, unit.ns() * increment, mode)
}

/// `n / d` as the nearest double (ties to even), computed exactly.
pub(crate) fn ratio(n: i128, d: i128) -> f64 {
    if d == 0 {
        return f64::NAN;
    }
    if n == 0 {
        return 0.0;
    }
    let negative = (n < 0) != (d < 0);
    let (n, d) = (n.unsigned_abs(), d.unsigned_abs());
    let q = n / d;
    let mut r = n % d;
    // `m` collects 55 significant bits of the quotient; `exp` is the
    // power of two of its lowest bit.
    let mut m: u128;
    let mut exp: i32;
    let mut sticky = false;
    if q != 0 {
        let bits = 128 - q.leading_zeros() as i32;
        if bits >= 55 {
            let shift = bits - 55;
            m = q >> shift;
            sticky = q & ((1u128 << shift) - 1) != 0;
            exp = shift;
        } else {
            m = q;
            exp = 0;
        }
    } else {
        m = 0;
        exp = 0;
    }
    while m < (1u128 << 54) {
        // One more bit of the fraction (r < d, so 2r fits).
        let doubled = r << 1;
        let bit = doubled >= d || r >= (1u128 << 127);
        r = if bit { doubled.wrapping_sub(d) } else { doubled };
        m = (m << 1) | u128::from(bit);
        exp -= 1;
        if exp < -1100 {
            break;
        }
    }
    sticky |= r != 0;
    let mut mant = m >> 2;
    let guard = m & 2 != 0;
    let low = m & 1 != 0 || sticky;
    if guard && (low || mant & 1 == 1) {
        mant += 1;
    }
    let value = (mant as f64) * 2f64.powi(exp + 2);
    if negative { -value } else { value }
}

/// TotalTimeDuration.
pub(crate) fn total_time(d: i128, unit: Unit) -> f64 {
    ratio(d, unit.ns())
}

struct Nudge {
    duration: Internal,
    epoch_ns: i128,
    expanded: bool,
}

#[allow(clippy::too_many_arguments)]
fn nudge_to_calendar_unit(
    cal: Calendar,
    sign: i64,
    d: &Internal,
    dest: i128,
    dt: IsoDateTime,
    zoned: Option<(&str, i128)>,
    increment: i64,
    unit: Unit,
    mode: RoundingMode,
) -> Result<(Nudge, f64), ()> {
    let tz = zoned.map(|z| z.0);
    let inc = increment;
    let trunc = |v: i64| (v / inc) * inc;
    let r1 = match unit {
        Unit::Year => trunc(d.date.y),
        Unit::Month => trunc(d.date.m),
        Unit::Week => {
            let ym = date_dur(d.date.y, d.date.m, 0, 0)?;
            let weeks_start = date_add(cal, dt.date, ym, true)?;
            let weeks_end = iso::balance_date(
                weeks_start.year,
                i64::from(weeks_start.month),
                i64::from(weeks_start.day) + d.date.d,
            )
            .ok_or(())?;
            let until = date_until(cal, weeks_start, weeks_end, Unit::Week);
            trunc(d.date.w + until.w)
        }
        _ => trunc(d.date.d),
    };
    let dur_for = |r: i64| -> Result<DateDur, ()> {
        match unit {
            Unit::Year => date_dur(r, 0, 0, 0),
            Unit::Month => date_dur(d.date.y, r, 0, 0),
            Unit::Week => date_dur(d.date.y, d.date.m, r, 0),
            _ => date_dur(d.date.y, d.date.m, d.date.w, r),
        }
    };
    let epoch_for = |dd: DateDur| -> Result<i128, ()> {
        // No calendar units at all: the origin itself, which a wall-clock
        // time can not tell apart from its repetition (issue 3148).
        if let Some((_, origin)) = zoned
            && date_dur_sign(dd) == 0
        {
            return Ok(origin);
        }
        let date = date_add(cal, dt.date, dd, true)?;
        epoch_of(tz, IsoDateTime { date, time: dt.time })
    };
    let mut r1 = r1;
    let mut start_d = dur_for(r1)?;
    let mut end_d = dur_for(r1 + inc * sign)?;
    let mut start_ns = epoch_for(start_d)?;
    let mut end_ns = epoch_for(end_d)?;
    // A window that ends before the destination (the end of a month that
    // is shorter than the start's day, issue 3168): the next one.
    let past = |end: i128| if sign == 1 { dest > end } else { dest < end };
    if past(end_ns) {
        r1 += inc * sign;
        start_d = end_d;
        start_ns = end_ns;
        end_d = dur_for(r1 + inc * sign)?;
        end_ns = epoch_for(end_d)?;
    }
    if sign == 1 && (start_ns > dest || dest > end_ns) || sign == -1 && (end_ns > dest || dest > start_ns) {
        return Err(());
    }
    if end_ns == start_ns {
        return Err(());
    }
    let num = (dest - start_ns).abs();
    let den = (end_ns - start_ns).abs();
    let inc128 = i128::from(inc);
    // total = r1 + sign * inc * num / den
    let total = match (i128::from(r1).checked_mul(den), inc128.checked_mul(num)) {
        (Some(a), Some(b)) => ratio(a + i128::from(sign) * b, den),
        _ => r1 as f64 + (sign as f64) * (inc as f64) * (num as f64) / (den as f64),
    };
    let up = if num == den {
        true
    } else {
        // |total| between |r1| and |r2|: the fraction num/den of the step.
        iso::rounds_up(i128::from(r1.abs() / inc.max(1)), num, den, mode, sign < 0)
    };
    let nudge = if up {
        Nudge {
            duration: combine(end_d, 0)?,
            epoch_ns: end_ns,
            expanded: true,
        }
    } else {
        Nudge {
            duration: combine(start_d, 0)?,
            epoch_ns: start_ns,
            expanded: false,
        }
    };
    Ok((nudge, total))
}

#[allow(clippy::too_many_arguments)]
fn nudge_to_zoned_time(
    cal: Calendar,
    sign: i64,
    d: &Internal,
    dt: IsoDateTime,
    tz: &str,
    increment: i64,
    unit: Unit,
    mode: RoundingMode,
) -> Result<Nudge, ()> {
    let start = date_add(cal, dt.date, d.date, true)?;
    let end_date = iso::balance_date(start.year, i64::from(start.month), i64::from(start.day) + sign).ok_or(())?;
    let start_ns = zone::epoch_ns_for(tz, IsoDateTime { date: start, time: dt.time }, Disambiguation::Compatible)?;
    let end_ns = zone::epoch_ns_for(tz, IsoDateTime { date: end_date, time: dt.time }, Disambiguation::Compatible)?;
    let day_span = end_ns - start_ns;
    if iso::sign(day_span) != sign as i32 {
        return Err(());
    }
    let step = unit.ns() * i128::from(increment);
    let mut rounded = round_time_to_increment(d.time, step, mode)?;
    let beyond = rounded - day_span;
    let (expanded, day_delta, epoch_ns) = if iso::sign(beyond) != -(sign as i32) {
        rounded = round_time_to_increment(beyond, step, mode)?;
        (true, sign, end_ns + rounded)
    } else {
        (false, 0, start_ns + rounded)
    };
    let date = date_dur(d.date.y, d.date.m, d.date.w, d.date.d + day_delta)?;
    Ok(Nudge {
        duration: combine(date, rounded)?,
        epoch_ns,
        expanded,
    })
}

fn nudge_to_day_or_time(
    d: &Internal,
    dest: i128,
    largest: Unit,
    increment: i64,
    smallest: Unit,
    mode: RoundingMode,
) -> Result<Nudge, ()> {
    let time = d.time + i128::from(d.date.d) * NS_PER_DAY;
    if time.abs() > MAX_TIME_DURATION {
        return Err(());
    }
    let rounded = round_time_to_increment(time, smallest.ns() * i128::from(increment), mode)?;
    let diff = rounded - time;
    let whole_days = time / NS_PER_DAY;
    let rounded_whole_days = rounded / NS_PER_DAY;
    let delta = rounded_whole_days - whole_days;
    let expanded = delta != 0 && iso::sign(delta) == iso::sign(time);
    let epoch_ns = dest + diff;
    let (days, remainder) = if largest.is_date() {
        (rounded_whole_days, rounded - rounded_whole_days * NS_PER_DAY)
    } else {
        (0, rounded)
    };
    let date = date_dur(d.date.y, d.date.m, d.date.w, days as i64)?;
    Ok(Nudge {
        duration: combine(date, remainder)?,
        epoch_ns,
        expanded,
    })
}

#[allow(clippy::too_many_arguments)]
fn bubble(
    cal: Calendar,
    sign: i64,
    mut d: Internal,
    nudged: i128,
    dt: IsoDateTime,
    tz: Option<&str>,
    largest: Unit,
    smallest: Unit,
) -> Result<Internal, ()> {
    if smallest == largest {
        return Ok(d);
    }
    let largest_index = largest as usize;
    let mut index = smallest as usize;
    while index > largest_index {
        index -= 1;
        let unit = UNITS[index];
        if unit == Unit::Week && largest != Unit::Week {
            continue;
        }
        let end_d = match unit {
            Unit::Year => date_dur(d.date.y + sign, 0, 0, 0)?,
            Unit::Month => date_dur(d.date.y, d.date.m + sign, 0, 0)?,
            Unit::Week => date_dur(d.date.y, d.date.m, d.date.w + sign, 0)?,
            _ => continue,
        };
        let end = date_add(cal, dt.date, end_d, true)?;
        let end_ns = epoch_of(tz, IsoDateTime { date: end, time: dt.time })?;
        let beyond = nudged - end_ns;
        if iso::sign(beyond) != -(sign as i32) {
            d = combine(end_d, 0)?;
        } else {
            break;
        }
    }
    Ok(d)
}

/// RoundRelativeDuration.
#[allow(clippy::too_many_arguments)]
pub(crate) fn round_relative(
    cal: Calendar,
    d: Internal,
    dest: i128,
    dt: IsoDateTime,
    zoned: Option<(&str, i128)>,
    largest: Unit,
    increment: i64,
    smallest: Unit,
    mode: RoundingMode,
) -> Result<Internal, ()> {
    let tz = zoned.map(|z| z.0);
    let irregular = smallest.is_calendar() || tz.is_some() && smallest == Unit::Day;
    let sign: i64 = if internal_sign(&d) < 0 { -1 } else { 1 };
    let nudge = if irregular {
        nudge_to_calendar_unit(cal, sign, &d, dest, dt, zoned, increment, smallest, mode)?.0
    } else if let Some(id) = tz {
        nudge_to_zoned_time(cal, sign, &d, dt, id, increment, smallest, mode)?
    } else {
        nudge_to_day_or_time(&d, dest, largest, increment, smallest, mode)?
    };
    let mut result = nudge.duration;
    if nudge.expanded && smallest != Unit::Week {
        let start_unit = smallest.larger(Unit::Day);
        result = bubble(cal, sign, result, nudge.epoch_ns, dt, tz, largest, start_unit)?;
    }
    Ok(result)
}

/// TotalRelativeDuration.
pub(crate) fn total_relative(
    cal: Calendar,
    d: Internal,
    dest: i128,
    dt: IsoDateTime,
    zoned: Option<(&str, i128)>,
    unit: Unit,
) -> Result<f64, ()> {
    let tz = zoned.map(|z| z.0);
    if unit.is_calendar() || tz.is_some() && unit == Unit::Day {
        let sign = if internal_sign(&d) < 0 { -1 } else { 1 };
        let (_, total) = nudge_to_calendar_unit(cal, sign, &d, dest, dt, zoned, 1, unit, RoundingMode::Trunc)?;
        return Ok(total);
    }
    let time = d.time + i128::from(d.date.d) * NS_PER_DAY;
    Ok(total_time(time, unit))
}

/// DifferencePlainDateTimeWithRounding.
#[allow(clippy::too_many_arguments)]
pub(crate) fn difference_plain_with_rounding(
    cal: Calendar,
    a: IsoDateTime,
    b: IsoDateTime,
    largest: Unit,
    increment: i64,
    smallest: Unit,
    mode: RoundingMode,
) -> Result<Internal, ()> {
    if iso::compare_date_time(a, b) == 0 {
        return Ok(Internal::default());
    }
    if !iso::date_time_within_limits(a) || !iso::date_time_within_limits(b) {
        return Err(());
    }
    let diff = difference_date_time(cal, a, b, largest)?;
    if smallest == Unit::Nanosecond && increment == 1 {
        return Ok(diff);
    }
    let dest = iso::utc_epoch_ns(b);
    round_relative(cal, diff, dest, a, None, largest, increment, smallest, mode)
}

/// DifferencePlainDateTimeWithTotal.
pub(crate) fn difference_plain_with_total(cal: Calendar, a: IsoDateTime, b: IsoDateTime, unit: Unit) -> Result<f64, ()> {
    if iso::compare_date_time(a, b) == 0 {
        return Ok(0.0);
    }
    if !iso::date_time_within_limits(a) || !iso::date_time_within_limits(b) {
        return Err(());
    }
    let diff = difference_date_time(cal, a, b, unit)?;
    if unit == Unit::Nanosecond {
        return Ok(diff.time as f64);
    }
    let dest = iso::utc_epoch_ns(b);
    total_relative(cal, diff, dest, a, None, unit)
}

/// DifferenceInstant.
pub(crate) fn difference_instant(
    ns1: i128,
    ns2: i128,
    increment: i64,
    smallest: Unit,
    mode: RoundingMode,
) -> Result<Internal, ()> {
    let t = round_time_duration(ns2 - ns1, i128::from(increment), smallest, mode)?;
    combine(DateDur::default(), t)
}

/// DifferenceZonedDateTimeWithRounding.
#[allow(clippy::too_many_arguments)]
pub(crate) fn difference_zoned_with_rounding(
    cal: Calendar,
    ns1: i128,
    ns2: i128,
    tz: &str,
    largest: Unit,
    increment: i64,
    smallest: Unit,
    mode: RoundingMode,
) -> Result<Internal, ()> {
    if !largest.is_date() {
        return difference_instant(ns1, ns2, increment, smallest, mode);
    }
    let diff = difference_zoned(cal, ns1, ns2, tz, largest)?;
    if smallest == Unit::Nanosecond && increment == 1 {
        return Ok(diff);
    }
    let dt = zone::date_time_for(tz, ns1);
    round_relative(cal, diff, ns2, dt, Some((tz, ns1)), largest, increment, smallest, mode)
}

/// DifferenceZonedDateTimeWithTotal.
pub(crate) fn difference_zoned_with_total(
    cal: Calendar,
    ns1: i128,
    ns2: i128,
    tz: &str,
    unit: Unit,
) -> Result<f64, ()> {
    if !unit.is_date() {
        return Ok(total_time(ns2 - ns1, unit));
    }
    let diff = difference_zoned(cal, ns1, ns2, tz, unit)?;
    let dt = zone::date_time_for(tz, ns1);
    total_relative(cal, diff, ns2, dt, Some((tz, ns1)), unit)
}

/// AddInstant.
pub(crate) fn add_instant(ns: i128, t: i128) -> Result<i128, ()> {
    let r = ns + t;
    if iso::is_valid_epoch_ns(r) { Ok(r) } else { Err(()) }
}

/// AddZonedDateTime.
pub(crate) fn add_zoned(cal: Calendar, ns: i128, tz: &str, d: &Internal, constrain: bool) -> Result<i128, ()> {
    if date_dur_sign(d.date) == 0 {
        return add_instant(ns, d.time);
    }
    let dt = zone::date_time_for(tz, ns);
    let added = date_add(cal, dt.date, d.date, constrain)?;
    let inter = IsoDateTime {
        date: added,
        time: dt.time,
    };
    if !iso::date_time_within_limits(inter) {
        return Err(());
    }
    let ins = zone::epoch_ns_for(tz, inter, Disambiguation::Compatible)?;
    add_instant(ins, d.time)
}

/// DateDurationDays: the days of a date duration relative to a date.
pub(crate) fn date_duration_days(cal: Calendar, d: DateDur, relative: IsoDate) -> Result<i64, ()> {
    let ymw = DateDur { d: 0, ..d };
    if date_dur_sign(ymw) == 0 {
        return Ok(d.d);
    }
    let later = date_add(cal, relative, ymw, true)?;
    Ok(d.d + iso::date_epoch_days(later) - iso::date_epoch_days(relative))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ratio_is_correctly_rounded() {
        assert_eq!(ratio(1, 3), 1.0 / 3.0);
        assert_eq!(ratio(-7, 2), -3.5);
        assert_eq!(ratio(0, 5), 0.0);
        assert_eq!(ratio(8_692_288_669_465_520_513, 1), 8_692_288_669_465_520_513u64 as f64);
        let n: i128 = 8_692_288_669_465_520 * 1_000_000 + 373_761;
        assert_eq!(ratio(n, 1), n as f64);
        assert_eq!(ratio(n, 1000), (n / 1000) as f64);
        assert_eq!(ratio(42, 31), 42.0 / 31.0);
        assert_eq!(ratio(i128::MIN, i128::MIN), 1.0);
        assert_eq!(ratio(1, i128::MAX), 2f64.powi(-127));
    }
}
