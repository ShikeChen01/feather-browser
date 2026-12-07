//! `Temporal.PlainDate`, and the calendar getters every dated type shares.

use super::iso::{self, IsoDate, IsoDateTime, Unit};
use super::round;
use super::*;
use crate::vm::native::Args;

static CONSTRUCTOR: NativeSpec = NativeSpec::constructor("PlainDate", 3, construct);
static STATICS: &[NativeSpec] = &[
    NativeSpec::function("compare", 2, compare),
    NativeSpec::function("from", 1, from),
];
static PROTOTYPE: &[NativeSpec] = &[
    NativeSpec::function("add", 1, add),
    NativeSpec::function("equals", 1, equals),
    NativeSpec::function("since", 1, since),
    NativeSpec::function("subtract", 1, subtract),
    NativeSpec::function("toJSON", 0, to_json),
    NativeSpec::function("toLocaleString", 0, to_locale_string),
    NativeSpec::function("toPlainDateTime", 0, to_plain_date_time),
    NativeSpec::function("toPlainMonthDay", 0, to_plain_month_day),
    NativeSpec::function("toPlainYearMonth", 0, to_plain_year_month),
    NativeSpec::function("toString", 0, to_string),
    NativeSpec::function("toZonedDateTime", 1, to_zoned_date_time),
    NativeSpec::function("until", 1, until),
    NativeSpec::function("valueOf", 0, value_of),
    NativeSpec::function("with", 1, with),
    NativeSpec::function("withCalendar", 1, with_calendar),
];
static GETTER: NativeSpec = NativeSpec::function("", 0, getter);

/// The calendar getters of PlainDate, PlainDateTime and ZonedDateTime.
pub(crate) const DATE_GETTERS: [&str; 16] = [
    "calendarId",
    "era",
    "eraYear",
    "year",
    "month",
    "monthCode",
    "day",
    "dayOfWeek",
    "dayOfYear",
    "weekOfYear",
    "yearOfWeek",
    "daysInWeek",
    "daysInMonth",
    "daysInYear",
    "monthsInYear",
    "inLeapYear",
];

/// The value of calendar getter `index` (of [`DATE_GETTERS`]) for `d` in `cal`.
pub(crate) fn date_field(cx: &mut Cx<'_>, d: IsoDate, cal: Calendar, index: usize) -> Value {
    match index {
        0 => return cx.string(cal.id()),
        7 => return Value::int(i32::from(iso::day_of_week(d))),
        9 => {
            return if cal == Calendar::Iso8601 {
                Value::int(i32::from(iso::week_of_year(d).0))
            } else {
                Value::UNDEFINED
            };
        }
        10 => {
            return if cal == Calendar::Iso8601 {
                Value::number(iso::week_of_year(d).1 as f64)
            } else {
                Value::UNDEFINED
            };
        }
        11 => return Value::int(7),
        _ => {}
    }
    let c = calendar::iso_to_cal(cal, d);
    match index {
        1 => match c.era {
            Some(e) => cx.string(e),
            None => Value::UNDEFINED,
        },
        2 => match c.era_year {
            Some(y) => Value::number(y as f64),
            None => Value::UNDEFINED,
        },
        3 => Value::number(c.year as f64),
        4 => Value::int(i32::from(c.month)),
        5 => {
            let code = calendar::format_month_code(c.month_code);
            cx.string(&code)
        }
        6 => Value::int(i32::from(c.day)),
        8 => Value::int(i32::from(c.day_of_year)),
        12 => Value::int(i32::from(c.days_in_month)),
        13 => Value::int(i32::from(c.days_in_year)),
        14 => Value::int(i32::from(c.months_in_year)),
        _ => Value::boolean(c.in_leap_year),
    }
}

pub(super) fn create(cx: &mut Cx<'_>) -> ObjRef {
    let proto = cx.new_object();
    cx.set_intrinsic(Intrinsic::TemporalPlainDatePrototype, proto);
    let constructor = cx.make_constructor(&CONSTRUCTOR, proto);
    cx.set_intrinsic(Intrinsic::TemporalPlainDate, constructor);
    cx.define_functions(constructor, STATICS);
    cx.define_functions(proto, PROTOTYPE);
    define_getters(cx, proto, &GETTER, &DATE_GETTERS);
    define_tag(cx, proto, "Temporal.PlainDate");
    constructor
}

fn this_date(cx: &mut Cx<'_>, this: Value, method: &str) -> JsResult<(IsoDate, Calendar)> {
    let o = this_of(cx, this, T_DATE, &format!("Temporal.PlainDate.prototype.{method}"))?;
    Ok((read_date(cx, o), read_calendar(cx, o)))
}

fn construct(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    if !args.is_construct() {
        return Err(cx.type_error("Temporal.PlainDate must be called with new"));
    }
    let y = to_integer_with_truncation(cx, args.get(cx, 0))?;
    let m = to_integer_with_truncation(cx, args.get(cx, 1))?;
    let d = to_integer_with_truncation(cx, args.get(cx, 2))?;
    let cal = constructor_calendar(cx, args.get(cx, 3))?;
    if !iso::is_valid_date(y, m, d) || y.abs() > 1e9 {
        return Err(cx.range_error("invalid date"));
    }
    let date = IsoDate {
        year: y as i64,
        month: m as u8,
        day: d as u8,
    };
    create_date(cx, date, cal, Some(args.new_target))
}

fn getter(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let index = args.captured(cx, 0).as_int().unwrap_or(0) as usize;
    let (d, cal) = this_date(cx, this, DATE_GETTERS.get(index).copied().unwrap_or(""))?;
    Ok(date_field(cx, d, cal, index))
}

fn from(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let (d, cal) = to_date(cx, args.get(cx, 0), args.get(cx, 1))?;
    create_date(cx, d, cal, None)
}

fn compare(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let (a, _) = to_date(cx, args.get(cx, 0), Value::UNDEFINED)?;
    let (b, _) = to_date(cx, args.get(cx, 1), Value::UNDEFINED)?;
    Ok(Value::int(iso::compare_date(a, b)))
}

/// ToDateDurationRecordWithoutTime.
pub(crate) fn date_duration_without_time(cx: &mut Cx<'_>, f: &round::Fields) -> JsResult<round::DateDur> {
    let internal = round::to_internal_24h(f);
    let days = internal.time / iso::NS_PER_DAY;
    round::date_dur(internal.date.y, internal.date.m, internal.date.w, days as i64)
        .or_range(cx, "duration out of range")
}

fn add_or_subtract(cx: &mut Cx<'_>, this: Value, args: Args, subtract: bool) -> JsResult<Value> {
    let (d, cal) = this_date(cx, this, if subtract { "subtract" } else { "add" })?;
    let mut f = to_duration(cx, args.get(cx, 0))?;
    if subtract {
        negate_fields(&mut f);
    }
    let dd = date_duration_without_time(cx, &f)?;
    let constrain = read_overflow(cx, args.get(cx, 1))?;
    let r = round::date_add(cal, d, dd, constrain).or_range(cx, "date out of range")?;
    create_date(cx, r, cal, None)
}

fn add(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    add_or_subtract(cx, this, args, false)
}

fn subtract(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    add_or_subtract(cx, this, args, true)
}

fn difference(cx: &mut Cx<'_>, this: Value, args: Args, since: bool) -> JsResult<Value> {
    let (d, cal) = this_date(cx, this, if since { "since" } else { "until" })?;
    let (other, other_cal) = to_date(cx, args.get(cx, 0), Value::UNDEFINED)?;
    if cal != other_cal {
        return Err(cx.range_error("calendars do not match"));
    }
    let o = options_object(cx, args.get(cx, 1))?;
    let s = difference_settings(cx, since, o, UnitGroup::Date, &[], Unit::Day, Unit::Day)?;
    if iso::compare_date(d, other) == 0 {
        return create_duration(cx, &[0.0; 10], None);
    }
    let diff = round::date_until(cal, d, other, s.largest);
    let mut duration = round::Internal {
        date: round::date_dur(diff.y, diff.m, diff.w, diff.d).or_range(cx, "duration out of range")?,
        time: 0,
    };
    if s.smallest != Unit::Day || s.increment != 1 {
        let start = IsoDateTime {
            date: d,
            time: iso::MIDNIGHT,
        };
        let dest = iso::utc_epoch_ns(IsoDateTime {
            date: other,
            time: iso::MIDNIGHT,
        });
        duration = round::round_relative(cal, duration, dest, start, None, s.largest, s.increment, s.smallest, s.mode)
            .or_range(cx, "out of range")?;
    }
    let mut f = round::from_internal(&duration, Unit::Day).or_range(cx, "duration out of range")?;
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

fn equals(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let (d, cal) = this_date(cx, this, "equals")?;
    let (other, other_cal) = to_date(cx, args.get(cx, 0), Value::UNDEFINED)?;
    Ok(Value::boolean(iso::compare_date(d, other) == 0 && cal == other_cal))
}

fn with(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let (d, cal) = this_date(cx, this, "with")?;
    let like = args.get(cx, 0);
    let Some(o) = like.as_object() else {
        return Err(cx.type_error("argument must be an object"));
    };
    reject_temporal_like(cx, o)?;
    let fields = date_to_fields(cal, d, FieldsType::Date);
    let partial = prepare_fields(cx, cal, o, F_DATE, Required::Partial)?;
    let mut merged = merge_fields(cal, &fields, &partial);
    let constrain = read_overflow(cx, args.get(cx, 1))?;
    let r = date_from_fields(cx, cal, &mut merged, constrain)?;
    create_date(cx, r, cal, None)
}

fn with_calendar(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let (d, _) = this_date(cx, this, "withCalendar")?;
    let c = args.get(cx, 0);
    if c.is_undefined() {
        return Err(cx.type_error("calendar is required"));
    }
    let new_cal = to_calendar_identifier(cx, c)?;
    create_date(cx, d, new_cal, None)
}

fn to_plain_date_time(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let (d, cal) = this_date(cx, this, "toPlainDateTime")?;
    let time = to_time_or_midnight(cx, args.get(cx, 0))?;
    create_date_time(cx, IsoDateTime { date: d, time }, cal, None)
}

fn to_plain_year_month(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let (d, cal) = this_date(cx, this, "toPlainYearMonth")?;
    let mut f = date_to_fields(cal, d, FieldsType::Date);
    let r = year_month_from_fields(cx, cal, &mut f, true)?;
    create_year_month(cx, r, cal, None)
}

fn to_plain_month_day(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let (d, cal) = this_date(cx, this, "toPlainMonthDay")?;
    let mut f = date_to_fields(cal, d, FieldsType::Date);
    let r = month_day_from_fields(cx, cal, &mut f, true)?;
    create_month_day(cx, r, cal, None)
}

fn to_zoned_date_time(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let (d, cal) = this_date(cx, this, "toZonedDateTime")?;
    let item = args.get(cx, 0);
    let (tz, time_value) = if let Some(o) = item.as_object() {
        let tz_like = cx.get_named(o, "timeZone")?;
        if tz_like.is_undefined() {
            (to_tz_identifier(cx, item)?, Value::UNDEFINED)
        } else {
            let tz = to_tz_identifier(cx, tz_like)?;
            let t = cx.get_named(o, "plainTime")?;
            (tz, t)
        }
    } else {
        (to_tz_identifier(cx, item)?, Value::UNDEFINED)
    };
    let ns = if time_value.is_undefined() {
        zone::start_of_day(&tz, d).or_range(cx, "date out of range")?
    } else {
        let time = to_time(cx, time_value, Value::UNDEFINED)?;
        let dt = IsoDateTime { date: d, time };
        if !iso::date_time_within_limits(dt) {
            return Err(cx.range_error("date-time out of range"));
        }
        zone::epoch_ns_for(&tz, dt, zone::Disambiguation::Compatible).or_range(cx, "date-time out of range")?
    };
    create_zoned(cx, ns, &tz, cal, None)
}

/// TemporalDateToString.
pub(crate) fn date_to_string(d: IsoDate, cal: Calendar, show: ShowCalendar) -> String {
    format!("{}{}", iso::date_string(d), calendar_annotation(cal, show))
}

fn to_string(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let (d, cal) = this_date(cx, this, "toString")?;
    let o = options_object(cx, args.get(cx, 0))?;
    let show = show_calendar_option(cx, o)?;
    let text = date_to_string(d, cal, show);
    Ok(cx.string(&text))
}

fn to_json(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let (d, cal) = this_date(cx, this, "toJSON")?;
    let text = date_to_string(d, cal, ShowCalendar::Auto);
    Ok(cx.string(&text))
}

fn to_locale_string(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    this_date(cx, this, "toLocaleString")?;
    let locales = args.get(cx, 0);
    let options = args.get(cx, 1);
    crate::builtins::intl::date_time_format::temporal_to_locale_string(cx, this, locales, options)
}

fn value_of(cx: &mut Cx<'_>, _this: Value, _args: Args) -> JsResult<Value> {
    Err(value_of_error(cx, "PlainDate"))
}
