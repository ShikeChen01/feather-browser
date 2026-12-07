//! `Temporal.Duration`.

use super::iso::{self, IsoDateTime, RoundingMode, Unit};
use super::round::{self, DateDur, Fields, Internal};
use super::*;
use crate::vm::native::Args;

static CONSTRUCTOR: NativeSpec = NativeSpec::constructor("Duration", 0, construct);
static STATICS: &[NativeSpec] = &[
    NativeSpec::function("compare", 2, compare),
    NativeSpec::function("from", 1, from),
];
static PROTOTYPE: &[NativeSpec] = &[
    NativeSpec::function("abs", 0, abs),
    NativeSpec::function("add", 1, add),
    NativeSpec::function("negated", 0, negated),
    NativeSpec::function("round", 1, round_method),
    NativeSpec::function("subtract", 1, subtract),
    NativeSpec::function("toJSON", 0, to_json),
    NativeSpec::function("toLocaleString", 0, to_locale_string),
    NativeSpec::function("toString", 0, to_string),
    NativeSpec::function("total", 1, total),
    NativeSpec::function("valueOf", 0, value_of),
    NativeSpec::function("with", 1, with),
];
static GETTER: NativeSpec = NativeSpec::function("", 0, getter);

const NAMES: [&str; 12] = [
    "years",
    "months",
    "weeks",
    "days",
    "hours",
    "minutes",
    "seconds",
    "milliseconds",
    "microseconds",
    "nanoseconds",
    "sign",
    "blank",
];

pub(super) fn create(cx: &mut Cx<'_>) -> ObjRef {
    let proto = cx.new_object();
    cx.set_intrinsic(Intrinsic::TemporalDurationPrototype, proto);
    let constructor = cx.make_constructor(&CONSTRUCTOR, proto);
    cx.set_intrinsic(Intrinsic::TemporalDuration, constructor);
    cx.define_functions(constructor, STATICS);
    cx.define_functions(proto, PROTOTYPE);
    define_getters(cx, proto, &GETTER, &NAMES);
    define_tag(cx, proto, "Temporal.Duration");
    constructor
}

fn this_fields(cx: &mut Cx<'_>, this: Value, method: &str) -> JsResult<Fields> {
    let o = this_of(cx, this, T_DURATION, &format!("Temporal.Duration.prototype.{method}"))?;
    Ok(read_duration(cx, o))
}

fn construct(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    if !args.is_construct() {
        return Err(cx.type_error("Temporal.Duration must be called with new"));
    }
    let mut f = [0.0; 10];
    for (k, v) in f.iter_mut().enumerate() {
        let a = args.get(cx, k);
        if !a.is_undefined() {
            *v = to_integer_if_integral(cx, a)?;
        }
    }
    create_duration(cx, &f, Some(args.new_target))
}

fn getter(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let index = args.captured(cx, 0).as_int().unwrap_or(0) as usize;
    let name = NAMES.get(index).copied().unwrap_or("");
    let f = this_fields(cx, this, name)?;
    Ok(match index {
        0..=9 => Value::number(f[index]),
        10 => Value::int(round::sign(&f)),
        _ => Value::boolean(round::sign(&f) == 0),
    })
}

fn from(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let f = to_duration(cx, args.get(cx, 0))?;
    create_duration(cx, &f, None)
}

fn with(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let mut f = this_fields(cx, this, "with")?;
    let like = args.get(cx, 0);
    let Some(o) = like.as_object() else {
        return Err(cx.type_error("argument must be an object"));
    };
    let partial = to_partial_duration(cx, o)?;
    for k in 0..10 {
        if let Some(v) = partial[k] {
            f[k] = v;
        }
    }
    create_duration(cx, &f, None)
}

fn negated(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let mut f = this_fields(cx, this, "negated")?;
    negate_fields(&mut f);
    create_duration(cx, &f, None)
}

fn abs(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let mut f = this_fields(cx, this, "abs")?;
    for v in f.iter_mut() {
        *v = v.abs();
    }
    create_duration(cx, &f, None)
}

fn add_durations(cx: &mut Cx<'_>, this: Value, args: Args, subtract: bool) -> JsResult<Value> {
    let f1 = this_fields(cx, this, if subtract { "subtract" } else { "add" })?;
    let mut f2 = to_duration(cx, args.get(cx, 0))?;
    if subtract {
        negate_fields(&mut f2);
    }
    let largest = round::default_largest_unit(&f1).larger(round::default_largest_unit(&f2));
    if largest.is_calendar() {
        return Err(cx.range_error("cannot add durations with years, months or weeks without relativeTo"));
    }
    let d1 = round::to_internal_24h(&f1);
    let d2 = round::to_internal_24h(&f2);
    let sum = round::combine(DateDur::default(), d1.time + d2.time).or_range(cx, "duration out of range")?;
    let out = round::from_internal(&sum, largest).or_range(cx, "duration out of range")?;
    create_duration(cx, &out, None)
}

fn add(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    add_durations(cx, this, args, false)
}

fn subtract(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    add_durations(cx, this, args, true)
}

/// The fields of the relative start of a plain relativeTo: the duration
/// added to midnight of `date` (part of round and total).
fn plain_target(
    cx: &mut Cx<'_>,
    cal: Calendar,
    f: &Fields,
    date: iso::IsoDate,
) -> JsResult<(IsoDateTime, IsoDateTime)> {
    let internal = round::to_internal_24h(f);
    let (days, time) = iso::add_time(iso::MIDNIGHT, internal.time);
    let date_d = round::date_dur(internal.date.y, internal.date.m, internal.date.w, days)
        .or_range(cx, "duration out of range")?;
    let target = round::date_add(cal, date, date_d, true).or_range(cx, "date out of range")?;
    Ok((
        IsoDateTime {
            date,
            time: iso::MIDNIGHT,
        },
        IsoDateTime { date: target, time },
    ))
}

fn round_method(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let f = this_fields(cx, this, "round")?;
    let round_to = args.get(cx, 0);
    if round_to.is_undefined() {
        return Err(cx.type_error("round requires an options argument"));
    }
    let o = if let Some(s) = round_to.as_string() {
        let o = cx.new_object_with_proto(Value::NULL);
        let key = cx.key("smallestUnit");
        cx.create_data_property_or_throw(o, key, Value::string(s))?;
        cx.root(Value::object(o));
        Some(o)
    } else {
        options_object(cx, round_to)?
    };
    let largest_opt = unit_option(cx, o, "largestUnit")?;
    let relative = relative_to_option(cx, o)?;
    let increment = rounding_increment_option(cx, o)?;
    let mode = rounding_mode_option(cx, o, RoundingMode::HalfExpand)?;
    let smallest_opt = unit_option(cx, o, "smallestUnit")?;
    validate_unit(cx, smallest_opt, UnitGroup::DateTime, &[])?;
    let smallest_present = smallest_opt != UnitOpt::Unset;
    let smallest = match smallest_opt {
        UnitOpt::Unit(u) => u,
        _ => Unit::Nanosecond,
    };
    let existing_largest = round::default_largest_unit(&f);
    let default_largest = existing_largest.larger(smallest);
    let largest_present = largest_opt != UnitOpt::Unset;
    validate_unit(cx, largest_opt, UnitGroup::DateTime, &[UnitOpt::Auto])?;
    let largest = match largest_opt {
        UnitOpt::Unit(u) => u,
        _ => default_largest,
    };
    if !smallest_present && !largest_present {
        return Err(cx.range_error("one of smallestUnit or largestUnit is required"));
    }
    if largest.larger(smallest) != largest {
        return Err(cx.range_error("largestUnit must not be smaller than smallestUnit"));
    }
    if let Some(max) = smallest.max_increment() {
        validate_increment(cx, increment, max as i64, false)?;
    }
    if increment > 1 && largest != smallest && smallest.is_date() {
        return Err(cx.range_error("roundingIncrement of a date unit requires largestUnit to be the same"));
    }
    match relative {
        RelativeTo::Zoned(ns, tz, cal) => {
            let internal = round::to_internal(&f);
            let target = round::add_zoned(cal, ns, &tz, &internal, true).or_range(cx, "out of range")?;
            let r = round::difference_zoned_with_rounding(cal, ns, target, &tz, largest, increment, smallest, mode)
                .or_range(cx, "out of range")?;
            let result_largest = if largest.is_date() { Unit::Hour } else { largest };
            let out = round::from_internal(&r, result_largest).or_range(cx, "duration out of range")?;
            create_duration(cx, &out, None)
        }
        RelativeTo::Plain(date, cal) => {
            let (start, target) = plain_target(cx, cal, &f, date)?;
            let r = round::difference_plain_with_rounding(cal, start, target, largest, increment, smallest, mode)
                .or_range(cx, "out of range")?;
            let out = round::from_internal(&r, largest).or_range(cx, "duration out of range")?;
            create_duration(cx, &out, None)
        }
        RelativeTo::None => {
            if existing_largest.is_calendar() || largest.is_calendar() {
                return Err(cx.range_error("relativeTo is required to round years, months or weeks"));
            }
            let internal = round::to_internal_24h(&f);
            let r = if smallest == Unit::Day {
                let days = iso::round_to_increment(internal.time, iso::NS_PER_DAY * i128::from(increment), mode)
                    / iso::NS_PER_DAY;
                let dd = round::date_dur(0, 0, 0, days as i64).or_range(cx, "duration out of range")?;
                Internal { date: dd, time: 0 }
            } else {
                let t = round::round_time_duration(internal.time, i128::from(increment), smallest, mode)
                    .or_range(cx, "duration out of range")?;
                Internal {
                    date: DateDur::default(),
                    time: t,
                }
            };
            let out = round::from_internal(&r, largest).or_range(cx, "duration out of range")?;
            create_duration(cx, &out, None)
        }
    }
}

fn total(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let f = this_fields(cx, this, "total")?;
    let total_of = args.get(cx, 0);
    if total_of.is_undefined() {
        return Err(cx.type_error("total requires an options argument"));
    }
    let o = if let Some(s) = total_of.as_string() {
        let o = cx.new_object_with_proto(Value::NULL);
        let key = cx.key("unit");
        cx.create_data_property_or_throw(o, key, Value::string(s))?;
        cx.root(Value::object(o));
        Some(o)
    } else {
        options_object(cx, total_of)?
    };
    let relative = relative_to_option(cx, o)?;
    let unit = match unit_option(cx, o, "unit")? {
        UnitOpt::Unit(u) => u,
        UnitOpt::Unset => return Err(cx.range_error("unit is required")),
        UnitOpt::Auto => return Err(cx.range_error("unit must not be auto")),
    };
    let result = match relative {
        RelativeTo::Zoned(ns, tz, cal) => {
            let internal = round::to_internal(&f);
            let target = round::add_zoned(cal, ns, &tz, &internal, true).or_range(cx, "out of range")?;
            round::difference_zoned_with_total(cal, ns, target, &tz, unit).or_range(cx, "out of range")?
        }
        RelativeTo::Plain(date, cal) => {
            let (start, target) = plain_target(cx, cal, &f, date)?;
            round::difference_plain_with_total(cal, start, target, unit).or_range(cx, "out of range")?
        }
        RelativeTo::None => {
            let largest = round::default_largest_unit(&f);
            if largest.is_calendar() || unit.is_calendar() {
                return Err(cx.range_error("relativeTo is required for years, months or weeks"));
            }
            let internal = round::to_internal_24h(&f);
            round::total_time(internal.time, unit)
        }
    };
    Ok(Value::number(result))
}

fn compare(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let one = to_duration(cx, args.get(cx, 0))?;
    let two = to_duration(cx, args.get(cx, 1))?;
    let o = options_object(cx, args.get(cx, 2))?;
    let relative = relative_to_option(cx, o)?;
    if one == two {
        return Ok(Value::int(0));
    }
    let l1 = round::default_largest_unit(&one);
    let l2 = round::default_largest_unit(&two);
    let d1 = round::to_internal(&one);
    let d2 = round::to_internal(&two);
    if let RelativeTo::Zoned(ns, tz, cal) = &relative
        && (l1.is_date() || l2.is_date())
    {
        let a = round::add_zoned(*cal, *ns, tz, &d1, true).or_range(cx, "out of range")?;
        let b = round::add_zoned(*cal, *ns, tz, &d2, true).or_range(cx, "out of range")?;
        return Ok(Value::int(iso::sign(a - b)));
    }
    let (days1, days2) = if l1.is_calendar() || l2.is_calendar() {
        let RelativeTo::Plain(date, cal) = relative else {
            return Err(cx.range_error("relativeTo is required to compare years, months or weeks"));
        };
        (
            round::date_duration_days(cal, d1.date, date).or_range(cx, "out of range")?,
            round::date_duration_days(cal, d2.date, date).or_range(cx, "out of range")?,
        )
    } else {
        (one[3] as i64, two[3] as i64)
    };
    let t1 = d1.time + i128::from(days1) * iso::NS_PER_DAY;
    let t2 = d2.time + i128::from(days2) * iso::NS_PER_DAY;
    if t1.abs() > iso::MAX_TIME_DURATION || t2.abs() > iso::MAX_TIME_DURATION {
        return Err(cx.range_error("duration out of range"));
    }
    Ok(Value::int(iso::sign(t1 - t2)))
}

fn number_text(x: f64) -> String {
    format!("{:.0}", x.abs())
}

/// TemporalDurationToString.
pub(crate) fn duration_string(f: &Fields, precision: iso::Precision) -> String {
    let sign = round::sign(f);
    let mut date = String::new();
    for (k, unit) in [(0, 'Y'), (1, 'M'), (2, 'W'), (3, 'D')] {
        if f[k] != 0.0 {
            date.push_str(&number_text(f[k]));
            date.push(unit);
        }
    }
    let mut time = String::new();
    if f[4] != 0.0 {
        time.push_str(&number_text(f[4]));
        time.push('H');
    }
    if f[5] != 0.0 {
        time.push_str(&number_text(f[5]));
        time.push('M');
    }
    let zero_minutes_and_higher = f[..6].iter().all(|&v| v == 0.0);
    let seconds_ns = (f[6] as i128) * 1_000_000_000
        + (f[7] as i128) * 1_000_000
        + (f[8] as i128) * 1000
        + (f[9] as i128);
    if seconds_ns != 0 || zero_minutes_and_higher || precision.is_some() {
        let a = seconds_ns.abs();
        time.push_str(&(a / 1_000_000_000).to_string());
        time.push_str(&iso::fractional_seconds((a % 1_000_000_000) as u32, precision));
        time.push('S');
    }
    let mut out = String::new();
    if sign < 0 {
        out.push('-');
    }
    out.push('P');
    out.push_str(&date);
    if !time.is_empty() {
        out.push('T');
        out.push_str(&time);
    }
    out
}

fn to_string(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let f = this_fields(cx, this, "toString")?;
    let o = options_object(cx, args.get(cx, 0))?;
    let digits = fractional_digits_option(cx, o)?;
    let mode = rounding_mode_option(cx, o, RoundingMode::Trunc)?;
    let smallest = unit_option(cx, o, "smallestUnit")?;
    validate_unit(cx, smallest, UnitGroup::Time, &[])?;
    if matches!(smallest, UnitOpt::Unit(Unit::Hour) | UnitOpt::Unit(Unit::Minute)) {
        return Err(cx.range_error("smallestUnit must be seconds or smaller"));
    }
    let p = seconds_precision(smallest, digits);
    if p.unit == Unit::Nanosecond && p.increment == 1 {
        let text = duration_string(&f, p.precision);
        return Ok(cx.string(&text));
    }
    let largest = round::default_largest_unit(&f);
    let internal = round::to_internal(&f);
    let t = round::round_time_duration(internal.time, p.increment, p.unit, mode).or_range(cx, "duration out of range")?;
    let rounded = round::combine(internal.date, t).or_range(cx, "duration out of range")?;
    let out = round::from_internal(&rounded, largest.larger(Unit::Second)).or_range(cx, "duration out of range")?;
    let text = duration_string(&out, p.precision);
    Ok(cx.string(&text))
}

fn to_json(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let f = this_fields(cx, this, "toJSON")?;
    let text = duration_string(&f, None);
    Ok(cx.string(&text))
}

fn to_locale_string(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    this_fields(cx, this, "toLocaleString")?;
    let locales = args.get(cx, 0);
    let options = args.get(cx, 1);
    crate::builtins::intl::duration_format::duration_to_locale_string(cx, this, locales, options)
}

fn value_of(cx: &mut Cx<'_>, _this: Value, _args: Args) -> JsResult<Value> {
    Err(value_of_error(cx, "Duration"))
}
