//! `Temporal.PlainTime`.

use super::iso::{self, Time, Unit};
use super::round;
use super::*;
use crate::vm::native::Args;

static CONSTRUCTOR: NativeSpec = NativeSpec::constructor("PlainTime", 0, construct);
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
    NativeSpec::function("toString", 0, to_string),
    NativeSpec::function("until", 1, until),
    NativeSpec::function("valueOf", 0, value_of),
    NativeSpec::function("with", 1, with),
];
static GETTER: NativeSpec = NativeSpec::function("", 0, getter);

/// The time getters of PlainTime, PlainDateTime and ZonedDateTime.
pub(crate) const TIME_GETTERS: [&str; 6] = [
    "hour",
    "minute",
    "second",
    "millisecond",
    "microsecond",
    "nanosecond",
];

pub(crate) fn time_field(t: Time, index: usize) -> Value {
    Value::int(match index {
        0 => i32::from(t.hour),
        1 => i32::from(t.minute),
        2 => i32::from(t.second),
        3 => i32::from(t.millisecond),
        4 => i32::from(t.microsecond),
        _ => i32::from(t.nanosecond),
    })
}

pub(super) fn create(cx: &mut Cx<'_>) -> ObjRef {
    let proto = cx.new_object();
    cx.set_intrinsic(Intrinsic::TemporalPlainTimePrototype, proto);
    let constructor = cx.make_constructor(&CONSTRUCTOR, proto);
    cx.set_intrinsic(Intrinsic::TemporalPlainTime, constructor);
    cx.define_functions(constructor, STATICS);
    cx.define_functions(proto, PROTOTYPE);
    define_getters(cx, proto, &GETTER, &TIME_GETTERS);
    define_tag(cx, proto, "Temporal.PlainTime");
    constructor
}

fn this_time(cx: &mut Cx<'_>, this: Value, method: &str) -> JsResult<Time> {
    let o = this_of(cx, this, T_TIME, &format!("Temporal.PlainTime.prototype.{method}"))?;
    Ok(read_time(cx, o))
}

fn construct(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    if !args.is_construct() {
        return Err(cx.type_error("Temporal.PlainTime must be called with new"));
    }
    let mut t = [0.0; 6];
    for (k, v) in t.iter_mut().enumerate() {
        let a = args.get(cx, k);
        if !a.is_undefined() {
            *v = to_integer_with_truncation(cx, a)?;
        }
    }
    let time = regulate_time(cx, t, false)?;
    create_time(cx, time, Some(args.new_target))
}

fn getter(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let index = args.captured(cx, 0).as_int().unwrap_or(0) as usize;
    let t = this_time(cx, this, TIME_GETTERS.get(index).copied().unwrap_or(""))?;
    Ok(time_field(t, index))
}

fn from(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let t = to_time(cx, args.get(cx, 0), args.get(cx, 1))?;
    create_time(cx, t, None)
}

fn compare(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let a = to_time(cx, args.get(cx, 0), Value::UNDEFINED)?;
    let b = to_time(cx, args.get(cx, 1), Value::UNDEFINED)?;
    Ok(Value::int(iso::compare_time(a, b)))
}

fn add_or_subtract(cx: &mut Cx<'_>, this: Value, args: Args, subtract: bool) -> JsResult<Value> {
    let t = this_time(cx, this, if subtract { "subtract" } else { "add" })?;
    let mut f = to_duration(cx, args.get(cx, 0))?;
    if subtract {
        negate_fields(&mut f);
    }
    let d = round::to_internal_24h(&f);
    let (_, r) = iso::add_time(t, d.time % iso::NS_PER_DAY);
    create_time(cx, r, None)
}

fn add(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    add_or_subtract(cx, this, args, false)
}

fn subtract(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    add_or_subtract(cx, this, args, true)
}

fn difference(cx: &mut Cx<'_>, this: Value, args: Args, since: bool) -> JsResult<Value> {
    let t = this_time(cx, this, if since { "since" } else { "until" })?;
    let other = to_time(cx, args.get(cx, 0), Value::UNDEFINED)?;
    let o = options_object(cx, args.get(cx, 1))?;
    let s = difference_settings(cx, since, o, UnitGroup::Time, &[], Unit::Nanosecond, Unit::Hour)?;
    let mut ns = round::difference_time(t, other);
    ns = round::round_time_duration(ns, i128::from(s.increment), s.smallest, s.mode).or_range(cx, "out of range")?;
    let d = round::combine(round::DateDur::default(), ns).or_range(cx, "out of range")?;
    let mut f = round::from_internal(&d, s.largest).or_range(cx, "duration out of range")?;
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
    let t = this_time(cx, this, "round")?;
    let (increment, mode, smallest) = instant::round_options(cx, args.get(cx, 0))?;
    validate_unit(cx, smallest, UnitGroup::Time, &[])?;
    let UnitOpt::Unit(unit) = smallest else {
        return Err(cx.range_error("invalid smallestUnit"));
    };
    let max = unit.max_increment().unwrap_or(1);
    validate_increment(cx, increment, max as i64, false)?;
    let (_, r) = iso::round_time(t, i128::from(increment), unit, mode);
    create_time(cx, r, None)
}

fn equals(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let t = this_time(cx, this, "equals")?;
    let other = to_time(cx, args.get(cx, 0), Value::UNDEFINED)?;
    Ok(Value::boolean(iso::compare_time(t, other) == 0))
}

fn with(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let t = this_time(cx, this, "with")?;
    let like = args.get(cx, 0);
    let Some(o) = like.as_object() else {
        return Err(cx.type_error("argument must be an object"));
    };
    reject_temporal_like(cx, o)?;
    let partial = to_time_record(cx, o, true)?;
    let current = [
        f64::from(t.hour),
        f64::from(t.minute),
        f64::from(t.second),
        f64::from(t.millisecond),
        f64::from(t.microsecond),
        f64::from(t.nanosecond),
    ];
    let mut merged = current;
    for k in 0..6 {
        if let Some(v) = partial[k] {
            merged[k] = v;
        }
    }
    let constrain = read_overflow(cx, args.get(cx, 1))?;
    let r = regulate_time(cx, merged, constrain)?;
    create_time(cx, r, None)
}

fn to_string(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let t = this_time(cx, this, "toString")?;
    let o = options_object(cx, args.get(cx, 0))?;
    let (p, mode) = to_string_rounding(cx, o, |_| Ok(()), |_| Ok(()))?;
    let (_, r) = iso::round_time(t, p.increment, p.unit, mode);
    let text = iso::time_string(r, p.precision);
    Ok(cx.string(&text))
}

fn to_json(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let t = this_time(cx, this, "toJSON")?;
    let text = iso::time_string(t, None);
    Ok(cx.string(&text))
}

fn to_locale_string(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    this_time(cx, this, "toLocaleString")?;
    let locales = args.get(cx, 0);
    let options = args.get(cx, 1);
    crate::builtins::intl::date_time_format::temporal_to_locale_string(cx, this, locales, options)
}

fn value_of(cx: &mut Cx<'_>, _this: Value, _args: Args) -> JsResult<Value> {
    Err(value_of_error(cx, "PlainTime"))
}
