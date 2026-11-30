//! `Temporal.PlainYearMonth`.

use super::date::date_field;
use super::iso::{self, IsoDate, IsoDateTime, Unit};
use super::round;
use super::*;
use crate::vm::native::Args;

static CONSTRUCTOR: NativeSpec = NativeSpec::constructor("PlainYearMonth", 2, construct);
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
    NativeSpec::function("toPlainDate", 1, to_plain_date),
    NativeSpec::function("toString", 0, to_string),
    NativeSpec::function("until", 1, until),
    NativeSpec::function("valueOf", 0, value_of),
    NativeSpec::function("with", 1, with),
];
static GETTER: NativeSpec = NativeSpec::function("", 0, getter);

/// The getters, with the index of each in `date::DATE_GETTERS`.
const GETTERS: [(&str, usize); 10] = [
    ("calendarId", 0),
    ("era", 1),
    ("eraYear", 2),
    ("year", 3),
    ("month", 4),
    ("monthCode", 5),
    ("daysInMonth", 12),
    ("daysInYear", 13),
    ("monthsInYear", 14),
    ("inLeapYear", 15),
];

pub(super) fn create(cx: &mut Cx<'_>) -> ObjRef {
    let proto = cx.new_object();
    cx.set_intrinsic(Intrinsic::TemporalPlainYearMonthPrototype, proto);
    let constructor = cx.make_constructor(&CONSTRUCTOR, proto);
    cx.set_intrinsic(Intrinsic::TemporalPlainYearMonth, constructor);
    cx.define_functions(constructor, STATICS);
    cx.define_functions(proto, PROTOTYPE);
    let names: Vec<&str> = GETTERS.iter().map(|g| g.0).collect();
    define_getters(cx, proto, &GETTER, &names);
    define_tag(cx, proto, "Temporal.PlainYearMonth");
    constructor
}

fn this_ym(cx: &mut Cx<'_>, this: Value, method: &str) -> JsResult<IsoDate> {
    let o = this_of(cx, this, T_YEAR_MONTH, &format!("Temporal.PlainYearMonth.prototype.{method}"))?;
    Ok(read_date(cx, o))
}

fn construct(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    if !args.is_construct() {
        return Err(cx.type_error("Temporal.PlainYearMonth must be called with new"));
    }
    let y = to_integer_with_truncation(cx, args.get(cx, 0))?;
    let m = to_integer_with_truncation(cx, args.get(cx, 1))?;
    constructor_calendar(cx, args.get(cx, 2))?;
    let day = args.get(cx, 3);
    let d = if day.is_undefined() { 1.0 } else { to_integer_with_truncation(cx, day)? };
    if !iso::is_valid_date(y, m, d) || y.abs() > 1e9 {
        return Err(cx.range_error("invalid date"));
    }
    let date = IsoDate {
        year: y as i64,
        month: m as u8,
        day: d as u8,
    };
    create_year_month(cx, date, Some(args.new_target))
}

fn getter(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let index = args.captured(cx, 0).as_int().unwrap_or(0) as usize;
    let (name, field) = GETTERS.get(index).copied().unwrap_or(("", 0));
    let d = this_ym(cx, this, name)?;
    Ok(date_field(cx, d, field))
}

fn from(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let d = to_year_month(cx, args.get(cx, 0), args.get(cx, 1))?;
    create_year_month(cx, d, None)
}

fn compare(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let a = to_year_month(cx, args.get(cx, 0), Value::UNDEFINED)?;
    let b = to_year_month(cx, args.get(cx, 1), Value::UNDEFINED)?;
    Ok(Value::int(iso::compare_date(a, b)))
}

fn add_or_subtract(cx: &mut Cx<'_>, this: Value, args: Args, subtract: bool) -> JsResult<Value> {
    let ym = this_ym(cx, this, if subtract { "subtract" } else { "add" })?;
    let mut f = to_duration(cx, args.get(cx, 0))?;
    if subtract {
        negate_fields(&mut f);
    }
    let constrain = read_overflow(cx, args.get(cx, 1))?;
    if f[2..].iter().any(|&v| v != 0.0) {
        return Err(cx.range_error("only years and months can be added to a PlainYearMonth"));
    }
    let start = IsoDate { day: 1, ..ym };
    if !iso::date_within_limits(start) {
        return Err(cx.range_error("date outside of the supported range"));
    }
    let dd = round::date_dur(f[0] as i64, f[1] as i64, 0, 0).or_range(cx, "duration out of range")?;
    let added = round::date_add(start, dd, constrain).or_range(cx, "date out of range")?;
    let mut fields = date_to_fields(added, FieldsType::YearMonth);
    let r = year_month_from_fields(cx, &mut fields, constrain)?;
    create_year_month(cx, r, None)
}

fn add(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    add_or_subtract(cx, this, args, false)
}

fn subtract(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    add_or_subtract(cx, this, args, true)
}

fn difference(cx: &mut Cx<'_>, this: Value, args: Args, since: bool) -> JsResult<Value> {
    let ym = this_ym(cx, this, if since { "since" } else { "until" })?;
    let other = to_year_month(cx, args.get(cx, 0), Value::UNDEFINED)?;
    let o = options_object(cx, args.get(cx, 1))?;
    let s = difference_settings(
        cx,
        since,
        o,
        UnitGroup::Date,
        &[Unit::Week, Unit::Day],
        Unit::Month,
        Unit::Year,
    )?;
    if iso::compare_date(ym, other) == 0 {
        return create_duration(cx, &[0.0; 10], None);
    }
    let this_date = IsoDate { day: 1, ..ym };
    let other_date = IsoDate { day: 1, ..other };
    if !iso::date_within_limits(this_date) || !iso::date_within_limits(other_date) {
        return Err(cx.range_error("date outside of the supported range"));
    }
    let diff = round::date_until(this_date, other_date, s.largest);
    let mut duration = round::Internal {
        date: round::date_dur(diff.y, diff.m, 0, 0).or_range(cx, "duration out of range")?,
        time: 0,
    };
    if s.smallest != Unit::Month || s.increment != 1 {
        let start = IsoDateTime {
            date: this_date,
            time: iso::MIDNIGHT,
        };
        let dest = iso::utc_epoch_ns(IsoDateTime {
            date: other_date,
            time: iso::MIDNIGHT,
        });
        duration = round::round_relative(duration, dest, start, None, s.largest, s.increment, s.smallest, s.mode)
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
    let ym = this_ym(cx, this, "equals")?;
    let other = to_year_month(cx, args.get(cx, 0), Value::UNDEFINED)?;
    Ok(Value::boolean(iso::compare_date(ym, other) == 0))
}

fn with(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let ym = this_ym(cx, this, "with")?;
    let like = args.get(cx, 0);
    let Some(o) = like.as_object() else {
        return Err(cx.type_error("argument must be an object"));
    };
    reject_temporal_like(cx, o)?;
    let fields = date_to_fields(ym, FieldsType::YearMonth);
    let partial = prepare_fields(cx, o, F_YEAR | F_MONTH | F_MONTH_CODE, Required::Partial)?;
    let mut merged = merge_fields(&fields, &partial);
    let constrain = read_overflow(cx, args.get(cx, 1))?;
    let r = year_month_from_fields(cx, &mut merged, constrain)?;
    create_year_month(cx, r, None)
}

fn to_plain_date(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let ym = this_ym(cx, this, "toPlainDate")?;
    let item = args.get(cx, 0);
    let Some(o) = item.as_object() else {
        return Err(cx.type_error("argument must be an object"));
    };
    let fields = date_to_fields(ym, FieldsType::YearMonth);
    let input = prepare_fields(cx, o, F_DAY, Required::List(0))?;
    let mut merged = merge_fields(&fields, &input);
    let r = date_from_fields(cx, &mut merged, true)?;
    create_date(cx, r, None)
}

/// TemporalYearMonthToString.
fn ym_string(d: IsoDate, show: ShowCalendar) -> String {
    let mut out = format!("{}-{:02}", iso::pad_year(d.year), d.month);
    if matches!(show, ShowCalendar::Always | ShowCalendar::Critical) {
        out.push_str(&format!("-{:02}", d.day));
    }
    out.push_str(calendar_annotation(show));
    out
}

fn to_string(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let ym = this_ym(cx, this, "toString")?;
    let o = options_object(cx, args.get(cx, 0))?;
    let show = show_calendar_option(cx, o)?;
    let text = ym_string(ym, show);
    Ok(cx.string(&text))
}

fn to_json(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let ym = this_ym(cx, this, "toJSON")?;
    let text = ym_string(ym, ShowCalendar::Auto);
    Ok(cx.string(&text))
}

fn to_locale_string(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    this_ym(cx, this, "toLocaleString")?;
    let locales = args.get(cx, 0);
    let options = args.get(cx, 1);
    crate::builtins::intl::date_time_format::temporal_to_locale_string(cx, this, locales, options)
}

fn value_of(cx: &mut Cx<'_>, _this: Value, _args: Args) -> JsResult<Value> {
    Err(value_of_error(cx, "PlainYearMonth"))
}
