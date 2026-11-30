//! `Date` and `Date.prototype` (ECMA-262 21.4 and Annex B.2.3), built on
//! `feather-date`.
//!
//! Local wall-clock time and local time-zone offset come from the [`Host`]
//! hooks (defaulting to the OS clock and the process's IANA time zone from
//! `feather-icu`, `builtins::timezone`).

use crate::heap::shape::{ATTR_CONFIGURABLE, ATTR_HIDDEN};
use crate::heap::{Kind, WellKnown};
use crate::value::{ObjRef, Value};
use crate::vm::convert::Hint;
use crate::vm::native::{Args, NativeSpec};
use crate::vm::{Cx, Host, Intrinsic, JsResult};
use feather_date::TimeZone;
use std::time::{SystemTime, UNIX_EPOCH};

// ----- System clock & local time zone (safe Rust) -----

/// Current UTC wall-clock time in milliseconds since the Unix epoch.
pub(crate) fn system_now_ms() -> f64 {
    match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(d) => (d.as_millis() as u64) as f64,
        Err(e) => -((e.duration().as_millis() as u64) as f64),
    }
}

/// Signed local offset (`local - utc`, ms) of the process's time zone at
/// `utc_ms`, with its historical transitions (`builtins::timezone`).
pub(crate) fn system_timezone_offset_ms(utc_ms: f64) -> f64 {
    super::timezone::system_offset_ms(utc_ms)
}

/// The long name of the process's time zone at `utc_ms`.
pub(crate) fn system_timezone_name(utc_ms: f64) -> Option<String> {
    super::timezone::system_zone_name(utc_ms)
}

struct HostTz<'a>(&'a dyn Host);

impl TimeZone for HostTz<'_> {
    #[inline]
    fn offset_for_utc(&self, utc_ms: f64) -> f64 {
        self.0.timezone_offset_ms(utc_ms)
    }

    #[inline]
    fn name_for_utc(&self, utc_ms: f64) -> Option<String> {
        self.0.timezone_name(utc_ms)
    }
}

// ----- Date built-in registration -----

static CONSTRUCTOR: NativeSpec = NativeSpec::constructor("Date", 7, construct);
static STATICS: &[NativeSpec] = &[
    NativeSpec::function("now", 0, date_now),
    NativeSpec::function("parse", 1, date_parse),
    NativeSpec::function("UTC", 7, date_utc),
];
static PROTOTYPE: &[NativeSpec] = &[
    NativeSpec::function("getDate", 0, get_date),
    NativeSpec::function("getDay", 0, get_day),
    NativeSpec::function("getFullYear", 0, get_full_year),
    NativeSpec::function("getHours", 0, get_hours),
    NativeSpec::function("getMilliseconds", 0, get_milliseconds),
    NativeSpec::function("getMinutes", 0, get_minutes),
    NativeSpec::function("getMonth", 0, get_month),
    NativeSpec::function("getSeconds", 0, get_seconds),
    NativeSpec::function("getTime", 0, get_time),
    NativeSpec::function("getTimezoneOffset", 0, get_timezone_offset),
    NativeSpec::function("getUTCDate", 0, get_utc_date),
    NativeSpec::function("getUTCDay", 0, get_utc_day),
    NativeSpec::function("getUTCFullYear", 0, get_utc_full_year),
    NativeSpec::function("getUTCHours", 0, get_utc_hours),
    NativeSpec::function("getUTCMilliseconds", 0, get_utc_milliseconds),
    NativeSpec::function("getUTCMinutes", 0, get_utc_minutes),
    NativeSpec::function("getUTCMonth", 0, get_utc_month),
    NativeSpec::function("getUTCSeconds", 0, get_utc_seconds),
    NativeSpec::function("getYear", 0, get_year),
    NativeSpec::function("setDate", 1, set_date),
    NativeSpec::function("setFullYear", 3, set_full_year),
    NativeSpec::function("setHours", 4, set_hours),
    NativeSpec::function("setMilliseconds", 1, set_milliseconds),
    NativeSpec::function("setMinutes", 3, set_minutes),
    NativeSpec::function("setMonth", 2, set_month),
    NativeSpec::function("setSeconds", 2, set_seconds),
    NativeSpec::function("setTime", 1, set_time),
    NativeSpec::function("setUTCDate", 1, set_utc_date),
    NativeSpec::function("setUTCFullYear", 3, set_utc_full_year),
    NativeSpec::function("setUTCHours", 4, set_utc_hours),
    NativeSpec::function("setUTCMilliseconds", 1, set_utc_milliseconds),
    NativeSpec::function("setUTCMinutes", 3, set_utc_minutes),
    NativeSpec::function("setUTCMonth", 2, set_utc_month),
    NativeSpec::function("setUTCSeconds", 2, set_utc_seconds),
    NativeSpec::function("setYear", 1, set_year),
    NativeSpec::function("toDateString", 0, to_date_string),
    NativeSpec::function("toISOString", 0, to_iso_string),
    NativeSpec::function("toJSON", 1, to_json),
    NativeSpec::function("toLocaleDateString", 0, to_locale_date_string),
    NativeSpec::function("toLocaleString", 0, to_locale_string),
    NativeSpec::function("toLocaleTimeString", 0, to_locale_time_string),
    NativeSpec::function("toString", 0, to_string),
    NativeSpec::function("toTemporalInstant", 0, to_temporal_instant),
    NativeSpec::function("toTimeString", 0, to_time_string),
    NativeSpec::function("valueOf", 0, value_of),
];
static TO_UTC_STRING: NativeSpec = NativeSpec::function("toUTCString", 0, to_utc_string);
static TO_PRIMITIVE: NativeSpec =
    NativeSpec::function("[Symbol.toPrimitive]", 1, sym_to_primitive);

pub(super) fn create(cx: &mut Cx<'_>) {
    let proto = cx.new_object();
    cx.set_intrinsic(Intrinsic::DatePrototype, proto);
    let constructor = cx.make_constructor(&CONSTRUCTOR, proto);
    cx.set_intrinsic(Intrinsic::Date, constructor);
    cx.define_functions(constructor, STATICS);
    cx.define_functions(proto, PROTOTYPE);
    // Annex B.2.3.3: `Date.prototype.toGMTString` is the exact same function object as `toUTCString`.
    let to_utc = cx.native_function(&TO_UTC_STRING);
    cx.define_value(proto, "toUTCString", Value::object(to_utc), ATTR_HIDDEN);
    cx.define_value(proto, "toGMTString", Value::object(to_utc), ATTR_HIDDEN);
    // 21.4.4.45: `Date.prototype[@@toPrimitive]` is configurable, non-writable, non-enumerable.
    let to_prim = cx.native_function(&TO_PRIMITIVE);
    cx.define_direct(
        proto,
        WellKnown::ToPrimitive.key(),
        Value::object(to_prim),
        ATTR_CONFIGURABLE,
    );
}

// ----- helpers -----

fn this_time_value(cx: &mut Cx<'_>, this: Value, method: &str) -> JsResult<(ObjRef, f64)> {
    let Some(obj) = this.as_object() else {
        return Err(cx.type_error(&format!(
            "Date.prototype.{method} requires that 'this' be a Date"
        )));
    };
    if cx.agent.heap.kind(obj) != Kind::Date {
        return Err(cx.type_error(&format!(
            "Date.prototype.{method} requires that 'this' be a Date"
        )));
    }
    let tv = cx.agent.heap.slot(obj, 0).as_number().unwrap_or(f64::NAN);
    Ok((obj, tv))
}

fn set_slot_tv(cx: &mut Cx<'_>, obj: ObjRef, tv: f64) -> Value {
    cx.agent.heap.set_slot(obj, 0, Value::double(tv));
    Value::number(tv)
}

fn opt_number(cx: &mut Cx<'_>, args: Args, index: usize) -> JsResult<Option<f64>> {
    if args.len() > index {
        Ok(Some(cx.to_number(args.get(cx, index))?))
    } else {
        Ok(None)
    }
}

// ----- Constructor & static methods -----

/// 21.4.2.1 Date ( ...values ).
fn construct(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    if !args.is_construct() {
        let now = feather_date::time_clip(cx.host.now_ms());
        let text = feather_date::to_string(now, &HostTz(cx.host));
        return Ok(cx.string(&text));
    }
    let dv = match args.len() {
        0 => feather_date::time_clip(cx.host.now_ms()),
        1 => {
            let value = args.get(cx, 0);
            if let Some(obj) = value.as_object()
                && cx.agent.heap.kind(obj) == Kind::Date
            {
                feather_date::time_clip(cx.agent.heap.slot(obj, 0).as_number().unwrap_or(f64::NAN))
            } else {
                let v = cx.to_primitive(value, Hint::Default)?;
                if let Some(s) = v.as_string() {
                    let text = cx.agent.heap.str_lossy(s);
                    feather_date::parse_date(&text, &HostTz(cx.host))
                } else {
                    feather_date::time_clip(cx.to_number(v)?)
                }
            }
        }
        _ => {
            let y = cx.to_number(args.get(cx, 0))?;
            let m = cx.to_number(args.get(cx, 1))?;
            let dt = opt_number(cx, args, 2)?;
            let h = opt_number(cx, args, 3)?;
            let min = opt_number(cx, args, 4)?;
            let s = opt_number(cx, args, 5)?;
            let ms = opt_number(cx, args, 6)?;
            feather_date::date_local(&HostTz(cx.host), y, m, dt, h, min, s, ms)
        }
    };
    let proto = cx.prototype_from_constructor(args.new_target, Intrinsic::DatePrototype)?;
    let obj = cx.new_object_of(Kind::Date, Value::object(proto), 1);
    cx.agent.heap.set_slot(obj, 0, Value::double(dv));
    Ok(Value::object(obj))
}

/// 21.4.3.1 Date.now ( ).
fn date_now(cx: &mut Cx<'_>, _this: Value, _args: Args) -> JsResult<Value> {
    Ok(Value::number(feather_date::time_clip(cx.host.now_ms())))
}

/// 21.4.3.2 Date.parse ( string ).
fn date_parse(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let text = cx.to_rust_string(args.get(cx, 0))?;
    Ok(Value::number(feather_date::parse_date(
        &text,
        &HostTz(cx.host),
    )))
}

/// 21.4.3.4 Date.UTC ( year [ , month [ , date [ , hours [ , minutes [ , seconds [ , ms ] ] ] ] ] ] ).
fn date_utc(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let y = cx.to_number(args.get(cx, 0))?;
    let m = opt_number(cx, args, 1)?;
    let dt = opt_number(cx, args, 2)?;
    let h = opt_number(cx, args, 3)?;
    let min = opt_number(cx, args, 4)?;
    let s = opt_number(cx, args, 5)?;
    let ms = opt_number(cx, args, 6)?;
    Ok(Value::number(feather_date::date_utc(
        y, m, dt, h, min, s, ms,
    )))
}

// ----- Getters -----

fn get_time(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let (_, t) = this_time_value(cx, this, "getTime")?;
    Ok(Value::number(t))
}

fn value_of(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let (_, t) = this_time_value(cx, this, "valueOf")?;
    Ok(Value::number(t))
}

fn get_timezone_offset(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let (_, t) = this_time_value(cx, this, "getTimezoneOffset")?;
    Ok(Value::number(feather_date::get_timezone_offset(
        t,
        &HostTz(cx.host),
    )))
}

fn get_full_year(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let (_, t) = this_time_value(cx, this, "getFullYear")?;
    Ok(Value::number(feather_date::get_full_year(
        t,
        &HostTz(cx.host),
    )))
}

fn get_month(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let (_, t) = this_time_value(cx, this, "getMonth")?;
    Ok(Value::number(feather_date::get_month(t, &HostTz(cx.host))))
}

fn get_date(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let (_, t) = this_time_value(cx, this, "getDate")?;
    Ok(Value::number(feather_date::get_date(t, &HostTz(cx.host))))
}

fn get_day(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let (_, t) = this_time_value(cx, this, "getDay")?;
    Ok(Value::number(feather_date::get_day(t, &HostTz(cx.host))))
}

fn get_hours(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let (_, t) = this_time_value(cx, this, "getHours")?;
    Ok(Value::number(feather_date::get_hours(t, &HostTz(cx.host))))
}

fn get_minutes(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let (_, t) = this_time_value(cx, this, "getMinutes")?;
    Ok(Value::number(feather_date::get_minutes(
        t,
        &HostTz(cx.host),
    )))
}

fn get_seconds(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let (_, t) = this_time_value(cx, this, "getSeconds")?;
    Ok(Value::number(feather_date::get_seconds(
        t,
        &HostTz(cx.host),
    )))
}

fn get_milliseconds(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let (_, t) = this_time_value(cx, this, "getMilliseconds")?;
    Ok(Value::number(feather_date::get_milliseconds(
        t,
        &HostTz(cx.host),
    )))
}

fn get_year(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let (_, t) = this_time_value(cx, this, "getYear")?;
    Ok(Value::number(feather_date::get_year(t, &HostTz(cx.host))))
}

fn get_utc_full_year(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let (_, t) = this_time_value(cx, this, "getUTCFullYear")?;
    Ok(Value::number(feather_date::get_utc_full_year(t)))
}

fn get_utc_month(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let (_, t) = this_time_value(cx, this, "getUTCMonth")?;
    Ok(Value::number(feather_date::get_utc_month(t)))
}

fn get_utc_date(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let (_, t) = this_time_value(cx, this, "getUTCDate")?;
    Ok(Value::number(feather_date::get_utc_date(t)))
}

fn get_utc_day(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let (_, t) = this_time_value(cx, this, "getUTCDay")?;
    Ok(Value::number(feather_date::get_utc_day(t)))
}

fn get_utc_hours(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let (_, t) = this_time_value(cx, this, "getUTCHours")?;
    Ok(Value::number(feather_date::get_utc_hours(t)))
}

fn get_utc_minutes(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let (_, t) = this_time_value(cx, this, "getUTCMinutes")?;
    Ok(Value::number(feather_date::get_utc_minutes(t)))
}

fn get_utc_seconds(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let (_, t) = this_time_value(cx, this, "getUTCSeconds")?;
    Ok(Value::number(feather_date::get_utc_seconds(t)))
}

fn get_utc_milliseconds(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let (_, t) = this_time_value(cx, this, "getUTCMilliseconds")?;
    Ok(Value::number(feather_date::get_utc_milliseconds(t)))
}

// ----- Setters -----

fn set_time(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let (obj, _) = this_time_value(cx, this, "setTime")?;
    let t = cx.to_number(args.get(cx, 0))?;
    let v = feather_date::set_time(t);
    Ok(set_slot_tv(cx, obj, v))
}

fn set_milliseconds(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let (obj, t) = this_time_value(cx, this, "setMilliseconds")?;
    let ms = cx.to_number(args.get(cx, 0))?;
    if t.is_nan() {
        return Ok(Value::NAN);
    }
    let v = feather_date::set_milliseconds(t, ms, &HostTz(cx.host));
    Ok(set_slot_tv(cx, obj, v))
}

fn set_utc_milliseconds(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let (obj, t) = this_time_value(cx, this, "setUTCMilliseconds")?;
    let ms = cx.to_number(args.get(cx, 0))?;
    if t.is_nan() {
        return Ok(Value::NAN);
    }
    let v = feather_date::set_utc_milliseconds(t, ms);
    Ok(set_slot_tv(cx, obj, v))
}

fn set_seconds(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let (obj, t) = this_time_value(cx, this, "setSeconds")?;
    let s = cx.to_number(args.get(cx, 0))?;
    let ms = opt_number(cx, args, 1)?;
    if t.is_nan() {
        return Ok(Value::NAN);
    }
    let v = feather_date::set_seconds(t, s, ms, &HostTz(cx.host));
    Ok(set_slot_tv(cx, obj, v))
}

fn set_utc_seconds(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let (obj, t) = this_time_value(cx, this, "setUTCSeconds")?;
    let s = cx.to_number(args.get(cx, 0))?;
    let ms = opt_number(cx, args, 1)?;
    if t.is_nan() {
        return Ok(Value::NAN);
    }
    let v = feather_date::set_utc_seconds(t, s, ms);
    Ok(set_slot_tv(cx, obj, v))
}

fn set_minutes(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let (obj, t) = this_time_value(cx, this, "setMinutes")?;
    let m = cx.to_number(args.get(cx, 0))?;
    let s = opt_number(cx, args, 1)?;
    let ms = opt_number(cx, args, 2)?;
    if t.is_nan() {
        return Ok(Value::NAN);
    }
    let v = feather_date::set_minutes(t, m, s, ms, &HostTz(cx.host));
    Ok(set_slot_tv(cx, obj, v))
}

fn set_utc_minutes(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let (obj, t) = this_time_value(cx, this, "setUTCMinutes")?;
    let m = cx.to_number(args.get(cx, 0))?;
    let s = opt_number(cx, args, 1)?;
    let ms = opt_number(cx, args, 2)?;
    if t.is_nan() {
        return Ok(Value::NAN);
    }
    let v = feather_date::set_utc_minutes(t, m, s, ms);
    Ok(set_slot_tv(cx, obj, v))
}

fn set_hours(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let (obj, t) = this_time_value(cx, this, "setHours")?;
    let h = cx.to_number(args.get(cx, 0))?;
    let m = opt_number(cx, args, 1)?;
    let s = opt_number(cx, args, 2)?;
    let ms = opt_number(cx, args, 3)?;
    if t.is_nan() {
        return Ok(Value::NAN);
    }
    let v = feather_date::set_hours(t, h, m, s, ms, &HostTz(cx.host));
    Ok(set_slot_tv(cx, obj, v))
}

fn set_utc_hours(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let (obj, t) = this_time_value(cx, this, "setUTCHours")?;
    let h = cx.to_number(args.get(cx, 0))?;
    let m = opt_number(cx, args, 1)?;
    let s = opt_number(cx, args, 2)?;
    let ms = opt_number(cx, args, 3)?;
    if t.is_nan() {
        return Ok(Value::NAN);
    }
    let v = feather_date::set_utc_hours(t, h, m, s, ms);
    Ok(set_slot_tv(cx, obj, v))
}

fn set_date(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let (obj, t) = this_time_value(cx, this, "setDate")?;
    let dt = cx.to_number(args.get(cx, 0))?;
    if t.is_nan() {
        return Ok(Value::NAN);
    }
    let v = feather_date::set_date(t, dt, &HostTz(cx.host));
    Ok(set_slot_tv(cx, obj, v))
}

fn set_utc_date(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let (obj, t) = this_time_value(cx, this, "setUTCDate")?;
    let dt = cx.to_number(args.get(cx, 0))?;
    if t.is_nan() {
        return Ok(Value::NAN);
    }
    let v = feather_date::set_utc_date(t, dt);
    Ok(set_slot_tv(cx, obj, v))
}

fn set_month(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let (obj, t) = this_time_value(cx, this, "setMonth")?;
    let m = cx.to_number(args.get(cx, 0))?;
    let dt = opt_number(cx, args, 1)?;
    if t.is_nan() {
        return Ok(Value::NAN);
    }
    let v = feather_date::set_month(t, m, dt, &HostTz(cx.host));
    Ok(set_slot_tv(cx, obj, v))
}

fn set_utc_month(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let (obj, t) = this_time_value(cx, this, "setUTCMonth")?;
    let m = cx.to_number(args.get(cx, 0))?;
    let dt = opt_number(cx, args, 1)?;
    if t.is_nan() {
        return Ok(Value::NAN);
    }
    let v = feather_date::set_utc_month(t, m, dt);
    Ok(set_slot_tv(cx, obj, v))
}

fn set_full_year(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let (obj, t) = this_time_value(cx, this, "setFullYear")?;
    let y = cx.to_number(args.get(cx, 0))?;
    let m = opt_number(cx, args, 1)?;
    let dt = opt_number(cx, args, 2)?;
    let v = feather_date::set_full_year(t, y, m, dt, &HostTz(cx.host));
    Ok(set_slot_tv(cx, obj, v))
}

fn set_utc_full_year(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let (obj, t) = this_time_value(cx, this, "setUTCFullYear")?;
    let y = cx.to_number(args.get(cx, 0))?;
    let m = opt_number(cx, args, 1)?;
    let dt = opt_number(cx, args, 2)?;
    let v = feather_date::set_utc_full_year(t, y, m, dt);
    Ok(set_slot_tv(cx, obj, v))
}

fn set_year(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let (obj, t) = this_time_value(cx, this, "setYear")?;
    let y = cx.to_number(args.get(cx, 0))?;
    let v = feather_date::set_year(t, y, &HostTz(cx.host));
    Ok(set_slot_tv(cx, obj, v))
}

// ----- Formatters & conversion -----

fn to_date_string(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let (_, t) = this_time_value(cx, this, "toDateString")?;
    let text = feather_date::to_date_string(t, &HostTz(cx.host));
    Ok(cx.string(&text))
}

fn to_time_string(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let (_, t) = this_time_value(cx, this, "toTimeString")?;
    let text = feather_date::to_time_string(t, &HostTz(cx.host));
    Ok(cx.string(&text))
}

fn to_string(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let (_, t) = this_time_value(cx, this, "toString")?;
    let text = feather_date::to_string(t, &HostTz(cx.host));
    Ok(cx.string(&text))
}

fn to_utc_string(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let (_, t) = this_time_value(cx, this, "toUTCString")?;
    let text = feather_date::to_utc_string(t);
    Ok(cx.string(&text))
}

fn to_iso_string(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let (_, t) = this_time_value(cx, this, "toISOString")?;
    match feather_date::to_iso_string(t) {
        Ok(text) => Ok(cx.string(&text)),
        Err(e) => Err(cx.range_error(&e.to_string())),
    }
}

/// Date.prototype.toTemporalInstant (Temporal).
fn to_temporal_instant(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let (_, t) = this_time_value(cx, this, "toTemporalInstant")?;
    super::temporal::instant_from_epoch_ms(cx, t)
}

fn to_locale_string(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let (_, t) = this_time_value(cx, this, "toLocaleString")?;
    let locales = args.get(cx, 0);
    let options = args.get(cx, 1);
    use super::intl::date_time_format::{Which, date_to_locale_string};
    date_to_locale_string(cx, t, locales, options, Which::Any, Which::All)
}

fn to_locale_date_string(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let (_, t) = this_time_value(cx, this, "toLocaleDateString")?;
    let locales = args.get(cx, 0);
    let options = args.get(cx, 1);
    use super::intl::date_time_format::{Which, date_to_locale_string};
    date_to_locale_string(cx, t, locales, options, Which::Date, Which::Date)
}

fn to_locale_time_string(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let (_, t) = this_time_value(cx, this, "toLocaleTimeString")?;
    let locales = args.get(cx, 0);
    let options = args.get(cx, 1);
    use super::intl::date_time_format::{Which, date_to_locale_string};
    date_to_locale_string(cx, t, locales, options, Which::Time, Which::Time)
}

/// 21.4.4.37 Date.prototype.toJSON ( key ).
fn to_json(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let o = cx.to_object(this)?;
    cx.root(Value::object(o));
    let tv = cx.to_primitive(Value::object(o), Hint::Number)?;
    if let Some(n) = tv.as_number()
        && !n.is_finite()
    {
        return Ok(Value::NULL);
    }
    let key = cx.key("toISOString");
    cx.invoke(Value::object(o), key, &[])
}

/// 21.4.4.45 Date.prototype [ @@toPrimitive ] ( hint ).
fn sym_to_primitive(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let Some(o) = this.as_object() else {
        return Err(cx.type_error("Date.prototype[Symbol.toPrimitive] called on non-object"));
    };
    let hint_arg = args.get(cx, 0);
    if !hint_arg.is_string() {
        return Err(cx.type_error("Invalid hint passed to Date.prototype[Symbol.toPrimitive]"));
    }
    let string_val = cx.agent.heap.key_value(cx.agent.names.string);
    let default_val = cx.agent.heap.key_value(cx.agent.names.default);
    let number_val = cx.agent.heap.key_value(cx.agent.names.number);
    let try_first = if cx.strict_equals(hint_arg, string_val)
        || cx.strict_equals(hint_arg, default_val)
    {
        Hint::String
    } else if cx.strict_equals(hint_arg, number_val) {
        Hint::Number
    } else {
        return Err(cx.type_error("Invalid hint passed to Date.prototype[Symbol.toPrimitive]"));
    };
    cx.ordinary_to_primitive(o, try_first)
}
