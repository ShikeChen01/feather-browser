//! `Temporal.ZonedDateTime`.

use super::date::{DATE_GETTERS, date_field};
use super::datetime::{round_date_time, time_as_fields};
use super::iso::{self, IsoDateTime, Unit};
use super::round;
use super::time::{TIME_GETTERS, time_field};
use super::*;
use crate::vm::native::Args;

static CONSTRUCTOR: NativeSpec = NativeSpec::constructor("ZonedDateTime", 2, construct);
static STATICS: &[NativeSpec] = &[
    NativeSpec::function("compare", 2, compare),
    NativeSpec::function("from", 1, from),
];
static PROTOTYPE: &[NativeSpec] = &[
    NativeSpec::function("add", 1, add),
    NativeSpec::function("equals", 1, equals),
    NativeSpec::function("getTimeZoneTransition", 1, get_time_zone_transition),
    NativeSpec::function("round", 1, round_method),
    NativeSpec::function("since", 1, since),
    NativeSpec::function("startOfDay", 0, start_of_day),
    NativeSpec::function("subtract", 1, subtract),
    NativeSpec::function("toInstant", 0, to_instant_method),
    NativeSpec::function("toJSON", 0, to_json),
    NativeSpec::function("toLocaleString", 0, to_locale_string),
    NativeSpec::function("toPlainDate", 0, to_plain_date),
    NativeSpec::function("toPlainDateTime", 0, to_plain_date_time),
    NativeSpec::function("toPlainTime", 0, to_plain_time),
    NativeSpec::function("toString", 0, to_string),
    NativeSpec::function("until", 1, until),
    NativeSpec::function("valueOf", 0, value_of),
    NativeSpec::function("with", 1, with),
    NativeSpec::function("withCalendar", 1, with_calendar),
    NativeSpec::function("withPlainTime", 0, with_plain_time),
    NativeSpec::function("withTimeZone", 1, with_time_zone),
];
static GETTER: NativeSpec = NativeSpec::function("", 0, getter);

const EXTRA_GETTERS: [&str; 6] = [
    "timeZoneId",
    "hoursInDay",
    "offsetNanoseconds",
    "offset",
    "epochMilliseconds",
    "epochNanoseconds",
];

pub(super) fn create(cx: &mut Cx<'_>) -> ObjRef {
    let proto = cx.new_object();
    cx.set_intrinsic(Intrinsic::TemporalZonedDateTimePrototype, proto);
    let constructor = cx.make_constructor(&CONSTRUCTOR, proto);
    cx.set_intrinsic(Intrinsic::TemporalZonedDateTime, constructor);
    cx.define_functions(constructor, STATICS);
    cx.define_functions(proto, PROTOTYPE);
    let mut names: Vec<&str> = DATE_GETTERS.to_vec();
    names.extend_from_slice(&TIME_GETTERS);
    names.extend_from_slice(&EXTRA_GETTERS);
    define_getters(cx, proto, &GETTER, &names);
    define_tag(cx, proto, "Temporal.ZonedDateTime");
    constructor
}

fn this_zdt(cx: &mut Cx<'_>, this: Value, method: &str) -> JsResult<(i128, String, Calendar)> {
    let o = this_of(cx, this, T_ZONED, &format!("Temporal.ZonedDateTime.prototype.{method}"))?;
    Ok(read_zoned(cx, o))
}

fn construct(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    if !args.is_construct() {
        return Err(cx.type_error("Temporal.ZonedDateTime must be called with new"));
    }
    let ns = bigint_to_i128(cx, args.get(cx, 0))?;
    let ns = match ns {
        Some(ns) if iso::is_valid_epoch_ns(ns) => ns,
        _ => return Err(cx.range_error("epoch nanoseconds out of range")),
    };
    let tz = args.get(cx, 1);
    let Some(tz) = tz.as_string() else {
        return Err(cx.type_error("time zone must be a string"));
    };
    let tz = cx.string_lossy(tz);
    let Some(parsed) = parse::parse_tz_identifier(&tz) else {
        return Err(cx.range_error(&format!("invalid time zone {tz}")));
    };
    let tz = tz_from_parsed(cx, parsed)?;
    let cal = constructor_calendar(cx, args.get(cx, 2))?;
    create_zoned(cx, ns, &tz, cal, Some(args.new_target))
}

/// The hours in the day of `dt` in `tz`.
fn hours_in_day(tz: &str, dt: IsoDateTime) -> Option<f64> {
    let today = dt.date;
    let tomorrow = iso::balance_date(today.year, i64::from(today.month), i64::from(today.day) + 1)?;
    let a = zone::start_of_day(tz, today).ok()?;
    let b = zone::start_of_day(tz, tomorrow).ok()?;
    Some(round::total_time(b - a, Unit::Hour))
}

fn getter(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let index = args.captured(cx, 0).as_int().unwrap_or(0) as usize;
    let nd = DATE_GETTERS.len();
    let nt = TIME_GETTERS.len();
    let name = if index < nd {
        DATE_GETTERS[index]
    } else if index < nd + nt {
        TIME_GETTERS[index - nd]
    } else {
        EXTRA_GETTERS.get(index - nd - nt).copied().unwrap_or("")
    };
    let (ns, tz, cal) = this_zdt(cx, this, name)?;
    if index >= nd + nt {
        return match index - nd - nt {
            0 => Ok(cx.string(&tz)),
            1 => {
                let dt = zone::date_time_for(&tz, ns);
                let h = hours_in_day(&tz, dt).or_range(cx, "date out of range")?;
                Ok(Value::number(h))
            }
            2 => Ok(Value::number(zone::offset_ns(&tz, ns) as f64)),
            3 => {
                let text = iso::offset_string(zone::offset_ns(&tz, ns));
                Ok(cx.string(&text))
            }
            4 => Ok(Value::number(ns.div_euclid(1_000_000) as f64)),
            _ => bigint_of(cx, ns),
        };
    }
    let dt = zone::date_time_for(&tz, ns);
    Ok(if index < nd {
        date_field(cx, dt.date, cal, index)
    } else {
        time_field(dt.time, index - nd)
    })
}

fn from(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let (ns, tz, cal) = to_zoned(cx, args.get(cx, 0), args.get(cx, 1))?;
    create_zoned(cx, ns, &tz, cal, None)
}

fn compare(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let (a, _, _) = to_zoned(cx, args.get(cx, 0), Value::UNDEFINED)?;
    let (b, _, _) = to_zoned(cx, args.get(cx, 1), Value::UNDEFINED)?;
    Ok(Value::int(iso::sign(a - b)))
}

fn add_or_subtract(cx: &mut Cx<'_>, this: Value, args: Args, subtract: bool) -> JsResult<Value> {
    let (ns, tz, cal) = this_zdt(cx, this, if subtract { "subtract" } else { "add" })?;
    let mut f = to_duration(cx, args.get(cx, 0))?;
    if subtract {
        negate_fields(&mut f);
    }
    let constrain = read_overflow(cx, args.get(cx, 1))?;
    let internal = round::to_internal(&f);
    let r = round::add_zoned(cal, ns, &tz, &internal, constrain).or_range(cx, "date-time out of range")?;
    create_zoned(cx, r, &tz, cal, None)
}

fn add(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    add_or_subtract(cx, this, args, false)
}

fn subtract(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    add_or_subtract(cx, this, args, true)
}

fn difference(cx: &mut Cx<'_>, this: Value, args: Args, since: bool) -> JsResult<Value> {
    let (ns, tz, cal) = this_zdt(cx, this, if since { "since" } else { "until" })?;
    let (other, other_tz, other_cal) = to_zoned(cx, args.get(cx, 0), Value::UNDEFINED)?;
    if cal != other_cal {
        return Err(cx.range_error("calendars do not match"));
    }
    let o = options_object(cx, args.get(cx, 1))?;
    let s = difference_settings(cx, since, o, UnitGroup::DateTime, &[], Unit::Nanosecond, Unit::Hour)?;
    let mut f = if !s.largest.is_date() {
        let d = round::difference_instant(ns, other, s.increment, s.smallest, s.mode).or_range(cx, "out of range")?;
        round::from_internal(&d, s.largest).or_range(cx, "duration out of range")?
    } else {
        if !tz_equals(&tz, &other_tz) {
            return Err(cx.range_error("time zones differ: cannot compute a difference in calendar units"));
        }
        if ns == other {
            return create_duration(cx, &[0.0; 10], None);
        }
        let d = round::difference_zoned_with_rounding(cal, ns, other, &tz, s.largest, s.increment, s.smallest, s.mode)
            .or_range(cx, "out of range")?;
        round::from_internal(&d, Unit::Hour).or_range(cx, "duration out of range")?
    };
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
    let (ns, tz, cal) = this_zdt(cx, this, "round")?;
    let (increment, mode, smallest) = instant::round_options(cx, args.get(cx, 0))?;
    validate_unit(cx, smallest, UnitGroup::Time, &[UnitOpt::Unit(Unit::Day)])?;
    let UnitOpt::Unit(unit) = smallest else {
        return Err(cx.range_error("invalid smallestUnit"));
    };
    let (max, inclusive) = if unit == Unit::Day { (1, true) } else { (unit.max_increment().unwrap_or(1), false) };
    validate_increment(cx, increment, max as i64, inclusive)?;
    if unit == Unit::Nanosecond && increment == 1 {
        return create_zoned(cx, ns, &tz, cal, None);
    }
    let dt = zone::date_time_for(&tz, ns);
    let r = if unit == Unit::Day {
        let start = dt.date;
        let end = iso::balance_date(start.year, i64::from(start.month), i64::from(start.day) + 1)
            .or_range(cx, "date out of range")?;
        let start_ns = zone::start_of_day(&tz, start).or_range(cx, "date out of range")?;
        let end_ns = zone::start_of_day(&tz, end).or_range(cx, "date out of range")?;
        let length = end_ns - start_ns;
        if length <= 0 {
            return Err(cx.range_error("invalid day length"));
        }
        // A wall-clock time that repeats midnight can lie after the start
        // of the next day: it still rounds within its own day (issue 3312).
        let progress = (ns - start_ns).min(length - 1);
        let rounded = iso::round_to_increment(progress, length, mode);
        start_ns + rounded
    } else {
        let rdt = round_date_time(dt, i128::from(increment), unit, mode).or_range(cx, "date-time out of range")?;
        let offset = zone::offset_ns(&tz, ns);
        interpret_offset(
            cx,
            rdt.date,
            Some(rdt.time),
            OffsetBehaviour::Option,
            offset,
            &tz,
            zone::Disambiguation::Compatible,
            OffsetOption::Prefer,
            false,
        )?
    };
    create_zoned(cx, r, &tz, cal, None)
}

fn equals(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let (ns, tz, cal) = this_zdt(cx, this, "equals")?;
    let (other, other_tz, other_cal) = to_zoned(cx, args.get(cx, 0), Value::UNDEFINED)?;
    Ok(Value::boolean(ns == other && tz_equals(&tz, &other_tz) && cal == other_cal))
}

fn with(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let (ns, tz, cal) = this_zdt(cx, this, "with")?;
    let like = args.get(cx, 0);
    let Some(o) = like.as_object() else {
        return Err(cx.type_error("argument must be an object"));
    };
    reject_temporal_like(cx, o)?;
    let offset = zone::offset_ns(&tz, ns);
    let dt = zone::date_time_for(&tz, ns);
    let mut fields = date_to_fields(cal, dt.date, FieldsType::Date);
    fields.time = time_as_fields(dt.time);
    fields.offset = Some(iso::offset_string(offset));
    let partial = prepare_fields(cx, cal, o, F_DATE | F_TIME | F_OFFSET, Required::Partial)?;
    let mut merged = merge_fields(cal, &fields, &partial);
    let opts = options_object(cx, args.get(cx, 1))?;
    let disambiguation = disambiguation_option(cx, opts)?;
    let offset_opt = offset_option(cx, opts, OffsetOption::Prefer)?;
    let constrain = overflow_option(cx, opts)?;
    let r = interpret_date_time_fields(cx, cal, &mut merged, constrain)?;
    let new_offset = merged.offset.as_deref().and_then(parse::parse_offset).unwrap_or(0);
    let ns = interpret_offset(
        cx,
        r.date,
        Some(r.time),
        OffsetBehaviour::Option,
        new_offset,
        &tz,
        disambiguation,
        offset_opt,
        false,
    )?;
    create_zoned(cx, ns, &tz, cal, None)
}

fn with_calendar(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let (ns, tz, _) = this_zdt(cx, this, "withCalendar")?;
    let c = args.get(cx, 0);
    if c.is_undefined() {
        return Err(cx.type_error("calendar is required"));
    }
    let new_cal = to_calendar_identifier(cx, c)?;
    create_zoned(cx, ns, &tz, new_cal, None)
}

fn with_time_zone(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let (ns, _, cal) = this_zdt(cx, this, "withTimeZone")?;
    let tz = to_tz_identifier(cx, args.get(cx, 0))?;
    create_zoned(cx, ns, &tz, cal, None)
}

fn with_plain_time(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let (ns, tz, cal) = this_zdt(cx, this, "withPlainTime")?;
    let dt = zone::date_time_for(&tz, ns);
    let t = args.get(cx, 0);
    let r = if t.is_undefined() {
        zone::start_of_day(&tz, dt.date).or_range(cx, "date out of range")?
    } else {
        let time = to_time(cx, t, Value::UNDEFINED)?;
        let ndt = IsoDateTime { date: dt.date, time };
        zone::epoch_ns_for(&tz, ndt, zone::Disambiguation::Compatible).or_range(cx, "date-time out of range")?
    };
    create_zoned(cx, r, &tz, cal, None)
}

fn start_of_day(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let (ns, tz, cal) = this_zdt(cx, this, "startOfDay")?;
    let dt = zone::date_time_for(&tz, ns);
    let r = zone::start_of_day(&tz, dt.date).or_range(cx, "date out of range")?;
    create_zoned(cx, r, &tz, cal, None)
}

fn get_time_zone_transition(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let (ns, tz, cal) = this_zdt(cx, this, "getTimeZoneTransition")?;
    let param = args.get(cx, 0);
    if param.is_undefined() {
        return Err(cx.type_error("getTimeZoneTransition requires a direction"));
    }
    let direction = if let Some(s) = param.as_string() {
        cx.string_lossy(s)
    } else {
        let o = options_object(cx, param)?;
        match string_option(cx, o, "direction", &["next", "previous"])? {
            Some(d) => d,
            None => return Err(cx.range_error("direction is required")),
        }
    };
    let next = match direction.as_str() {
        "next" => true,
        "previous" => false,
        _ => return Err(cx.range_error(&format!("{direction} is not a valid value for direction"))),
    };
    if zone::is_offset_zone(&tz) {
        return Ok(Value::NULL);
    }
    match zone::transition(&tz, ns, next) {
        Some(t) => create_zoned(cx, t, &tz, cal, None),
        None => Ok(Value::NULL),
    }
}

fn to_instant_method(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let (ns, _, _) = this_zdt(cx, this, "toInstant")?;
    create_instant(cx, ns, None)
}

fn to_plain_date(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let (ns, tz, cal) = this_zdt(cx, this, "toPlainDate")?;
    create_date(cx, zone::date_time_for(&tz, ns).date, cal, None)
}

fn to_plain_time(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let (ns, tz, _) = this_zdt(cx, this, "toPlainTime")?;
    create_time(cx, zone::date_time_for(&tz, ns).time, None)
}

fn to_plain_date_time(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let (ns, tz, cal) = this_zdt(cx, this, "toPlainDateTime")?;
    create_date_time(cx, zone::date_time_for(&tz, ns), cal, None)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ShowZone {
    Auto,
    Never,
    Critical,
}

/// TemporalZonedDateTimeToString.
fn zoned_string(
    ns: i128,
    tz: &str,
    cal: Calendar,
    precision: iso::Precision,
    show_calendar: ShowCalendar,
    show_zone: ShowZone,
    show_offset: bool,
) -> String {
    let offset = zone::offset_ns(tz, ns);
    let dt = iso::date_time_from_epoch_ns(ns + offset);
    let mut out = format!("{}T{}", iso::date_string(dt.date), iso::time_string(dt.time, precision));
    if show_offset {
        out.push_str(&iso::offset_string_rounded(offset));
    }
    match show_zone {
        ShowZone::Never => {}
        ShowZone::Auto => out.push_str(&format!("[{tz}]")),
        ShowZone::Critical => out.push_str(&format!("[!{tz}]")),
    }
    out.push_str(&calendar_annotation(cal, show_calendar));
    out
}

fn to_string(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let (ns, tz, cal) = this_zdt(cx, this, "toString")?;
    let o = options_object(cx, args.get(cx, 0))?;
    let show_calendar = show_calendar_option(cx, o)?;
    let mut show_offset = true;
    let mut show_zone = ShowZone::Auto;
    let (p, mode) = to_string_rounding(
        cx,
        o,
        |cx| {
            show_offset = string_option(cx, o, "offset", &["auto", "never"])?.as_deref() != Some("never");
            Ok(())
        },
        |cx| {
            show_zone = match string_option(cx, o, "timeZoneName", &["auto", "never", "critical"])?.as_deref() {
                Some("never") => ShowZone::Never,
                Some("critical") => ShowZone::Critical,
                _ => ShowZone::Auto,
            };
            Ok(())
        },
    )?;
    let rounded = iso::round_to_increment_as_if_positive(ns, p.unit.ns() * p.increment, mode);
    if !iso::is_valid_epoch_ns(rounded) {
        return Err(cx.range_error("date-time out of range"));
    }
    let text = zoned_string(rounded, &tz, cal, p.precision, show_calendar, show_zone, show_offset);
    Ok(cx.string(&text))
}

fn to_json(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let (ns, tz, cal) = this_zdt(cx, this, "toJSON")?;
    let text = zoned_string(ns, &tz, cal, None, ShowCalendar::Auto, ShowZone::Auto, true);
    Ok(cx.string(&text))
}

fn to_locale_string(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    this_zdt(cx, this, "toLocaleString")?;
    let locales = args.get(cx, 0);
    let options = args.get(cx, 1);
    crate::builtins::intl::date_time_format::temporal_to_locale_string(cx, this, locales, options)
}

fn value_of(cx: &mut Cx<'_>, _this: Value, _args: Args) -> JsResult<Value> {
    Err(value_of_error(cx, "ZonedDateTime"))
}
