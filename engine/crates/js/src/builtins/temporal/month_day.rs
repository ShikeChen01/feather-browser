//! `Temporal.PlainMonthDay`.

use super::date::date_field;
use super::iso::{self, IsoDate};
use super::*;
use crate::vm::native::Args;

static CONSTRUCTOR: NativeSpec = NativeSpec::constructor("PlainMonthDay", 2, construct);
static STATICS: &[NativeSpec] = &[NativeSpec::function("from", 1, from)];
static PROTOTYPE: &[NativeSpec] = &[
    NativeSpec::function("equals", 1, equals),
    NativeSpec::function("toJSON", 0, to_json),
    NativeSpec::function("toLocaleString", 0, to_locale_string),
    NativeSpec::function("toPlainDate", 1, to_plain_date),
    NativeSpec::function("toString", 0, to_string),
    NativeSpec::function("valueOf", 0, value_of),
    NativeSpec::function("with", 1, with),
];
static GETTER: NativeSpec = NativeSpec::function("", 0, getter);

/// The getters, with the index of each in `date::DATE_GETTERS`.
const GETTERS: [(&str, usize); 3] = [("calendarId", 0), ("monthCode", 5), ("day", 6)];

pub(super) fn create(cx: &mut Cx<'_>) -> ObjRef {
    let proto = cx.new_object();
    cx.set_intrinsic(Intrinsic::TemporalPlainMonthDayPrototype, proto);
    let constructor = cx.make_constructor(&CONSTRUCTOR, proto);
    cx.set_intrinsic(Intrinsic::TemporalPlainMonthDay, constructor);
    cx.define_functions(constructor, STATICS);
    cx.define_functions(proto, PROTOTYPE);
    let names: Vec<&str> = GETTERS.iter().map(|g| g.0).collect();
    define_getters(cx, proto, &GETTER, &names);
    define_tag(cx, proto, "Temporal.PlainMonthDay");
    constructor
}

fn this_md(cx: &mut Cx<'_>, this: Value, method: &str) -> JsResult<(IsoDate, Calendar)> {
    let o = this_of(cx, this, T_MONTH_DAY, &format!("Temporal.PlainMonthDay.prototype.{method}"))?;
    Ok((read_date(cx, o), read_calendar(cx, o)))
}

fn construct(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    if !args.is_construct() {
        return Err(cx.type_error("Temporal.PlainMonthDay must be called with new"));
    }
    let m = to_integer_with_truncation(cx, args.get(cx, 0))?;
    let d = to_integer_with_truncation(cx, args.get(cx, 1))?;
    let cal = constructor_calendar(cx, args.get(cx, 2))?;
    let year = args.get(cx, 3);
    let y = if year.is_undefined() { 1972.0 } else { to_integer_with_truncation(cx, year)? };
    if !iso::is_valid_date(y, m, d) || y.abs() > 1e9 {
        return Err(cx.range_error("invalid date"));
    }
    let date = IsoDate {
        year: y as i64,
        month: m as u8,
        day: d as u8,
    };
    create_month_day(cx, date, cal, Some(args.new_target))
}

fn getter(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let index = args.captured(cx, 0).as_int().unwrap_or(0) as usize;
    let (name, field) = GETTERS.get(index).copied().unwrap_or(("", 0));
    let (d, cal) = this_md(cx, this, name)?;
    Ok(date_field(cx, d, cal, field))
}

fn from(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let (d, cal) = to_month_day(cx, args.get(cx, 0), args.get(cx, 1))?;
    create_month_day(cx, d, cal, None)
}

fn equals(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let (md, cal) = this_md(cx, this, "equals")?;
    let (other, other_cal) = to_month_day(cx, args.get(cx, 0), Value::UNDEFINED)?;
    Ok(Value::boolean(iso::compare_date(md, other) == 0 && cal == other_cal))
}

fn with(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let (md, cal) = this_md(cx, this, "with")?;
    let like = args.get(cx, 0);
    let Some(o) = like.as_object() else {
        return Err(cx.type_error("argument must be an object"));
    };
    reject_temporal_like(cx, o)?;
    let fields = date_to_fields(cal, md, FieldsType::MonthDay);
    let partial = prepare_fields(cx, cal, o, F_DATE, Required::Partial)?;
    let mut merged = merge_fields(cal, &fields, &partial);
    let constrain = read_overflow(cx, args.get(cx, 1))?;
    let r = month_day_from_fields(cx, cal, &mut merged, constrain)?;
    create_month_day(cx, r, cal, None)
}

fn to_plain_date(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let (md, cal) = this_md(cx, this, "toPlainDate")?;
    let item = args.get(cx, 0);
    let Some(o) = item.as_object() else {
        return Err(cx.type_error("argument must be an object"));
    };
    let fields = date_to_fields(cal, md, FieldsType::MonthDay);
    let input = prepare_fields(cx, cal, o, F_YEAR, Required::List(0))?;
    let mut merged = merge_fields(cal, &fields, &input);
    let r = date_from_fields(cx, cal, &mut merged, true)?;
    create_date(cx, r, cal, None)
}

/// TemporalMonthDayToString.
fn md_string(d: IsoDate, cal: Calendar, show: ShowCalendar) -> String {
    let mut out = String::new();
    if cal != Calendar::Iso8601 || matches!(show, ShowCalendar::Always | ShowCalendar::Critical) {
        out.push_str(&iso::pad_year(d.year));
        out.push('-');
    }
    out.push_str(&format!("{:02}-{:02}", d.month, d.day));
    out.push_str(&calendar_annotation(cal, show));
    out
}

fn to_string(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let (md, cal) = this_md(cx, this, "toString")?;
    let o = options_object(cx, args.get(cx, 0))?;
    let show = show_calendar_option(cx, o)?;
    let text = md_string(md, cal, show);
    Ok(cx.string(&text))
}

fn to_json(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let (md, cal) = this_md(cx, this, "toJSON")?;
    let text = md_string(md, cal, ShowCalendar::Auto);
    Ok(cx.string(&text))
}

fn to_locale_string(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    this_md(cx, this, "toLocaleString")?;
    let locales = args.get(cx, 0);
    let options = args.get(cx, 1);
    crate::builtins::intl::date_time_format::temporal_to_locale_string(cx, this, locales, options)
}

fn value_of(cx: &mut Cx<'_>, _this: Value, _args: Args) -> JsResult<Value> {
    Err(value_of_error(cx, "PlainMonthDay"))
}
