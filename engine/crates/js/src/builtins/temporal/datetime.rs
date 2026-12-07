//! `Temporal.PlainDateTime`.

use super::date::{DATE_GETTERS, date_field};
use super::iso::{self, IsoDate, IsoDateTime, RoundingMode, Time, Unit};
use super::round;
use super::time::{TIME_GETTERS, time_field};
use super::*;
use crate::vm::native::Args;

static CONSTRUCTOR: NativeSpec = NativeSpec::constructor("PlainDateTime", 3, construct);
static STATICS: &[NativeSpec] = &[
    NativeSpec::function("compare", 2, compare),
    NativeSpec::function("from", 1, from),
];
static PROTOTYPE: &[NativeSpec] = &[
    NativeSpec::function("add", 1, add),
    NativeSpec::function("equals", 1, equals),
    NativeSpec::function("round", 1, round_method),
    NativeSpec::function("since", 1, since),
    NativeSpec::function("subtract", 1, subtract),
    NativeSpec::function("toJSON", 0, to_json),
    NativeSpec::function("toLocaleString", 0, to_locale_string),
    NativeSpec::function("toPlainDate", 0, to_plain_date),
    NativeSpec::function("toPlainTime", 0, to_plain_time),
    NativeSpec::function("toString", 0, to_string),
    NativeSpec::function("toZonedDateTime", 1, to_zoned_date_time),
    NativeSpec::function("until", 1, until),
    NativeSpec::function("valueOf", 0, value_of),
    NativeSpec::function("with", 1, with),
    NativeSpec::function("withCalendar", 1, with_calendar),
    NativeSpec::function("withPlainTime", 0, with_plain_time),
];
static GETTER: NativeSpec = NativeSpec::function("", 0, getter);

pub(super) fn create(cx: &mut Cx<'_>) -> ObjRef {
    let proto = cx.new_object();
    cx.set_intrinsic(Intrinsic::TemporalPlainDateTimePrototype, proto);
    let constructor = cx.make_constructor(&CONSTRUCTOR, proto);
    cx.set_intrinsic(Intrinsic::TemporalPlainDateTime, constructor);
    cx.define_functions(constructor, STATICS);
    cx.define_functions(proto, PROTOTYPE);
    let mut names: Vec<&str> = DATE_GETTERS.to_vec();
    names.extend_from_slice(&TIME_GETTERS);
    define_getters(cx, proto, &GETTER, &names);
    define_tag(cx, proto, "Temporal.PlainDateTime");
    constructor
}

fn this_dt(cx: &mut Cx<'_>, this: Value, method: &str) -> JsResult<(IsoDateTime, Calendar)> {
    let o = this_of(cx, this, T_DATE_TIME, &format!("Temporal.PlainDateTime.prototype.{method}"))?;
    Ok((read_date_time(cx, o), read_calendar(cx, o)))
}

fn construct(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    if !args.is_construct() {
        return Err(cx.type_error("Temporal.PlainDateTime must be called with new"));
    }
    let y = to_integer_with_truncation(cx, args.get(cx, 0))?;
    let m = to_integer_with_truncation(cx, args.get(cx, 1))?;
    let d = to_integer_with_truncation(cx, args.get(cx, 2))?;
    let mut t = [0.0; 6];
    for (k, v) in t.iter_mut().enumerate() {
        let a = args.get(cx, 3 + k);
        if !a.is_undefined() {
            *v = to_integer_with_truncation(cx, a)?;
        }
    }
    let cal = constructor_calendar(cx, args.get(cx, 9))?;
    if !iso::is_valid_date(y, m, d) || y.abs() > 1e9 {
        return Err(cx.range_error("invalid date"));
    }
    let time = regulate_time(cx, t, false)?;
    let dt = IsoDateTime {
        date: IsoDate {
            year: y as i64,
            month: m as u8,
            day: d as u8,
        },
        time,
    };
    create_date_time(cx, dt, cal, Some(args.new_target))
}

fn getter(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let index = args.captured(cx, 0).as_int().unwrap_or(0) as usize;
    let name = if index < DATE_GETTERS.len() {
        DATE_GETTERS[index]
    } else {
        TIME_GETTERS.get(index - DATE_GETTERS.len()).copied().unwrap_or("")
    };
    let (dt, cal) = this_dt(cx, this, name)?;
    Ok(if index < DATE_GETTERS.len() {
        date_field(cx, dt.date, cal, index)
    } else {
        time_field(dt.time, index - DATE_GETTERS.len())
    })
}

fn from(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let (dt, cal) = to_date_time(cx, args.get(cx, 0), args.get(cx, 1))?;
    create_date_time(cx, dt, cal, None)
}

fn compare(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let (a, _) = to_date_time(cx, args.get(cx, 0), Value::UNDEFINED)?;
    let (b, _) = to_date_time(cx, args.get(cx, 1), Value::UNDEFINED)?;
    Ok(Value::int(iso::compare_date_time(a, b)))
}

fn add_or_subtract(cx: &mut Cx<'_>, this: Value, args: Args, subtract: bool) -> JsResult<Value> {
    let (dt, cal) = this_dt(cx, this, if subtract { "subtract" } else { "add" })?;
    let mut f = to_duration(cx, args.get(cx, 0))?;
    if subtract {
        negate_fields(&mut f);
    }
    let constrain = read_overflow(cx, args.get(cx, 1))?;
    let internal = round::to_internal_24h(&f);
    let (days, time) = iso::add_time(dt.time, internal.time);
    let dd = round::date_dur(internal.date.y, internal.date.m, internal.date.w, days)
        .or_range(cx, "duration out of range")?;
    let date = round::date_add(cal, dt.date, dd, constrain).or_range(cx, "date out of range")?;
    create_date_time(cx, IsoDateTime { date, time }, cal, None)
}

fn add(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    add_or_subtract(cx, this, args, false)
}

fn subtract(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    add_or_subtract(cx, this, args, true)
}

fn difference(cx: &mut Cx<'_>, this: Value, args: Args, since: bool) -> JsResult<Value> {
    let (dt, cal) = this_dt(cx, this, if since { "since" } else { "until" })?;
    let (other, other_cal) = to_date_time(cx, args.get(cx, 0), Value::UNDEFINED)?;
    if cal != other_cal {
        return Err(cx.range_error("calendars do not match"));
    }
    let o = options_object(cx, args.get(cx, 1))?;
    let s = difference_settings(cx, since, o, UnitGroup::DateTime, &[], Unit::Nanosecond, Unit::Day)?;
    let r = round::difference_plain_with_rounding(cal, dt, other, s.largest, s.increment, s.smallest, s.mode)
        .or_range(cx, "out of range")?;
    let mut f = round::from_internal(&r, s.largest).or_range(cx, "duration out of range")?;
    if since {
        negate_fields(&mut f);
    }
    create_duration(cx, &f, None)
}

fn until(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    difference(cx, this, args, false)
}

fn since(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    difference(cx, this, args, true)
}

fn round_method(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let (dt, cal) = this_dt(cx, this, "round")?;
    let (increment, mode, smallest) = instant::round_options(cx, args.get(cx, 0))?;
    validate_unit(cx, smallest, UnitGroup::Time, &[UnitOpt::Unit(Unit::Day)])?;
    let UnitOpt::Unit(unit) = smallest else {
        return Err(cx.range_error("invalid smallestUnit"));
    };
    let (max, inclusive) = if unit == Unit::Day { (1, true) } else { (unit.max_increment().unwrap_or(1), false) };
    validate_increment(cx, increment, max as i64, inclusive)?;
    if unit == Unit::Nanosecond && increment == 1 {
        return create_date_time(cx, dt, cal, None);
    }
    let r = round_date_time(dt, i128::from(increment), unit, mode).or_range(cx, "date-time out of range")?;
    create_date_time(cx, r, cal, None)
}

/// RoundISODateTime.
pub(crate) fn round_date_time(dt: IsoDateTime, increment: i128, unit: Unit, mode: RoundingMode) -> Option<IsoDateTime> {
    let (days, time) = iso::round_time(dt.time, increment, unit, mode);
    let date = iso::balance_date(dt.date.year, i64::from(dt.date.month), i64::from(dt.date.day) + days)?;
    Some(IsoDateTime { date, time })
}

fn equals(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let (dt, cal) = this_dt(cx, this, "equals")?;
    let (other, other_cal) = to_date_time(cx, args.get(cx, 0), Value::UNDEFINED)?;
    Ok(Value::boolean(iso::compare_date_time(dt, other) == 0 && cal == other_cal))
}

fn with(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let (dt, cal) = this_dt(cx, this, "with")?;
    let like = args.get(cx, 0);
    let Some(o) = like.as_object() else {
        return Err(cx.type_error("argument must be an object"));
    };
    reject_temporal_like(cx, o)?;
    let mut fields = date_to_fields(cal, dt.date, FieldsType::Date);
    fields.time = time_as_fields(dt.time);
    let partial = prepare_fields(cx, cal, o, F_DATE | F_TIME, Required::Partial)?;
    let mut merged = merge_fields(cal, &fields, &partial);
    let constrain = read_overflow(cx, args.get(cx, 1))?;
    let r = interpret_date_time_fields(cx, cal, &mut merged, constrain)?;
    create_date_time(cx, r, cal, None)
}

pub(crate) fn time_as_fields(t: Time) -> [Option<f64>; 6] {
    [
        Some(f64::from(t.hour)),
        Some(f64::from(t.minute)),
        Some(f64::from(t.second)),
        Some(f64::from(t.millisecond)),
        Some(f64::from(t.microsecond)),
        Some(f64::from(t.nanosecond)),
    ]
}

fn with_calendar(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let (dt, _) = this_dt(cx, this, "withCalendar")?;
    let c = args.get(cx, 0);
    if c.is_undefined() {
        return Err(cx.type_error("calendar is required"));
    }
    let new_cal = to_calendar_identifier(cx, c)?;
    create_date_time(cx, dt, new_cal, None)
}

fn with_plain_time(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let (dt, cal) = this_dt(cx, this, "withPlainTime")?;
    let time = to_time_or_midnight(cx, args.get(cx, 0))?;
    create_date_time(cx, IsoDateTime { date: dt.date, time }, cal, None)
}

fn to_plain_date(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let (dt, cal) = this_dt(cx, this, "toPlainDate")?;
    create_date(cx, dt.date, cal, None)
}

fn to_plain_time(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let (dt, _) = this_dt(cx, this, "toPlainTime")?;
    create_time(cx, dt.time, None)
}

fn to_zoned_date_time(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let (dt, cal) = this_dt(cx, this, "toZonedDateTime")?;
    let tz = to_tz_identifier(cx, args.get(cx, 0))?;
    let o = options_object(cx, args.get(cx, 1))?;
    let d = disambiguation_option(cx, o)?;
    let ns = zone::epoch_ns_for(&tz, dt, d).or_range(cx, "no such instant in the time zone")?;
    create_zoned(cx, ns, &tz, cal, None)
}

/// ISODateTimeToString.
pub(crate) fn date_time_string(dt: IsoDateTime, cal: Calendar, precision: iso::Precision, show: ShowCalendar) -> String {
    format!(
        "{}T{}{}",
        iso::date_string(dt.date),
        iso::time_string(dt.time, precision),
        calendar_annotation(cal, show)
    )
}

fn to_string(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let (dt, cal) = this_dt(cx, this, "toString")?;
    let o = options_object(cx, args.get(cx, 0))?;
    let show = show_calendar_option(cx, o)?;
    let (p, mode) = to_string_rounding(cx, o, |_| Ok(()), |_| Ok(()))?;
    let r = round_date_time(dt, p.increment, p.unit, mode).or_range(cx, "date-time out of range")?;
    if !iso::date_time_within_limits(r) {
        return Err(cx.range_error("date-time out of range"));
    }
    let text = date_time_string(r, cal, p.precision, show);
    Ok(cx.string(&text))
}

fn to_json(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let (dt, cal) = this_dt(cx, this, "toJSON")?;
    let text = date_time_string(dt, cal, None, ShowCalendar::Auto);
    Ok(cx.string(&text))
}

fn to_locale_string(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    this_dt(cx, this, "toLocaleString")?;
    let locales = args.get(cx, 0);
    let options = args.get(cx, 1);
    crate::builtins::intl::date_time_format::temporal_to_locale_string(cx, this, locales, options)
}

fn value_of(cx: &mut Cx<'_>, _this: Value, _args: Args) -> JsResult<Value> {
    Err(value_of_error(cx, "PlainDateTime"))
}
