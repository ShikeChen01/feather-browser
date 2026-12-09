//! `Temporal` (the Temporal proposal, test262 feature `Temporal`): the
//! namespace object, its constructors, and what they share: the layout of
//! Temporal objects, options, property bags, and the conversions
//! (ToTemporalDate and the like).
//!
//! Supports all 16 canonical ECMA-402 / Temporal calendars. Every Temporal
//! object is a `Kind::Temporal` object whose slot 0 is its type tag and whose
//! other slots hold its fields as numbers (a zoned date-time also holds its
//! time zone identifier as a string; calendared types store their `Calendar`
//! tag in their last slot). Conversions return Rust records, so no Temporal
//! object is ever held while script runs.

pub(crate) mod calendar;
mod date;
mod datetime;
mod duration;
pub(crate) mod iso;
mod instant;
mod month_day;
mod now;
mod parse;
mod round;
mod time;
mod year_month;
mod zone;
mod zoned;

use super::define_tag;
use crate::heap::Kind;
use crate::heap::shape::ATTR_CONFIGURABLE;
use crate::value::{ObjRef, Value};
use crate::vm::convert::Hint;
use crate::vm::native::NativeSpec;
use crate::vm::{Cx, Intrinsic, JsResult, Thrown};
pub(crate) use calendar::Calendar;
use iso::{IsoDate, IsoDateTime, Precision, RoundingMode, Time, Unit};
use parse::{Goal, TzId};
use zone::Disambiguation;

pub(crate) const T_DURATION: i32 = 1;
pub(crate) const T_INSTANT: i32 = 2;
pub(crate) const T_DATE: i32 = 3;
pub(crate) const T_TIME: i32 = 4;
pub(crate) const T_DATE_TIME: i32 = 5;
pub(crate) const T_YEAR_MONTH: i32 = 6;
pub(crate) const T_MONTH_DAY: i32 = 7;
pub(crate) const T_ZONED: i32 = 8;

pub(super) fn create(cx: &mut Cx<'_>) {
    let temporal = cx.new_object();
    cx.set_intrinsic(Intrinsic::Temporal, temporal);
    define_tag(cx, temporal, "Temporal");
    type MakeClass = fn(&mut Cx<'_>) -> ObjRef;
    let classes: [(&str, MakeClass); 8] = [
        ("Duration", duration::create),
        ("Instant", instant::create),
        ("PlainDate", date::create),
        ("PlainDateTime", datetime::create),
        ("PlainMonthDay", month_day::create),
        ("PlainTime", time::create),
        ("PlainYearMonth", year_month::create),
        ("ZonedDateTime", zoned::create),
    ];
    for (name, make) in classes {
        let constructor = make(cx);
        cx.define_value(
            temporal,
            name,
            Value::object(constructor),
            crate::heap::shape::ATTR_HIDDEN,
        );
    }
    let now = now::create(cx);
    cx.define_value(
        temporal,
        "Now",
        Value::object(now),
        crate::heap::shape::ATTR_HIDDEN,
    );
}

/// Defines getters `names[i]` on `proto`, all `spec` with captured index i.
pub(crate) fn define_getters(cx: &mut Cx<'_>, proto: ObjRef, spec: &'static NativeSpec, names: &[&str]) {
    for (i, name) in names.iter().enumerate() {
        let f = cx.native_function_with(spec, &format!("get {name}"), &[Value::int(i as i32)]);
        let key = cx.key(name);
        cx.define_accessor_direct(proto, key, Value::object(f), Value::UNDEFINED, ATTR_CONFIGURABLE);
    }
}

// ----- errors -----

pub(crate) trait OrRange<T> {
    fn or_range(self, cx: &mut Cx<'_>, message: &str) -> JsResult<T>;
}

impl<T> OrRange<T> for Result<T, ()> {
    fn or_range(self, cx: &mut Cx<'_>, message: &str) -> JsResult<T> {
        self.map_err(|()| cx.range_error(message))
    }
}

impl<T> OrRange<T> for Option<T> {
    fn or_range(self, cx: &mut Cx<'_>, message: &str) -> JsResult<T> {
        self.ok_or_else(|| cx.range_error(message))
    }
}

// ----- objects -----

/// The Temporal object `value` is, if its tag is `tag`.
pub(crate) fn as_temporal(cx: &Cx<'_>, value: Value, tag: i32) -> Option<ObjRef> {
    let o = value.as_object()?;
    let heap = &cx.agent.heap;
    if heap.kind(o) != Kind::Temporal {
        return None;
    }
    (heap.slot(o, 0).as_int() == Some(tag)).then_some(o)
}

/// The tag of a Temporal object.
pub(crate) fn tag_of(cx: &Cx<'_>, value: Value) -> Option<i32> {
    let o = value.as_object()?;
    let heap = &cx.agent.heap;
    if heap.kind(o) != Kind::Temporal {
        return None;
    }
    heap.slot(o, 0).as_int()
}

/// `this` as a Temporal object of `tag`, or a TypeError.
pub(crate) fn this_of(cx: &mut Cx<'_>, this: Value, tag: i32, method: &str) -> JsResult<ObjRef> {
    match as_temporal(cx, this, tag) {
        Some(o) => Ok(o),
        None => Err(cx.type_error(&format!("{method} called on an incompatible receiver"))),
    }
}

fn int_slot(cx: &Cx<'_>, o: ObjRef, i: usize) -> i64 {
    let v = cx.agent.heap.slot(o, i);
    match v.as_int() {
        Some(n) => i64::from(n),
        None => v.as_number().unwrap_or(0.0) as i64,
    }
}

pub(crate) fn read_date(cx: &Cx<'_>, o: ObjRef) -> IsoDate {
    IsoDate {
        year: int_slot(cx, o, 1),
        month: int_slot(cx, o, 2) as u8,
        day: int_slot(cx, o, 3) as u8,
    }
}

fn read_time_at(cx: &Cx<'_>, o: ObjRef, base: usize) -> Time {
    Time {
        hour: int_slot(cx, o, base) as u8,
        minute: int_slot(cx, o, base + 1) as u8,
        second: int_slot(cx, o, base + 2) as u8,
        millisecond: int_slot(cx, o, base + 3) as u16,
        microsecond: int_slot(cx, o, base + 4) as u16,
        nanosecond: int_slot(cx, o, base + 5) as u16,
    }
}

pub(crate) fn read_time(cx: &Cx<'_>, o: ObjRef) -> Time {
    read_time_at(cx, o, 1)
}

pub(crate) fn read_date_time(cx: &Cx<'_>, o: ObjRef) -> IsoDateTime {
    IsoDateTime {
        date: read_date(cx, o),
        time: read_time_at(cx, o, 4),
    }
}

pub(crate) fn read_ns(cx: &Cx<'_>, o: ObjRef) -> i128 {
    let hi = cx.agent.heap.slot(o, 1).as_number().unwrap_or(0.0) as i128;
    let lo = int_slot(cx, o, 2) as i128;
    hi * 1_000_000_000 + lo
}

pub(crate) fn read_calendar(cx: &Cx<'_>, o: ObjRef) -> Calendar {
    let slot = match cx.agent.heap.slot(o, 0).as_int() {
        Some(T_DATE_TIME) => 10,
        Some(T_DATE | T_YEAR_MONTH | T_MONTH_DAY | T_ZONED) => 4,
        _ => return Calendar::Iso8601,
    };
    Calendar::from_slot(cx.agent.heap.slot(o, slot).as_int().unwrap_or(0))
}

pub(crate) fn read_zoned(cx: &mut Cx<'_>, o: ObjRef) -> (i128, String, Calendar) {
    let ns = read_ns(cx, o);
    let tz = cx.agent.heap.slot(o, 3);
    let tz = match tz.as_string() {
        Some(s) => cx.string_lossy(s),
        None => "UTC".to_string(),
    };
    let cal = read_calendar(cx, o);
    (ns, tz, cal)
}

pub(crate) fn read_duration(cx: &Cx<'_>, o: ObjRef) -> round::Fields {
    let mut f = [0.0; 10];
    for (k, v) in f.iter_mut().enumerate() {
        *v = cx.agent.heap.slot(o, 1 + k).as_number().unwrap_or(0.0);
    }
    f
}

/// A new Temporal object: the prototype from `new_target` (or the
/// intrinsic), the tag, then `values`.
fn new_temporal(
    cx: &mut Cx<'_>,
    new_target: Option<Value>,
    proto: Intrinsic,
    tag: i32,
    values: &[Value],
) -> JsResult<Value> {
    let proto = match new_target {
        Some(nt) => cx.prototype_from_constructor(nt, proto)?,
        None => cx.intrinsic(proto),
    };
    let o = cx.new_object_of(Kind::Temporal, Value::object(proto), 1 + values.len());
    let heap = &mut cx.agent.heap;
    heap.set_slot(o, 0, Value::int(tag));
    for (k, v) in values.iter().enumerate() {
        heap.set_slot(o, 1 + k, *v);
    }
    Ok(Value::object(o))
}

fn date_values(d: IsoDate) -> [Value; 3] {
    [
        Value::int(d.year as i32),
        Value::int(i32::from(d.month)),
        Value::int(i32::from(d.day)),
    ]
}

fn time_values(t: Time) -> [Value; 6] {
    [
        Value::int(i32::from(t.hour)),
        Value::int(i32::from(t.minute)),
        Value::int(i32::from(t.second)),
        Value::int(i32::from(t.millisecond)),
        Value::int(i32::from(t.microsecond)),
        Value::int(i32::from(t.nanosecond)),
    ]
}

fn cal_value(cal: Calendar) -> Value {
    Value::int(i32::from(cal as u8))
}

/// CreateTemporalDate.
pub(crate) fn create_date(cx: &mut Cx<'_>, d: IsoDate, cal: Calendar, nt: Option<Value>) -> JsResult<Value> {
    if !iso::date_within_limits(d) {
        return Err(cx.range_error("date outside of the supported range"));
    }
    let dv = date_values(d);
    new_temporal(
        cx,
        nt,
        Intrinsic::TemporalPlainDatePrototype,
        T_DATE,
        &[dv[0], dv[1], dv[2], cal_value(cal)],
    )
}

/// CreateTemporalTime.
pub(crate) fn create_time(cx: &mut Cx<'_>, t: Time, nt: Option<Value>) -> JsResult<Value> {
    new_temporal(cx, nt, Intrinsic::TemporalPlainTimePrototype, T_TIME, &time_values(t))
}

/// CreateTemporalDateTime.
pub(crate) fn create_date_time(
    cx: &mut Cx<'_>,
    dt: IsoDateTime,
    cal: Calendar,
    nt: Option<Value>,
) -> JsResult<Value> {
    if !iso::date_time_within_limits(dt) {
        return Err(cx.range_error("date-time outside of the supported range"));
    }
    let d = date_values(dt.date);
    let t = time_values(dt.time);
    let values = [d[0], d[1], d[2], t[0], t[1], t[2], t[3], t[4], t[5], cal_value(cal)];
    new_temporal(cx, nt, Intrinsic::TemporalPlainDateTimePrototype, T_DATE_TIME, &values)
}

/// CreateTemporalYearMonth.
pub(crate) fn create_year_month(cx: &mut Cx<'_>, d: IsoDate, cal: Calendar, nt: Option<Value>) -> JsResult<Value> {
    if !iso::year_month_within_limits(d.year, d.month) {
        return Err(cx.range_error("year-month outside of the supported range"));
    }
    let dv = date_values(d);
    new_temporal(
        cx,
        nt,
        Intrinsic::TemporalPlainYearMonthPrototype,
        T_YEAR_MONTH,
        &[dv[0], dv[1], dv[2], cal_value(cal)],
    )
}

/// CreateTemporalMonthDay.
pub(crate) fn create_month_day(cx: &mut Cx<'_>, d: IsoDate, cal: Calendar, nt: Option<Value>) -> JsResult<Value> {
    if !iso::date_within_limits(d) {
        return Err(cx.range_error("month-day outside of the supported range"));
    }
    let dv = date_values(d);
    new_temporal(
        cx,
        nt,
        Intrinsic::TemporalPlainMonthDayPrototype,
        T_MONTH_DAY,
        &[dv[0], dv[1], dv[2], cal_value(cal)],
    )
}

fn ns_values(ns: i128) -> [Value; 2] {
    [
        Value::number(ns.div_euclid(1_000_000_000) as f64),
        Value::int(ns.rem_euclid(1_000_000_000) as i32),
    ]
}

/// CreateTemporalInstant.
pub(crate) fn create_instant(cx: &mut Cx<'_>, ns: i128, nt: Option<Value>) -> JsResult<Value> {
    if !iso::is_valid_epoch_ns(ns) {
        return Err(cx.range_error("instant outside of the supported range"));
    }
    new_temporal(cx, nt, Intrinsic::TemporalInstantPrototype, T_INSTANT, &ns_values(ns))
}

/// CreateTemporalZonedDateTime.
pub(crate) fn create_zoned(
    cx: &mut Cx<'_>,
    ns: i128,
    tz: &str,
    cal: Calendar,
    nt: Option<Value>,
) -> JsResult<Value> {
    if !iso::is_valid_epoch_ns(ns) {
        return Err(cx.range_error("instant outside of the supported range"));
    }
    let tzv = cx.string(tz);
    cx.root(tzv);
    let [hi, lo] = ns_values(ns);
    new_temporal(
        cx,
        nt,
        Intrinsic::TemporalZonedDateTimePrototype,
        T_ZONED,
        &[hi, lo, tzv, cal_value(cal)],
    )
}

/// CreateTemporalDuration.
pub(crate) fn create_duration(cx: &mut Cx<'_>, f: &round::Fields, nt: Option<Value>) -> JsResult<Value> {
    if !round::is_valid(f) {
        return Err(cx.range_error("invalid duration"));
    }
    let mut values = [Value::int(0); 10];
    for (k, v) in values.iter_mut().enumerate() {
        let x = if f[k] == 0.0 { 0.0 } else { f[k] };
        *v = Value::number(x);
    }
    new_temporal(cx, nt, Intrinsic::TemporalDurationPrototype, T_DURATION, &values)
}

/// ns as a BigInt value.
pub(crate) fn bigint_of(cx: &mut Cx<'_>, ns: i128) -> JsResult<Value> {
    match feather_bigint::BigInt::parse_str(&ns.to_string()) {
        Ok(b) => Ok(cx.alloc_bigint(b)),
        Err(e) => Err(cx.bigint_error(e)),
    }
}

/// A BigInt value as i128, if it fits (anything that does not is out of
/// every Temporal range).
pub(crate) fn bigint_to_i128(cx: &mut Cx<'_>, value: Value) -> JsResult<Option<i128>> {
    let b = cx.to_bigint(value)?;
    let text = cx.agent.heap.bigint(b).to_decimal_string();
    Ok(text.parse::<i128>().ok())
}

// ----- numbers -----

/// ToIntegerWithTruncation.
pub(crate) fn to_integer_with_truncation(cx: &mut Cx<'_>, v: Value) -> JsResult<f64> {
    let n = cx.to_number(v)?;
    if !n.is_finite() {
        return Err(cx.range_error("value must be a finite number"));
    }
    let t = n.trunc();
    Ok(if t == 0.0 { 0.0 } else { t })
}

/// ToPositiveIntegerWithTruncation.
pub(crate) fn to_positive_integer(cx: &mut Cx<'_>, v: Value) -> JsResult<f64> {
    let n = to_integer_with_truncation(cx, v)?;
    if n <= 0.0 {
        return Err(cx.range_error("value must be a positive integer"));
    }
    Ok(n)
}

/// ToIntegerIfIntegral.
pub(crate) fn to_integer_if_integral(cx: &mut Cx<'_>, v: Value) -> JsResult<f64> {
    let n = cx.to_number(v)?;
    if !n.is_finite() || n.trunc() != n {
        return Err(cx.range_error("value must be an integer"));
    }
    Ok(if n == 0.0 { 0.0 } else { n })
}

// ----- options -----

/// GetOptionsObject: `None` stands for a fresh empty object.
pub(crate) fn options_object(cx: &mut Cx<'_>, v: Value) -> JsResult<Option<ObjRef>> {
    if v.is_undefined() {
        return Ok(None);
    }
    match v.as_object() {
        Some(o) => Ok(Some(o)),
        None => Err(cx.type_error("options must be an object or undefined")),
    }
}

pub(crate) fn get_option(cx: &mut Cx<'_>, o: Option<ObjRef>, name: &str) -> JsResult<Value> {
    match o {
        Some(o) => cx.get_named(o, name),
        None => Ok(Value::UNDEFINED),
    }
}

/// GetOption of type string with allowed values.
pub(crate) fn string_option(
    cx: &mut Cx<'_>,
    o: Option<ObjRef>,
    name: &str,
    allowed: &[&str],
) -> JsResult<Option<String>> {
    let v = get_option(cx, o, name)?;
    if v.is_undefined() {
        return Ok(None);
    }
    let s = cx.to_rust_string(v)?;
    if !allowed.is_empty() && !allowed.contains(&s.as_str()) {
        return Err(cx.range_error(&format!("{s} is not a valid value for {name}")));
    }
    Ok(Some(s))
}

/// GetTemporalOverflowOption: true for constrain.
pub(crate) fn overflow_option(cx: &mut Cx<'_>, o: Option<ObjRef>) -> JsResult<bool> {
    Ok(string_option(cx, o, "overflow", &["constrain", "reject"])?.as_deref() != Some("reject"))
}

/// GetOptionsObject then GetTemporalOverflowOption.
pub(crate) fn read_overflow(cx: &mut Cx<'_>, options: Value) -> JsResult<bool> {
    let o = options_object(cx, options)?;
    overflow_option(cx, o)
}

pub(crate) fn disambiguation_option(cx: &mut Cx<'_>, o: Option<ObjRef>) -> JsResult<Disambiguation> {
    Ok(
        match string_option(cx, o, "disambiguation", &["compatible", "earlier", "later", "reject"])?
            .as_deref()
        {
            Some("earlier") => Disambiguation::Earlier,
            Some("later") => Disambiguation::Later,
            Some("reject") => Disambiguation::Reject,
            _ => Disambiguation::Compatible,
        },
    )
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum OffsetOption {
    Prefer,
    Use,
    Ignore,
    Reject,
}

pub(crate) fn offset_option(cx: &mut Cx<'_>, o: Option<ObjRef>, fallback: OffsetOption) -> JsResult<OffsetOption> {
    Ok(
        match string_option(cx, o, "offset", &["prefer", "use", "ignore", "reject"])?.as_deref() {
            Some("prefer") => OffsetOption::Prefer,
            Some("use") => OffsetOption::Use,
            Some("ignore") => OffsetOption::Ignore,
            Some("reject") => OffsetOption::Reject,
            _ => fallback,
        },
    )
}

pub(crate) fn rounding_mode_option(cx: &mut Cx<'_>, o: Option<ObjRef>, fallback: RoundingMode) -> JsResult<RoundingMode> {
    let allowed = [
        "ceil",
        "floor",
        "expand",
        "trunc",
        "halfCeil",
        "halfFloor",
        "halfExpand",
        "halfTrunc",
        "halfEven",
    ];
    Ok(match string_option(cx, o, "roundingMode", &allowed)? {
        Some(s) => RoundingMode::from_name(&s).unwrap_or(fallback),
        None => fallback,
    })
}

/// GetRoundingIncrementOption.
pub(crate) fn rounding_increment_option(cx: &mut Cx<'_>, o: Option<ObjRef>) -> JsResult<i64> {
    let v = get_option(cx, o, "roundingIncrement")?;
    if v.is_undefined() {
        return Ok(1);
    }
    let n = to_integer_with_truncation(cx, v)?;
    if !(1.0..=1e9).contains(&n) {
        return Err(cx.range_error("roundingIncrement out of range"));
    }
    Ok(n as i64)
}

/// ValidateTemporalRoundingIncrement.
pub(crate) fn validate_increment(cx: &mut Cx<'_>, increment: i64, dividend: i64, inclusive: bool) -> JsResult<()> {
    let max = if inclusive { dividend } else { dividend - 1 };
    if increment > max || dividend % increment != 0 {
        return Err(cx.range_error("invalid roundingIncrement"));
    }
    Ok(())
}

/// GetTemporalFractionalSecondDigitsOption: `None` is auto.
pub(crate) fn fractional_digits_option(cx: &mut Cx<'_>, o: Option<ObjRef>) -> JsResult<Option<u8>> {
    let v = get_option(cx, o, "fractionalSecondDigits")?;
    if v.is_undefined() {
        return Ok(None);
    }
    let Some(n) = v.as_number() else {
        let s = cx.to_rust_string(v)?;
        if s != "auto" {
            return Err(cx.range_error("invalid fractionalSecondDigits"));
        }
        return Ok(None);
    };
    if !n.is_finite() {
        return Err(cx.range_error("invalid fractionalSecondDigits"));
    }
    let d = n.floor();
    if !(0.0..=9.0).contains(&d) {
        return Err(cx.range_error("fractionalSecondDigits out of range"));
    }
    Ok(Some(d as u8))
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum UnitOpt {
    Unset,
    Auto,
    Unit(Unit),
}

/// GetTemporalUnitValuedOption (without a required default).
pub(crate) fn unit_option(cx: &mut Cx<'_>, o: Option<ObjRef>, name: &str) -> JsResult<UnitOpt> {
    let v = get_option(cx, o, name)?;
    if v.is_undefined() {
        return Ok(UnitOpt::Unset);
    }
    let s = cx.to_rust_string(v)?;
    if s == "auto" {
        return Ok(UnitOpt::Auto);
    }
    match Unit::from_name(&s) {
        Some(u) => Ok(UnitOpt::Unit(u)),
        None => Err(cx.range_error(&format!("{s} is not a valid value for {name}"))),
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum UnitGroup {
    Date,
    Time,
    DateTime,
}

/// ValidateTemporalUnitValue: `extra` lists what is also allowed
/// (`Auto`, or a unit outside the group).
pub(crate) fn validate_unit(cx: &mut Cx<'_>, value: UnitOpt, group: UnitGroup, extra: &[UnitOpt]) -> JsResult<()> {
    if value == UnitOpt::Unset || extra.contains(&value) {
        return Ok(());
    }
    let ok = match value {
        UnitOpt::Unit(u) => match group {
            UnitGroup::DateTime => true,
            UnitGroup::Date => u.is_date(),
            UnitGroup::Time => !u.is_date(),
        },
        _ => false,
    };
    if ok {
        Ok(())
    } else {
        Err(cx.range_error("invalid unit for this operation"))
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum ShowCalendar {
    Auto,
    Always,
    Never,
    Critical,
}

pub(crate) fn show_calendar_option(cx: &mut Cx<'_>, o: Option<ObjRef>) -> JsResult<ShowCalendar> {
    Ok(
        match string_option(cx, o, "calendarName", &["auto", "always", "never", "critical"])?.as_deref() {
            Some("always") => ShowCalendar::Always,
            Some("never") => ShowCalendar::Never,
            Some("critical") => ShowCalendar::Critical,
            _ => ShowCalendar::Auto,
        },
    )
}

/// FormatCalendarAnnotation.
pub(crate) fn calendar_annotation(cal: Calendar, show: ShowCalendar) -> String {
    match show {
        ShowCalendar::Never => String::new(),
        ShowCalendar::Auto if cal == Calendar::Iso8601 => String::new(),
        ShowCalendar::Auto | ShowCalendar::Always => format!("[u-ca={}]", cal.id()),
        ShowCalendar::Critical => format!("[!u-ca={}]", cal.id()),
    }
}

/// ToSecondsStringPrecisionRecord.
pub(crate) struct SecondsPrecision {
    pub precision: Precision,
    pub unit: Unit,
    pub increment: i128,
}

pub(crate) fn seconds_precision(smallest: UnitOpt, digits: Option<u8>) -> SecondsPrecision {
    let (precision, unit, increment) = match smallest {
        UnitOpt::Unit(Unit::Minute) => (iso::MINUTE_PRECISION, Unit::Minute, 1),
        UnitOpt::Unit(Unit::Second) => (Some(0), Unit::Second, 1),
        UnitOpt::Unit(Unit::Millisecond) => (Some(3), Unit::Millisecond, 1),
        UnitOpt::Unit(Unit::Microsecond) => (Some(6), Unit::Microsecond, 1),
        UnitOpt::Unit(Unit::Nanosecond) => (Some(9), Unit::Nanosecond, 1),
        _ => match digits {
            None => (None, Unit::Nanosecond, 1),
            Some(0) => (Some(0), Unit::Second, 1),
            Some(d @ 1..=3) => (Some(d as i8), Unit::Millisecond, 10i128.pow(3 - u32::from(d))),
            Some(d @ 4..=6) => (Some(d as i8), Unit::Microsecond, 10i128.pow(6 - u32::from(d))),
            Some(d) => (Some(d as i8), Unit::Nanosecond, 10i128.pow(9 - u32::from(d.min(9)))),
        },
    };
    SecondsPrecision {
        precision,
        unit,
        increment,
    }
}

/// The options of a `toString` that rounds a time: fractionalSecondDigits,
/// (`between`), roundingMode, smallestUnit, (`after`), then the checks of
/// smallestUnit for a time.
pub(crate) fn to_string_rounding(
    cx: &mut Cx<'_>,
    o: Option<ObjRef>,
    between: impl FnOnce(&mut Cx<'_>) -> JsResult<()>,
    after: impl FnOnce(&mut Cx<'_>) -> JsResult<()>,
) -> JsResult<(SecondsPrecision, RoundingMode)> {
    let digits = fractional_digits_option(cx, o)?;
    between(cx)?;
    let mode = rounding_mode_option(cx, o, RoundingMode::Trunc)?;
    let smallest = unit_option(cx, o, "smallestUnit")?;
    after(cx)?;
    validate_unit(cx, smallest, UnitGroup::Time, &[])?;
    if smallest == UnitOpt::Unit(Unit::Hour) {
        return Err(cx.range_error("smallestUnit must not be hour"));
    }
    Ok((seconds_precision(smallest, digits), mode))
}

// ----- calendars and time zones -----

/// CanonicalizeCalendar.
pub(crate) fn canonicalize_calendar(cx: &mut Cx<'_>, id: &str) -> JsResult<Calendar> {
    match Calendar::from_id(id) {
        Some(cal) => Ok(cal),
        None => Err(cx.range_error(&format!("unsupported calendar {id}"))),
    }
}

/// The calendar argument of a constructor: undefined or a calendar id.
pub(crate) fn constructor_calendar(cx: &mut Cx<'_>, v: Value) -> JsResult<Calendar> {
    if v.is_undefined() {
        return Ok(Calendar::Iso8601);
    }
    let Some(s) = v.as_string() else {
        return Err(cx.type_error("calendar must be a string"));
    };
    let s = cx.string_lossy(s);
    canonicalize_calendar(cx, &s)
}

fn has_calendar(tag: i32) -> bool {
    matches!(tag, T_DATE | T_DATE_TIME | T_YEAR_MONTH | T_MONTH_DAY | T_ZONED)
}

/// ToTemporalCalendarIdentifier.
pub(crate) fn to_calendar_identifier(cx: &mut Cx<'_>, v: Value) -> JsResult<Calendar> {
    if let Some(o) = v.as_object()
        && let Some(tag) = tag_of(cx, v)
        && has_calendar(tag)
    {
        return Ok(read_calendar(cx, o));
    }
    let Some(s) = v.as_string() else {
        return Err(cx.type_error("calendar must be a string"));
    };
    let s = cx.string_lossy(s);
    let all = [
        Goal::Zoned,
        Goal::DateTime,
        Goal::Instant,
        Goal::Time,
        Goal::MonthDay,
        Goal::YearMonth,
    ];
    let id = match parse::parse_iso(&s, &all) {
        Some(p) => p.calendar.unwrap_or_else(|| "iso8601".to_string()),
        None => s,
    };
    canonicalize_calendar(cx, &id)
}

/// GetTemporalCalendarIdentifierWithISODefault.
pub(crate) fn calendar_with_iso_default(cx: &mut Cx<'_>, item: ObjRef) -> JsResult<Calendar> {
    if let Some(tag) = tag_of(cx, Value::object(item))
        && has_calendar(tag)
    {
        return Ok(read_calendar(cx, item));
    }
    let v = cx.get_named(item, "calendar")?;
    if v.is_undefined() {
        return Ok(Calendar::Iso8601);
    }
    to_calendar_identifier(cx, v)
}

/// ParseTemporalTimeZoneString.
fn parse_tz_string(s: &str) -> Option<TzId> {
    if let Some(id) = parse::parse_tz_identifier(s) {
        return Some(id);
    }
    let all = [
        Goal::Zoned,
        Goal::DateTime,
        Goal::Instant,
        Goal::Time,
        Goal::MonthDay,
        Goal::YearMonth,
    ];
    let p = parse::parse_iso(s, &all)?;
    if let Some(a) = p.tz_annotation {
        return parse::parse_tz_identifier(&a);
    }
    if p.z {
        return parse::parse_tz_identifier("UTC");
    }
    if let Some((text, _)) = p.offset {
        return parse::parse_tz_identifier(&text);
    }
    None
}

/// A parsed time zone identifier as a Temporal object keeps it.
pub(crate) fn tz_from_parsed(cx: &mut Cx<'_>, id: TzId) -> JsResult<String> {
    match id {
        TzId::OffsetMinutes(m) => Ok(zone::format_offset_minutes(m)),
        TzId::Name(name) => match crate::builtins::timezone::available_named_zone(&name) {
            Some((identifier, _)) => Ok(identifier),
            None => Err(cx.range_error(&format!("unknown time zone {name}"))),
        },
    }
}

/// ToTemporalTimeZoneIdentifier.
pub(crate) fn to_tz_identifier(cx: &mut Cx<'_>, v: Value) -> JsResult<String> {
    if let Some(o) = as_temporal(cx, v, T_ZONED) {
        return Ok(read_zoned(cx, o).1);
    }
    let Some(s) = v.as_string() else {
        return Err(cx.type_error("time zone must be a string"));
    };
    let s = cx.string_lossy(s);
    let Some(id) = parse_tz_string(&s) else {
        return Err(cx.range_error(&format!("invalid time zone {s}")));
    };
    tz_from_parsed(cx, id)
}

/// TimeZoneEquals.
pub(crate) fn tz_equals(a: &str, b: &str) -> bool {
    if a == b {
        return true;
    }
    if zone::is_offset_zone(a) || zone::is_offset_zone(b) {
        return false;
    }
    let pa = crate::builtins::timezone::available_named_zone(a).map(|r| r.1);
    let pb = crate::builtins::timezone::available_named_zone(b).map(|r| r.1);
    pa.is_some() && pa == pb
}

// ----- property bags -----

pub(crate) const F_YEAR: u16 = 1;
pub(crate) const F_MONTH: u16 = 2;
pub(crate) const F_MONTH_CODE: u16 = 4;
pub(crate) const F_DAY: u16 = 8;
pub(crate) const F_HOUR: u16 = 16;
pub(crate) const F_MINUTE: u16 = 32;
pub(crate) const F_SECOND: u16 = 64;
pub(crate) const F_MS: u16 = 128;
pub(crate) const F_US: u16 = 256;
pub(crate) const F_NS: u16 = 512;
pub(crate) const F_OFFSET: u16 = 1024;
pub(crate) const F_TIME_ZONE: u16 = 2048;
pub(crate) const F_ERA: u16 = 4096;
pub(crate) const F_ERA_YEAR: u16 = 8192;
pub(crate) const F_DATE: u16 = F_YEAR | F_MONTH | F_MONTH_CODE | F_DAY;
pub(crate) const F_TIME: u16 = F_HOUR | F_MINUTE | F_SECOND | F_MS | F_US | F_NS;

/// A Calendar Fields Record.
#[derive(Clone, Debug, Default)]
pub(crate) struct Fields {
    pub year: Option<f64>,
    pub era: Option<String>,
    pub era_year: Option<f64>,
    pub month: Option<f64>,
    /// The month number and leap flag of a month code.
    pub month_code: Option<(u8, bool)>,
    pub day: Option<f64>,
    pub time: [Option<f64>; 6],
    pub offset: Option<String>,
    pub time_zone: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Required {
    Partial,
    List(u16),
}

/// The fields in the order PrepareCalendarFields reads them (alphabetical).
const FIELD_ORDER: [(&str, u16); 14] = [
    ("day", F_DAY),
    ("era", F_ERA),
    ("eraYear", F_ERA_YEAR),
    ("hour", F_HOUR),
    ("microsecond", F_US),
    ("millisecond", F_MS),
    ("minute", F_MINUTE),
    ("month", F_MONTH),
    ("monthCode", F_MONTH_CODE),
    ("nanosecond", F_NS),
    ("offset", F_OFFSET),
    ("second", F_SECOND),
    ("timeZone", F_TIME_ZONE),
    ("year", F_YEAR),
];

fn time_index(flag: u16) -> usize {
    match flag {
        F_HOUR => 0,
        F_MINUTE => 1,
        F_SECOND => 2,
        F_MS => 3,
        F_US => 4,
        _ => 5,
    }
}

/// ToMonthCode's syntax: the month number and the leap flag.
fn parse_month_code(s: &str) -> Option<(u8, bool)> {
    let b = s.as_bytes();
    if !(b.len() == 3 || b.len() == 4) || b[0] != b'M' || !b[1].is_ascii_digit() || !b[2].is_ascii_digit() {
        return None;
    }
    let leap = b.len() == 4;
    if leap && b[3] != b'L' {
        return None;
    }
    let n = (b[1] - b'0') * 10 + (b[2] - b'0');
    if n == 0 && !leap {
        return None;
    }
    Some((n, leap))
}

/// PrepareCalendarFields.
pub(crate) fn prepare_fields(
    cx: &mut Cx<'_>,
    cal: Calendar,
    obj: ObjRef,
    names: u16,
    required: Required,
) -> JsResult<Fields> {
    let names = if cal.has_eras() && (names & F_YEAR != 0) {
        names | F_ERA | F_ERA_YEAR
    } else {
        names
    };
    let mut f = Fields::default();
    let mut any = false;
    for (name, flag) in FIELD_ORDER {
        if names & flag == 0 {
            continue;
        }
        let v = cx.get_named(obj, name)?;
        if !v.is_undefined() {
            any = true;
            match flag {
                F_YEAR => f.year = Some(to_integer_with_truncation(cx, v)?),
                F_ERA => {
                    let p = cx.to_primitive(v, Hint::String)?;
                    let Some(s) = p.as_string() else {
                        return Err(cx.type_error("era must be a string"));
                    };
                    f.era = Some(cx.string_lossy(s));
                }
                F_ERA_YEAR => f.era_year = Some(to_integer_with_truncation(cx, v)?),
                F_MONTH => f.month = Some(to_positive_integer(cx, v)?),
                F_DAY => f.day = Some(to_positive_integer(cx, v)?),
                F_MONTH_CODE => {
                    let p = cx.to_primitive(v, Hint::String)?;
                    let Some(s) = p.as_string() else {
                        return Err(cx.type_error("monthCode must be a string"));
                    };
                    let s = cx.string_lossy(s);
                    match parse_month_code(&s) {
                        Some(mc) => f.month_code = Some(mc),
                        None => return Err(cx.range_error(&format!("invalid monthCode {s}"))),
                    }
                }
                F_OFFSET => {
                    let p = cx.to_primitive(v, Hint::String)?;
                    let Some(s) = p.as_string() else {
                        return Err(cx.type_error("offset must be a string"));
                    };
                    let s = cx.string_lossy(s);
                    if parse::parse_offset(&s).is_none() {
                        return Err(cx.range_error(&format!("invalid offset {s}")));
                    }
                    f.offset = Some(s);
                }
                F_TIME_ZONE => f.time_zone = Some(to_tz_identifier(cx, v)?),
                _ => f.time[time_index(flag)] = Some(to_integer_with_truncation(cx, v)?),
            }
        } else if let Required::List(req) = required {
            if req & flag != 0 {
                return Err(cx.type_error(&format!("missing required property {name}")));
            }
            if flag & F_TIME != 0 {
                f.time[time_index(flag)] = Some(0.0);
            }
        }
    }
    if required == Required::Partial && !any {
        return Err(cx.type_error("no recognized properties"));
    }
    Ok(f)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum FieldsType {
    Date,
    YearMonth,
    MonthDay,
}

/// CalendarResolveFields (validates all TypeErrors before any RangeErrors).
pub(crate) fn resolve_fields(cx: &mut Cx<'_>, cal: Calendar, f: &mut Fields, ty: FieldsType) -> JsResult<()> {
    // 1. Type validation (TypeError before RangeError).
    if cal.has_eras() && f.era.is_some() != f.era_year.is_some() {
        return Err(cx.type_error("era and eraYear must both be provided"));
    }
    let has_year = f.year.is_some() || (cal.has_eras() && f.era.is_some() && f.era_year.is_some());
    let needs_year =
        matches!(ty, FieldsType::Date | FieldsType::YearMonth) || (cal != Calendar::Iso8601 && f.month.is_some());
    if needs_year && !has_year {
        return Err(cx.type_error("year is required"));
    }
    if matches!(ty, FieldsType::Date | FieldsType::MonthDay) && f.day.is_none() {
        return Err(cx.type_error("day is required"));
    }
    if f.month.is_none() && f.month_code.is_none() {
        return Err(cx.type_error("month or monthCode is required"));
    }

    // 2. Range & consistency validation (RangeError).
    if cal.has_eras()
        && let (Some(era), Some(ey)) = (f.era.clone(), f.era_year)
    {
        if ey.abs() > 1e15 {
            return Err(cx.range_error("eraYear out of range"));
        }
        let Some(arith) = cal.era_to_year(&era, ey as i64) else {
            return Err(cx.range_error(&format!("invalid era {era} for calendar {}", cal.id())));
        };
        if let Some(y) = f.year
            && y != arith as f64
        {
            return Err(cx.range_error("year and era/eraYear disagree"));
        }
        f.year = Some(arith as f64);
    }
    if let Some(mc) = f.month_code {
        if !cal.valid_month_code(mc) {
            return Err(cx.range_error(&format!("invalid monthCode for calendar {}", cal.id())));
        }
        if let Some(m) = f.month {
            if cal == Calendar::Iso8601 {
                if m != f64::from(mc.0) {
                    return Err(cx.range_error("month and monthCode disagree"));
                }
            } else {
                let y = f.year.unwrap_or(0.0);
                if y.abs() > 350_000.0 {
                    return Err(cx.range_error("year out of range"));
                }
                let expected = calendar::month_code_to_ordinal(cal, y as i64, mc);
                if expected.is_none_or(|e| m != f64::from(e)) {
                    return Err(cx.range_error("month and monthCode disagree"));
                }
            }
        }
        if cal == Calendar::Iso8601 {
            f.month = Some(f64::from(mc.0));
        }
    }
    Ok(())
}

/// RegulateISODate on field values.
pub(crate) fn regulate_date_f(cx: &mut Cx<'_>, y: f64, m: f64, d: f64, constrain: bool) -> JsResult<IsoDate> {
    if y.abs() > 1e9 {
        return Err(cx.range_error("date outside of the supported range"));
    }
    let m = if m > 1e9 { 1e9 } else { m };
    let d = if d > 1e9 { 1e9 } else { d };
    round::regulate_date(y as i64, m as i64, d as i64, constrain).or_range(cx, "invalid date")
}

/// CalendarDateFromFields.
pub(crate) fn date_from_fields(
    cx: &mut Cx<'_>,
    cal: Calendar,
    f: &mut Fields,
    constrain: bool,
) -> JsResult<IsoDate> {
    resolve_fields(cx, cal, f, FieldsType::Date)?;
    let d = if cal == Calendar::Iso8601 {
        regulate_date_f(cx, f.year.unwrap_or(0.0), f.month.unwrap_or(1.0), f.day.unwrap_or(1.0), constrain)?
    } else {
        let y = f.year.unwrap_or(0.0);
        if y.abs() > 350_000.0 {
            return Err(cx.range_error("date outside of the supported range"));
        }
        let m = f.month.map(|v| v.min(1e9) as i64);
        let day = f.day.unwrap_or(1.0).min(1e9) as i64;
        calendar::regulate_cal_date(cal, y as i64, m, f.month_code, day, constrain).or_range(cx, "invalid date")?
    };
    if !iso::date_within_limits(d) {
        return Err(cx.range_error("date outside of the supported range"));
    }
    Ok(d)
}

/// CalendarYearMonthFromFields.
pub(crate) fn year_month_from_fields(
    cx: &mut Cx<'_>,
    cal: Calendar,
    f: &mut Fields,
    constrain: bool,
) -> JsResult<IsoDate> {
    resolve_fields(cx, cal, f, FieldsType::YearMonth)?;
    let d = if cal == Calendar::Iso8601 {
        regulate_date_f(cx, f.year.unwrap_or(0.0), f.month.unwrap_or(1.0), 1.0, constrain)?
    } else {
        let y = f.year.unwrap_or(0.0);
        if y.abs() > 350_000.0 {
            return Err(cx.range_error("year-month outside of the supported range"));
        }
        let m = f.month.map(|v| v.min(1e9) as i64);
        calendar::regulate_cal_date(cal, y as i64, m, f.month_code, 1, constrain).or_range(cx, "invalid year-month")?
    };
    if !iso::year_month_within_limits(d.year, d.month) {
        return Err(cx.range_error("year-month outside of the supported range"));
    }
    Ok(d)
}

/// CalendarMonthDayFromFields.
pub(crate) fn month_day_from_fields(
    cx: &mut Cx<'_>,
    cal: Calendar,
    f: &mut Fields,
    constrain: bool,
) -> JsResult<IsoDate> {
    resolve_fields(cx, cal, f, FieldsType::MonthDay)?;
    if cal == Calendar::Iso8601 {
        // The year only decides the length of February: any year with the same
        // remainder modulo 400 does.
        let year = f.year.map_or(1972.0, |y| y.rem_euclid(400.0) + 2000.0);
        let d = regulate_date_f(cx, year, f.month.unwrap_or(1.0), f.day.unwrap_or(1.0), constrain)?;
        return Ok(IsoDate {
            year: 1972,
            month: d.month,
            day: d.day,
        });
    }
    if let Some(y) = f.year {
        if y.abs() > 350_000.0 {
            return Err(cx.range_error("year out of range"));
        }
        let m = f.month.map(|v| v.min(1e9) as i64);
        let day = f.day.unwrap_or(1.0).min(1e9) as i64;
        let iso_d =
            calendar::regulate_cal_date(cal, y as i64, m, f.month_code, day, constrain).or_range(cx, "invalid date")?;
        if !iso::date_within_limits(iso_d) {
            return Err(cx.range_error("date outside of the supported range"));
        }
        let cd = calendar::iso_to_cal(cal, iso_d);
        return calendar::cal_month_day_reference(cal, cd.month_code, i64::from(cd.day), constrain)
            .or_range(cx, "invalid month-day");
    }
    let mc = f.month_code.or_range(cx, "monthCode is required")?;
    let day = f.day.unwrap_or(1.0).min(1e9) as i64;
    calendar::cal_month_day_reference(cal, mc, day, constrain).or_range(cx, "invalid month-day")
}

/// RegulateTime.
pub(crate) fn regulate_time(cx: &mut Cx<'_>, t: [f64; 6], constrain: bool) -> JsResult<Time> {
    if constrain {
        let c = |v: f64, max: f64| v.clamp(0.0, max);
        return Ok(Time {
            hour: c(t[0], 23.0) as u8,
            minute: c(t[1], 59.0) as u8,
            second: c(t[2], 59.0) as u8,
            millisecond: c(t[3], 999.0) as u16,
            microsecond: c(t[4], 999.0) as u16,
            nanosecond: c(t[5], 999.0) as u16,
        });
    }
    if !iso::is_valid_time(t[0], t[1], t[2], t[3], t[4], t[5]) {
        return Err(cx.range_error("invalid time"));
    }
    Ok(Time {
        hour: t[0] as u8,
        minute: t[1] as u8,
        second: t[2] as u8,
        millisecond: t[3] as u16,
        microsecond: t[4] as u16,
        nanosecond: t[5] as u16,
    })
}

fn time_fields(f: &Fields) -> [f64; 6] {
    let mut t = [0.0; 6];
    for (k, v) in t.iter_mut().enumerate() {
        *v = f.time[k].unwrap_or(0.0);
    }
    t
}

/// InterpretTemporalDateTimeFields.
pub(crate) fn interpret_date_time_fields(
    cx: &mut Cx<'_>,
    cal: Calendar,
    f: &mut Fields,
    constrain: bool,
) -> JsResult<IsoDateTime> {
    let date = date_from_fields(cx, cal, f, constrain)?;
    let time = regulate_time(cx, time_fields(f), constrain)?;
    Ok(IsoDateTime { date, time })
}

/// ISODateToFields (never populates `era` or `eraYear`).
pub(crate) fn date_to_fields(cal: Calendar, d: IsoDate, ty: FieldsType) -> Fields {
    let c = calendar::iso_to_cal(cal, d);
    let mut f = Fields {
        month_code: Some(c.month_code),
        ..Fields::default()
    };
    if ty != FieldsType::YearMonth {
        f.day = Some(f64::from(c.day));
    }
    if ty != FieldsType::MonthDay {
        f.year = Some(c.year as f64);
    }
    f
}

/// CalendarMergeFields.
pub(crate) fn merge_fields(cal: Calendar, base: &Fields, add: &Fields) -> Fields {
    let mut m = base.clone();
    if add.year.is_some() || (cal.has_eras() && (add.era.is_some() || add.era_year.is_some())) {
        m.year = None;
        m.era = None;
        m.era_year = None;
    }
    if add.month.is_some() || add.month_code.is_some() {
        m.month = None;
        m.month_code = None;
    }
    if add.year.is_some() {
        m.year = add.year;
    }
    if add.era.is_some() {
        m.era.clone_from(&add.era);
    }
    if add.era_year.is_some() {
        m.era_year = add.era_year;
    }
    if add.month.is_some() {
        m.month = add.month;
    }
    if add.month_code.is_some() {
        m.month_code = add.month_code;
    }
    if add.day.is_some() {
        m.day = add.day;
    }
    for k in 0..6 {
        if add.time[k].is_some() {
            m.time[k] = add.time[k];
        }
    }
    if add.offset.is_some() {
        m.offset.clone_from(&add.offset);
    }
    if add.time_zone.is_some() {
        m.time_zone.clone_from(&add.time_zone);
    }
    m
}

/// RejectTemporalLikeObject.
pub(crate) fn reject_temporal_like(cx: &mut Cx<'_>, o: ObjRef) -> JsResult<()> {
    if let Some(tag) = tag_of(cx, Value::object(o))
        && tag != T_DURATION
        && tag != T_INSTANT
    {
        return Err(cx.type_error("argument must be a plain object"));
    }
    if !cx.get_named(o, "calendar")?.is_undefined() {
        return Err(cx.type_error("calendar property not allowed"));
    }
    if !cx.get_named(o, "timeZone")?.is_undefined() {
        return Err(cx.type_error("timeZone property not allowed"));
    }
    Ok(())
}

/// ToTemporalTimeRecord: hour, microsecond, millisecond, minute,
/// nanosecond, second; `None` entries are absent.
pub(crate) fn to_time_record(cx: &mut Cx<'_>, o: ObjRef, partial: bool) -> JsResult<[Option<f64>; 6]> {
    let order = [
        ("hour", 0),
        ("microsecond", 4),
        ("millisecond", 3),
        ("minute", 1),
        ("nanosecond", 5),
        ("second", 2),
    ];
    let mut out = [None; 6];
    let mut any = false;
    for (name, k) in order {
        let v = cx.get_named(o, name)?;
        if !v.is_undefined() {
            out[k] = Some(to_integer_with_truncation(cx, v)?);
            any = true;
        }
    }
    if !any {
        return Err(cx.type_error("no time properties"));
    }
    if !partial {
        for v in out.iter_mut() {
            v.get_or_insert(0.0);
        }
    }
    Ok(out)
}

// ----- conversions -----

fn string_arg(cx: &mut Cx<'_>, item: Value) -> JsResult<String> {
    match item.as_string() {
        Some(s) => Ok(cx.string_lossy(s)),
        None => Err(cx.type_error("argument must be a string or an object")),
    }
}

fn parse_or_range(cx: &mut Cx<'_>, s: &str, goals: &[Goal]) -> JsResult<parse::Parsed> {
    match parse::parse_iso(s, goals) {
        Some(p) => Ok(p),
        None => Err(cx.range_error(&format!("invalid ISO 8601 string: {s}"))),
    }
}

fn parsed_calendar(cx: &mut Cx<'_>, p: &parse::Parsed) -> JsResult<Calendar> {
    match &p.calendar {
        Some(c) => {
            let c = c.clone();
            canonicalize_calendar(cx, &c)
        }
        None => Ok(Calendar::Iso8601),
    }
}

/// ToTemporalDate.
pub(crate) fn to_date(cx: &mut Cx<'_>, item: Value, options: Value) -> JsResult<(IsoDate, Calendar)> {
    if let Some(o) = item.as_object() {
        match tag_of(cx, item) {
            Some(T_DATE) => {
                read_overflow(cx, options)?;
                return Ok((read_date(cx, o), read_calendar(cx, o)));
            }
            Some(T_ZONED) => {
                let (ns, tz, cal) = read_zoned(cx, o);
                read_overflow(cx, options)?;
                return Ok((zone::date_time_for(&tz, ns).date, cal));
            }
            Some(T_DATE_TIME) => {
                read_overflow(cx, options)?;
                return Ok((read_date(cx, o), read_calendar(cx, o)));
            }
            _ => {}
        }
        let cal = calendar_with_iso_default(cx, o)?;
        let mut f = prepare_fields(cx, cal, o, F_DATE, Required::List(0))?;
        let constrain = read_overflow(cx, options)?;
        let d = date_from_fields(cx, cal, &mut f, constrain)?;
        return Ok((d, cal));
    }
    let s = string_arg(cx, item)?;
    let p = parse_or_range(cx, &s, &[Goal::DateTime])?;
    let cal = parsed_calendar(cx, &p)?;
    read_overflow(cx, options)?;
    let d = IsoDate {
        year: p.year.unwrap_or(0),
        month: p.month,
        day: p.day.unwrap_or(1),
    };
    if !iso::date_within_limits(d) {
        return Err(cx.range_error("date outside of the supported range"));
    }
    Ok((d, cal))
}

/// ToTemporalDateTime.
pub(crate) fn to_date_time(cx: &mut Cx<'_>, item: Value, options: Value) -> JsResult<(IsoDateTime, Calendar)> {
    if let Some(o) = item.as_object() {
        match tag_of(cx, item) {
            Some(T_DATE_TIME) => {
                read_overflow(cx, options)?;
                return Ok((read_date_time(cx, o), read_calendar(cx, o)));
            }
            Some(T_ZONED) => {
                let (ns, tz, cal) = read_zoned(cx, o);
                read_overflow(cx, options)?;
                return Ok((zone::date_time_for(&tz, ns), cal));
            }
            Some(T_DATE) => {
                read_overflow(cx, options)?;
                return Ok((
                    IsoDateTime {
                        date: read_date(cx, o),
                        time: iso::MIDNIGHT,
                    },
                    read_calendar(cx, o),
                ));
            }
            _ => {}
        }
        let cal = calendar_with_iso_default(cx, o)?;
        let mut f = prepare_fields(cx, cal, o, F_DATE | F_TIME, Required::List(0))?;
        let constrain = read_overflow(cx, options)?;
        let dt = interpret_date_time_fields(cx, cal, &mut f, constrain)?;
        if !iso::date_time_within_limits(dt) {
            return Err(cx.range_error("date-time outside of the supported range"));
        }
        return Ok((dt, cal));
    }
    let s = string_arg(cx, item)?;
    let p = parse_or_range(cx, &s, &[Goal::DateTime])?;
    let cal = parsed_calendar(cx, &p)?;
    read_overflow(cx, options)?;
    let dt = IsoDateTime {
        date: IsoDate {
            year: p.year.unwrap_or(0),
            month: p.month,
            day: p.day.unwrap_or(1),
        },
        time: p.time.unwrap_or(iso::MIDNIGHT),
    };
    if !iso::date_time_within_limits(dt) {
        return Err(cx.range_error("date-time outside of the supported range"));
    }
    Ok((dt, cal))
}

/// ToTemporalTime.
pub(crate) fn to_time(cx: &mut Cx<'_>, item: Value, options: Value) -> JsResult<Time> {
    if let Some(o) = item.as_object() {
        match tag_of(cx, item) {
            Some(T_TIME) => {
                read_overflow(cx, options)?;
                return Ok(read_time(cx, o));
            }
            Some(T_DATE_TIME) => {
                read_overflow(cx, options)?;
                return Ok(read_date_time(cx, o).time);
            }
            Some(T_ZONED) => {
                let (ns, tz, _) = read_zoned(cx, o);
                read_overflow(cx, options)?;
                return Ok(zone::date_time_for(&tz, ns).time);
            }
            _ => {}
        }
        let r = to_time_record(cx, o, false)?;
        let constrain = read_overflow(cx, options)?;
        let mut t = [0.0; 6];
        for k in 0..6 {
            t[k] = r[k].unwrap_or(0.0);
        }
        return regulate_time(cx, t, constrain);
    }
    let s = string_arg(cx, item)?;
    let p = parse_or_range(cx, &s, &[Goal::Time])?;
    read_overflow(cx, options)?;
    match p.time {
        Some(t) => Ok(t),
        None => Err(cx.range_error("a time is required")),
    }
}

/// ToTimeRecordOrMidnight.
pub(crate) fn to_time_or_midnight(cx: &mut Cx<'_>, item: Value) -> JsResult<Time> {
    if item.is_undefined() {
        return Ok(iso::MIDNIGHT);
    }
    to_time(cx, item, Value::UNDEFINED)
}

/// ToTemporalInstant.
pub(crate) fn to_instant(cx: &mut Cx<'_>, item: Value) -> JsResult<i128> {
    let mut item = item;
    if let Some(o) = item.as_object() {
        match tag_of(cx, item) {
            Some(T_INSTANT) | Some(T_ZONED) => return Ok(read_ns(cx, o)),
            _ => {}
        }
        item = cx.to_primitive(item, Hint::String)?;
    }
    let s = string_arg(cx, item)?;
    let p = parse_or_range(cx, &s, &[Goal::Instant])?;
    let offset = if p.z { 0 } else { p.offset.as_ref().map_or(0, |o| o.1) };
    let dt = IsoDateTime {
        date: IsoDate {
            year: p.year.unwrap_or(0),
            month: p.month,
            day: p.day.unwrap_or(1),
        },
        time: p.time.unwrap_or(iso::MIDNIGHT),
    };
    let balanced = iso::add_ns_to_date_time(dt, -offset).or_range(cx, "instant out of range")?;
    if !iso::days_in_range(balanced.date) {
        return Err(cx.range_error("instant out of range"));
    }
    let ns = iso::utc_epoch_ns(balanced);
    if !iso::is_valid_epoch_ns(ns) {
        return Err(cx.range_error("instant out of range"));
    }
    Ok(ns)
}

/// How the offset of a zoned date-time string or bag is used.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum OffsetBehaviour {
    Option,
    Exact,
    Wall,
}

/// InterpretISODateTimeOffset. `time` `None` is the start of the day.
#[allow(clippy::too_many_arguments)]
pub(crate) fn interpret_offset(
    cx: &mut Cx<'_>,
    date: IsoDate,
    time: Option<Time>,
    behaviour: OffsetBehaviour,
    offset_ns: i128,
    tz: &str,
    disambiguation: Disambiguation,
    option: OffsetOption,
    match_minutes: bool,
) -> JsResult<i128> {
    let Some(time) = time else {
        return zone::start_of_day(tz, date).or_range(cx, "date out of range");
    };
    let dt = IsoDateTime { date, time };
    if behaviour == OffsetBehaviour::Wall || behaviour == OffsetBehaviour::Option && option == OffsetOption::Ignore {
        return zone::epoch_ns_for(tz, dt, disambiguation).or_range(cx, "no such instant in the time zone");
    }
    if behaviour == OffsetBehaviour::Exact || behaviour == OffsetBehaviour::Option && option == OffsetOption::Use {
        let balanced = iso::add_ns_to_date_time(dt, -offset_ns).or_range(cx, "out of range")?;
        if !iso::days_in_range(balanced.date) {
            return Err(cx.range_error("out of range"));
        }
        let ns = iso::utc_epoch_ns(balanced);
        if !iso::is_valid_epoch_ns(ns) {
            return Err(cx.range_error("out of range"));
        }
        return Ok(ns);
    }
    if !iso::days_in_range(date) {
        return Err(cx.range_error("out of range"));
    }
    let utc = iso::utc_epoch_ns(dt);
    let possible = zone::possible_epoch_ns(tz, dt).or_range(cx, "out of range")?;
    for &candidate in &possible {
        let candidate_offset = utc - candidate;
        if candidate_offset == offset_ns {
            return Ok(candidate);
        }
        if match_minutes {
            let rounded = iso::round_to_increment(candidate_offset, 60_000_000_000, RoundingMode::HalfExpand);
            if rounded == offset_ns {
                return Ok(candidate);
            }
        }
    }
    if option == OffsetOption::Reject {
        return Err(cx.range_error("offset does not agree with the time zone"));
    }
    zone::disambiguate(&possible, tz, dt, disambiguation).or_range(cx, "no such instant in the time zone")
}

/// ToTemporalZonedDateTime: epoch nanoseconds, time zone, and calendar.
pub(crate) fn to_zoned(cx: &mut Cx<'_>, item: Value, options: Value) -> JsResult<(i128, String, Calendar)> {
    let mut behaviour = OffsetBehaviour::Option;
    let mut match_minutes = false;
    let (date, time, tz, cal, offset_text, disambiguation, offset_opt);
    if let Some(o) = item.as_object() {
        if as_temporal(cx, item, T_ZONED).is_some() {
            let r = read_zoned(cx, o);
            let opts = options_object(cx, options)?;
            disambiguation_option(cx, opts)?;
            offset_option(cx, opts, OffsetOption::Reject)?;
            overflow_option(cx, opts)?;
            return Ok(r);
        }
        cal = calendar_with_iso_default(cx, o)?;
        let mut f = prepare_fields(
            cx,
            cal,
            o,
            F_DATE | F_TIME | F_OFFSET | F_TIME_ZONE,
            Required::List(F_TIME_ZONE),
        )?;
        let opts = options_object(cx, options)?;
        disambiguation = disambiguation_option(cx, opts)?;
        offset_opt = offset_option(cx, opts, OffsetOption::Reject)?;
        let constrain = overflow_option(cx, opts)?;
        tz = f.time_zone.clone().unwrap_or_else(|| "UTC".to_string());
        offset_text = f.offset.clone();
        if offset_text.is_none() {
            behaviour = OffsetBehaviour::Wall;
        }
        let dt = interpret_date_time_fields(cx, cal, &mut f, constrain)?;
        date = dt.date;
        time = Some(dt.time);
    } else {
        let s = string_arg(cx, item)?;
        let p = parse_or_range(cx, &s, &[Goal::Zoned])?;
        let annotation = p.tz_annotation.clone().unwrap_or_default();
        let parsed_tz = parse::parse_tz_identifier(&annotation).or_range(cx, "invalid time zone")?;
        tz = tz_from_parsed(cx, parsed_tz)?;
        offset_text = p.offset.as_ref().map(|o| o.0.clone());
        if p.z {
            behaviour = OffsetBehaviour::Exact;
        } else if offset_text.is_none() {
            behaviour = OffsetBehaviour::Wall;
        }
        cal = parsed_calendar(cx, &p)?;
        match_minutes = !p.offset_sub_minute;
        let opts = options_object(cx, options)?;
        disambiguation = disambiguation_option(cx, opts)?;
        offset_opt = offset_option(cx, opts, OffsetOption::Reject)?;
        overflow_option(cx, opts)?;
        date = IsoDate {
            year: p.year.unwrap_or(0),
            month: p.month,
            day: p.day.unwrap_or(1),
        };
        time = p.time;
    }
    let offset_ns = if behaviour == OffsetBehaviour::Option {
        offset_text.as_deref().and_then(parse::parse_offset).unwrap_or(0)
    } else {
        0
    };
    let ns = interpret_offset(cx, date, time, behaviour, offset_ns, &tz, disambiguation, offset_opt, match_minutes)?;
    Ok((ns, tz, cal))
}

/// ToTemporalYearMonth.
pub(crate) fn to_year_month(cx: &mut Cx<'_>, item: Value, options: Value) -> JsResult<(IsoDate, Calendar)> {
    if let Some(o) = item.as_object() {
        if as_temporal(cx, item, T_YEAR_MONTH).is_some() {
            read_overflow(cx, options)?;
            return Ok((read_date(cx, o), read_calendar(cx, o)));
        }
        let cal = calendar_with_iso_default(cx, o)?;
        let mut f = prepare_fields(cx, cal, o, F_YEAR | F_MONTH | F_MONTH_CODE, Required::List(0))?;
        let constrain = read_overflow(cx, options)?;
        let d = year_month_from_fields(cx, cal, &mut f, constrain)?;
        return Ok((d, cal));
    }
    let s = string_arg(cx, item)?;
    let p = parse_or_range(cx, &s, &[Goal::YearMonth])?;
    let cal = parsed_calendar(cx, &p)?;
    read_overflow(cx, options)?;
    let year = p.year.unwrap_or(0);
    if !iso::year_month_within_limits(year, p.month) {
        return Err(cx.range_error("year-month outside of the supported range"));
    }
    if cal == Calendar::Iso8601 {
        return Ok((
            IsoDate {
                year,
                month: p.month,
                day: 1,
            },
            cal,
        ));
    }
    let iso_d = IsoDate {
        year,
        month: p.month,
        day: p.day.unwrap_or(1),
    };
    let mut f = date_to_fields(cal, iso_d, FieldsType::YearMonth);
    let d = year_month_from_fields(cx, cal, &mut f, true)?;
    Ok((d, cal))
}

/// ToTemporalMonthDay.
pub(crate) fn to_month_day(cx: &mut Cx<'_>, item: Value, options: Value) -> JsResult<(IsoDate, Calendar)> {
    if let Some(o) = item.as_object() {
        if as_temporal(cx, item, T_MONTH_DAY).is_some() {
            read_overflow(cx, options)?;
            return Ok((read_date(cx, o), read_calendar(cx, o)));
        }
        let cal = calendar_with_iso_default(cx, o)?;
        let mut f = prepare_fields(cx, cal, o, F_DATE, Required::List(0))?;
        let constrain = read_overflow(cx, options)?;
        let d = month_day_from_fields(cx, cal, &mut f, constrain)?;
        return Ok((d, cal));
    }
    let s = string_arg(cx, item)?;
    let p = parse_or_range(cx, &s, &[Goal::MonthDay])?;
    let cal = parsed_calendar(cx, &p)?;
    read_overflow(cx, options)?;
    if cal == Calendar::Iso8601 {
        return Ok((
            IsoDate {
                year: 1972,
                month: p.month,
                day: p.day.unwrap_or(1),
            },
            cal,
        ));
    }
    let iso_d = IsoDate {
        year: p.year.unwrap_or(1972),
        month: p.month,
        day: p.day.unwrap_or(1),
    };
    if !iso::date_within_limits(iso_d) {
        return Err(cx.range_error("date outside of the supported range"));
    }
    let mut f = date_to_fields(cal, iso_d, FieldsType::MonthDay);
    let d = month_day_from_fields(cx, cal, &mut f, true)?;
    Ok((d, cal))
}

/// ToTemporalDuration.
pub(crate) fn to_duration(cx: &mut Cx<'_>, item: Value) -> JsResult<round::Fields> {
    if let Some(o) = as_temporal(cx, item, T_DURATION) {
        return Ok(read_duration(cx, o));
    }
    let Some(o) = item.as_object() else {
        let s = string_arg(cx, item)?;
        let Some(p) = parse::parse_duration(&s) else {
            return Err(cx.range_error(&format!("invalid duration string {s}")));
        };
        if !round::is_valid(&p.fields) {
            return Err(cx.range_error("invalid duration"));
        }
        return Ok(p.fields);
    };
    let partial = to_partial_duration(cx, o)?;
    let mut f = [0.0; 10];
    for k in 0..10 {
        if let Some(v) = partial[k] {
            f[k] = v;
        }
    }
    if !round::is_valid(&f) {
        return Err(cx.range_error("invalid duration"));
    }
    Ok(f)
}

/// ToTemporalPartialDurationRecord.
pub(crate) fn to_partial_duration(cx: &mut Cx<'_>, o: ObjRef) -> JsResult<[Option<f64>; 10]> {
    let order = [
        ("days", 3),
        ("hours", 4),
        ("microseconds", 8),
        ("milliseconds", 7),
        ("minutes", 5),
        ("months", 1),
        ("nanoseconds", 9),
        ("seconds", 6),
        ("weeks", 2),
        ("years", 0),
    ];
    let mut out = [None; 10];
    let mut any = false;
    for (name, k) in order {
        let v = cx.get_named(o, name)?;
        if !v.is_undefined() {
            out[k] = Some(to_integer_if_integral(cx, v)?);
            any = true;
        }
    }
    if !any {
        return Err(cx.type_error("no duration properties"));
    }
    Ok(out)
}

/// The relativeTo option.
pub(crate) enum RelativeTo {
    None,
    Plain(IsoDate, Calendar),
    Zoned(i128, String, Calendar),
}

/// GetTemporalRelativeToOption.
pub(crate) fn relative_to_option(cx: &mut Cx<'_>, o: Option<ObjRef>) -> JsResult<RelativeTo> {
    let value = get_option(cx, o, "relativeTo")?;
    if value.is_undefined() {
        return Ok(RelativeTo::None);
    }
    let mut behaviour = OffsetBehaviour::Option;
    let mut match_minutes = false;
    let (date, time, tz, cal, offset_text);
    if let Some(obj) = value.as_object() {
        match tag_of(cx, value) {
            Some(T_ZONED) => {
                let (ns, tz, cal) = read_zoned(cx, obj);
                return Ok(RelativeTo::Zoned(ns, tz, cal));
            }
            Some(T_DATE) => return Ok(RelativeTo::Plain(read_date(cx, obj), read_calendar(cx, obj))),
            Some(T_DATE_TIME) => return Ok(RelativeTo::Plain(read_date(cx, obj), read_calendar(cx, obj))),
            _ => {}
        }
        cal = calendar_with_iso_default(cx, obj)?;
        let mut f = prepare_fields(cx, cal, obj, F_DATE | F_TIME | F_OFFSET | F_TIME_ZONE, Required::List(0))?;
        let dt = interpret_date_time_fields(cx, cal, &mut f, true)?;
        tz = f.time_zone.clone();
        offset_text = f.offset.clone();
        if offset_text.is_none() {
            behaviour = OffsetBehaviour::Wall;
        }
        date = dt.date;
        time = Some(dt.time);
    } else {
        let s = string_arg(cx, value)?;
        let p = parse_or_range(cx, &s, &[Goal::Zoned, Goal::DateTime])?;
        offset_text = p.offset.as_ref().map(|o| o.0.clone());
        match &p.tz_annotation {
            None => tz = None,
            Some(a) => {
                let a = a.clone();
                let parsed = parse::parse_tz_identifier(&a).or_range(cx, "invalid time zone")?;
                tz = Some(tz_from_parsed(cx, parsed)?);
                if p.z {
                    behaviour = OffsetBehaviour::Exact;
                } else if offset_text.is_none() {
                    behaviour = OffsetBehaviour::Wall;
                }
                match_minutes = !p.offset_sub_minute;
            }
        }
        cal = parsed_calendar(cx, &p)?;
        date = IsoDate {
            year: p.year.unwrap_or(0),
            month: p.month,
            day: p.day.unwrap_or(1),
        };
        time = p.time;
    }
    let Some(tz) = tz else {
        if !iso::date_within_limits(date) {
            return Err(cx.range_error("date outside of the supported range"));
        }
        return Ok(RelativeTo::Plain(date, cal));
    };
    let offset_ns = if behaviour == OffsetBehaviour::Option {
        offset_text.as_deref().and_then(parse::parse_offset).unwrap_or(0)
    } else {
        0
    };
    let ns = interpret_offset(
        cx,
        date,
        time,
        behaviour,
        offset_ns,
        &tz,
        Disambiguation::Compatible,
        OffsetOption::Reject,
        match_minutes,
    )?;
    if !iso::is_valid_epoch_ns(ns) {
        return Err(cx.range_error("instant outside of the supported range"));
    }
    Ok(RelativeTo::Zoned(ns, tz, cal))
}

/// The settings of `until` and `since` (GetDifferenceSettings).
pub(crate) struct DifferenceSettings {
    pub smallest: Unit,
    pub largest: Unit,
    pub mode: RoundingMode,
    pub increment: i64,
}

pub(crate) fn difference_settings(
    cx: &mut Cx<'_>,
    since: bool,
    o: Option<ObjRef>,
    group: UnitGroup,
    disallowed: &[Unit],
    fallback_smallest: Unit,
    smallest_largest_default: Unit,
) -> JsResult<DifferenceSettings> {
    let largest = unit_option(cx, o, "largestUnit")?;
    let increment = rounding_increment_option(cx, o)?;
    let mut mode = rounding_mode_option(cx, o, RoundingMode::Trunc)?;
    let smallest = unit_option(cx, o, "smallestUnit")?;
    validate_unit(cx, largest, group, &[UnitOpt::Auto])?;
    let largest = if largest == UnitOpt::Unset { UnitOpt::Auto } else { largest };
    if let UnitOpt::Unit(u) = largest
        && disallowed.contains(&u)
    {
        return Err(cx.range_error("largestUnit not allowed here"));
    }
    validate_unit(cx, smallest, group, &[])?;
    let smallest = match smallest {
        UnitOpt::Unit(u) => u,
        _ => fallback_smallest,
    };
    if disallowed.contains(&smallest) {
        return Err(cx.range_error("smallestUnit not allowed here"));
    }
    let default_largest = smallest_largest_default.larger(smallest);
    let largest = match largest {
        UnitOpt::Unit(u) => u,
        _ => default_largest,
    };
    if largest.larger(smallest) != largest {
        return Err(cx.range_error("largestUnit must not be smaller than smallestUnit"));
    }
    if let Some(max) = smallest.max_increment() {
        validate_increment(cx, increment, max as i64, false)?;
    }
    if since {
        mode = mode.negate();
    }
    Ok(DifferenceSettings {
        smallest,
        largest,
        mode,
        increment,
    })
}

/// Negates a duration's fields (for `since`).
pub(crate) fn negate_fields(f: &mut round::Fields) {
    for v in f.iter_mut() {
        *v = if *v == 0.0 { 0.0 } else { -*v };
    }
}

/// `valueOf` of every Temporal type.
pub(crate) fn value_of_error(cx: &mut Cx<'_>, name: &str) -> Thrown {
    cx.type_error(&format!(
        "Temporal.{name}.prototype.valueOf: use compare() or equals() to compare Temporal values"
    ))
}

/// Date.prototype.toTemporalInstant: the instant of a time value.
pub(crate) fn instant_from_epoch_ms(cx: &mut Cx<'_>, ms: f64) -> JsResult<Value> {
    if !ms.is_finite() || ms.trunc() != ms {
        return Err(cx.range_error("invalid time value"));
    }
    let ns = (ms as i128) * 1_000_000;
    create_instant(cx, ns, None)
}
