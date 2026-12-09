//! `Temporal.Instant`.

use super::iso::{self, RoundingMode, Unit};
use super::round;
use super::*;
use crate::vm::native::Args;

static CONSTRUCTOR: NativeSpec = NativeSpec::constructor("Instant", 1, construct);
static STATICS: &[NativeSpec] = &[
    NativeSpec::function("compare", 2, compare),
    NativeSpec::function("from", 1, from),
    NativeSpec::function("fromEpochMilliseconds", 1, from_epoch_milliseconds),
    NativeSpec::function("fromEpochNanoseconds", 1, from_epoch_nanoseconds),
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
    NativeSpec::function("toZonedDateTimeISO", 1, to_zoned_date_time_iso),
    NativeSpec::function("until", 1, until),
    NativeSpec::function("valueOf", 0, value_of),
];
static GETTER: NativeSpec = NativeSpec::function("", 0, getter);
const NAMES: [&str; 2] = ["epochMilliseconds", "epochNanoseconds"];

pub(super) fn create(cx: &mut Cx<'_>) -> ObjRef {
    let proto = cx.new_object();
    cx.set_intrinsic(Intrinsic::TemporalInstantPrototype, proto);
    let constructor = cx.make_constructor(&CONSTRUCTOR, proto);
    cx.set_intrinsic(Intrinsic::TemporalInstant, constructor);
    cx.define_functions(constructor, STATICS);
    cx.define_functions(proto, PROTOTYPE);
    define_getters(cx, proto, &GETTER, &NAMES);
    define_tag(cx, proto, "Temporal.Instant");
    constructor
}

fn this_ns(cx: &mut Cx<'_>, this: Value, method: &str) -> JsResult<i128> {
    let o = this_of(cx, this, T_INSTANT, &format!("Temporal.Instant.prototype.{method}"))?;
    Ok(read_ns(cx, o))
}

fn construct(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    if !args.is_construct() {
        return Err(cx.type_error("Temporal.Instant must be called with new"));
    }
    let ns = bigint_to_i128(cx, args.get(cx, 0))?;
    match ns {
        Some(ns) if iso::is_valid_epoch_ns(ns) => create_instant(cx, ns, Some(args.new_target)),
        _ => Err(cx.range_error("epoch nanoseconds out of range")),
    }
}

fn getter(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let index = args.captured(cx, 0).as_int().unwrap_or(0) as usize;
    let ns = this_ns(cx, this, NAMES.get(index).copied().unwrap_or(""))?;
    if index == 0 {
        Ok(Value::number(ns.div_euclid(1_000_000) as f64))
    } else {
        bigint_of(cx, ns)
    }
}

fn from(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let ns = to_instant(cx, args.get(cx, 0))?;
    create_instant(cx, ns, None)
}

fn from_epoch_milliseconds(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let v = args.get(cx, 0);
    let n = cx.to_number(v)?;
    if !n.is_finite() || n.trunc() != n {
        return Err(cx.range_error("epoch milliseconds must be an integer"));
    }
    let ns = (n as i128).saturating_mul(1_000_000);
    if n.abs() > 1e16 || !iso::is_valid_epoch_ns(ns) {
        return Err(cx.range_error("epoch milliseconds out of range"));
    }
    create_instant(cx, ns, None)
}

fn from_epoch_nanoseconds(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    match bigint_to_i128(cx, args.get(cx, 0))? {
        Some(ns) if iso::is_valid_epoch_ns(ns) => create_instant(cx, ns, None),
        _ => Err(cx.range_error("epoch nanoseconds out of range")),
    }
}

fn compare(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let a = to_instant(cx, args.get(cx, 0))?;
    let b = to_instant(cx, args.get(cx, 1))?;
    Ok(Value::int(iso::sign(a - b)))
}

fn add_or_subtract(cx: &mut Cx<'_>, this: Value, args: Args, subtract: bool) -> JsResult<Value> {
    let ns = this_ns(cx, this, if subtract { "subtract" } else { "add" })?;
    let mut f = to_duration(cx, args.get(cx, 0))?;
    if subtract {
        negate_fields(&mut f);
    }
    if round::default_largest_unit(&f).is_date() {
        return Err(cx.range_error("cannot add days or larger units to an Instant"));
    }
    let d = round::to_internal_24h(&f);
    let r = round::add_instant(ns, d.time).or_range(cx, "instant out of range")?;
    create_instant(cx, r, None)
}

fn add(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    add_or_subtract(cx, this, args, false)
}

fn subtract(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    add_or_subtract(cx, this, args, true)
}

fn difference(cx: &mut Cx<'_>, this: Value, args: Args, since: bool) -> JsResult<Value> {
    let ns = this_ns(cx, this, if since { "since" } else { "until" })?;
    let other = to_instant(cx, args.get(cx, 0))?;
    let o = options_object(cx, args.get(cx, 1))?;
    let s = difference_settings(cx, since, o, UnitGroup::Time, &[], Unit::Nanosecond, Unit::Second)?;
    let d = round::difference_instant(ns, other, s.increment, s.smallest, s.mode).or_range(cx, "out of range")?;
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

/// The rounding options of `round` (roundingIncrement, roundingMode,
/// smallestUnit), with a string standing for `{ smallestUnit }`.
pub(crate) fn round_options(cx: &mut Cx<'_>, round_to: Value) -> JsResult<(i64, RoundingMode, UnitOpt)> {
    if round_to.is_undefined() {
        return Err(cx.type_error("round requires an options argument"));
    }
    if let Some(s) = round_to.as_string() {
        let text = cx.string_lossy(s);
        let unit = match Unit::from_name(&text) {
            Some(u) => UnitOpt::Unit(u),
            None if text == "auto" => UnitOpt::Auto,
            None => return Err(cx.range_error(&format!("{text} is not a valid value for smallestUnit"))),
        };
        return Ok((1, RoundingMode::HalfExpand, unit));
    }
    let o = options_object(cx, round_to)?;
    let increment = rounding_increment_option(cx, o)?;
    let mode = rounding_mode_option(cx, o, RoundingMode::HalfExpand)?;
    let smallest = unit_option(cx, o, "smallestUnit")?;
    if smallest == UnitOpt::Unset {
        return Err(cx.range_error("smallestUnit is required"));
    }
    Ok((increment, mode, smallest))
}

fn round_method(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let ns = this_ns(cx, this, "round")?;
    let (increment, mode, smallest) = round_options(cx, args.get(cx, 0))?;
    validate_unit(cx, smallest, UnitGroup::Time, &[])?;
    let UnitOpt::Unit(unit) = smallest else {
        return Err(cx.range_error("invalid smallestUnit"));
    };
    let max = iso::NS_PER_DAY / unit.ns();
    validate_increment(cx, increment, max as i64, true)?;
    let r = iso::round_to_increment_as_if_positive(ns, unit.ns() * i128::from(increment), mode);
    create_instant(cx, r, None)
}

fn equals(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let ns = this_ns(cx, this, "equals")?;
    let other = to_instant(cx, args.get(cx, 0))?;
    Ok(Value::boolean(ns == other))
}

/// TemporalInstantToString.
pub(crate) fn instant_string(ns: i128, tz: Option<&str>, precision: iso::Precision) -> String {
    let zone = tz.unwrap_or("UTC");
    let offset = zone::offset_ns(zone, ns);
    let dt = iso::date_time_from_epoch_ns(ns + offset);
    let mut out = format!("{}T{}", iso::date_string(dt.date), iso::time_string(dt.time, precision));
    match tz {
        None => out.push('Z'),
        Some(_) => out.push_str(&iso::offset_string_rounded(offset)),
    }
    out
}

fn to_string(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let ns = this_ns(cx, this, "toString")?;
    let o = options_object(cx, args.get(cx, 0))?;
    let mut tz_value = Value::UNDEFINED;
    let (p, mode) = to_string_rounding(
        cx,
        o,
        |_| Ok(()),
        |cx| {
            tz_value = get_option(cx, o, "timeZone")?;
            Ok(())
        },
    )?;
    let tz = if tz_value.is_undefined() {
        None
    } else {
        Some(to_tz_identifier(cx, tz_value)?)
    };
    let rounded = iso::round_to_increment_as_if_positive(ns, p.unit.ns() * p.increment, mode);
    if !iso::is_valid_epoch_ns(rounded) {
        return Err(cx.range_error("instant out of range"));
    }
    let text = instant_string(rounded, tz.as_deref(), p.precision);
    Ok(cx.string(&text))
}

fn to_json(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let ns = this_ns(cx, this, "toJSON")?;
    let text = instant_string(ns, None, None);
    Ok(cx.string(&text))
}

fn to_locale_string(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    this_ns(cx, this, "toLocaleString")?;
    let locales = args.get(cx, 0);
    let options = args.get(cx, 1);
    crate::builtins::intl::date_time_format::temporal_to_locale_string(cx, this, locales, options)
}

fn to_zoned_date_time_iso(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let ns = this_ns(cx, this, "toZonedDateTimeISO")?;
    let tz = to_tz_identifier(cx, args.get(cx, 0))?;
    create_zoned(cx, ns, &tz, Calendar::Iso8601, None)
}

fn value_of(cx: &mut Cx<'_>, _this: Value, _args: Args) -> JsResult<Value> {
    Err(value_of_error(cx, "Instant"))
}
