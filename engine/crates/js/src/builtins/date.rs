//! `Date` and `Date.prototype` (ECMA-262 21.4 and Annex B.2.3), built on
//! `feather-date`.
//!
//! Local wall-clock time and local time-zone offset come from the [`Host`]
//! hooks (defaulting to the OS clock and, on Windows, the registry
//! `TimeZoneInformation` read once per process without `unsafe`).

use crate::heap::shape::{ATTR_CONFIGURABLE, ATTR_HIDDEN};
use crate::heap::{Kind, WellKnown};
use crate::value::{ObjRef, Value};
use crate::vm::convert::Hint;
use crate::vm::native::{Args, NativeSpec};
use crate::vm::{Cx, Host, Intrinsic, JsResult};
use feather_date::{MS_PER_DAY, MS_PER_MINUTE, TimeZone};
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

// ----- System clock & local time zone (safe Rust) -----

/// Current UTC wall-clock time in milliseconds since the Unix epoch.
pub(crate) fn system_now_ms() -> f64 {
    match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(d) => (d.as_millis() as u64) as f64,
        Err(e) => -((e.duration().as_millis() as u64) as f64),
    }
}

#[derive(Clone, Copy, Debug)]
struct TransitionRule {
    year: u16,
    month: u16,
    dow: u16,
    day: u16,
    hour: u16,
    minute: u16,
    second: u16,
    ms: u16,
}

impl TransitionRule {
    fn from_hex_le(hex: &str) -> Option<Self> {
        let s = hex.trim();
        if s.len() < 32 {
            return None;
        }
        let mut bytes = [0u8; 16];
        for (i, slot) in bytes.iter_mut().enumerate() {
            *slot = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).ok()?;
        }
        let u = |k: usize| u16::from_le_bytes([bytes[k * 2], bytes[k * 2 + 1]]);
        Some(Self {
            year: u(0),
            month: u(1),
            dow: u(2),
            day: u(3),
            hour: u(4),
            minute: u(5),
            second: u(6),
            ms: u(7),
        })
    }

    fn local_ms_for_year(self, year: f64) -> f64 {
        let month0 = f64::from(self.month.saturating_sub(1));
        let dom = if self.year != 0 {
            f64::from(self.day)
        } else {
            let first_day = feather_date::make_day(year, month0, 1.0);
            let first_dow = feather_date::week_day(first_day * MS_PER_DAY) as i32;
            let target_dow = i32::from(self.dow);
            let offset = (target_dow - first_dow).rem_euclid(7);
            if self.day < 5 {
                f64::from(1 + offset + (i32::from(self.day) - 1) * 7)
            } else {
                // 5 means the last occurrence of `dow` in the month.
                let mut d = 1 + offset + 3 * 7;
                let dim = days_in_month(year, self.month);
                if d + 7 <= dim {
                    d += 7;
                }
                f64::from(d)
            }
        };
        let day = feather_date::make_day(year, month0, dom);
        let time = feather_date::make_time(
            f64::from(self.hour),
            f64::from(self.minute),
            f64::from(self.second),
            f64::from(self.ms),
        );
        feather_date::make_date(day, time)
    }
}

fn days_in_month(year: f64, month1: u16) -> i32 {
    match month1 {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if feather_date::days_in_year(year) == 366.0 {
                29
            } else {
                28
            }
        }
        _ => 30,
    }
}

#[derive(Debug)]
struct SystemTz {
    /// Standard offset `local - utc` in milliseconds.
    std_offset_ms: f64,
    /// Daylight offset `local - utc` in milliseconds.
    dst_offset_ms: f64,
    dst: Option<(TransitionRule, TransitionRule)>,
    std_name: Option<String>,
    dst_name: Option<String>,
}

impl SystemTz {
    fn utc() -> Self {
        Self {
            std_offset_ms: 0.0,
            dst_offset_ms: 0.0,
            dst: None,
            std_name: Some("Coordinated Universal Time".to_string()),
            dst_name: None,
        }
    }

    fn is_dst(&self, utc_ms: f64) -> bool {
        let Some((daylight_start, standard_start)) = self.dst else {
            return false;
        };
        if !utc_ms.is_finite() {
            return false;
        }
        let approx_year = feather_date::year_from_time(utc_ms + self.std_offset_ms);
        if !approx_year.is_finite() {
            return false;
        }
        // Windows `DaylightStart` is in standard local time; `StandardStart` is in daylight local time.
        let dst_start_utc = daylight_start.local_ms_for_year(approx_year) - self.std_offset_ms;
        let std_start_utc = standard_start.local_ms_for_year(approx_year) - self.dst_offset_ms;
        if dst_start_utc < std_start_utc {
            // Northern hemisphere.
            utc_ms >= dst_start_utc && utc_ms < std_start_utc
        } else {
            // Southern hemisphere.
            utc_ms >= dst_start_utc || utc_ms < std_start_utc
        }
    }

    fn offset_ms(&self, utc_ms: f64) -> f64 {
        if self.is_dst(utc_ms) {
            self.dst_offset_ms
        } else {
            self.std_offset_ms
        }
    }

    fn name(&self, utc_ms: f64) -> Option<String> {
        if self.is_dst(utc_ms) {
            self.dst_name.clone().or_else(|| self.std_name.clone())
        } else {
            self.std_name.clone()
        }
    }
}

#[cfg(windows)]
fn parse_reg_i32(val: &str) -> Option<i32> {
    let s = val.trim();
    if let Some(hex) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        u32::from_str_radix(hex, 16).ok().map(|u| u as i32)
    } else {
        s.parse::<i32>().ok()
    }
}

#[cfg(windows)]
fn read_windows_tz() -> Option<SystemTz> {
    use std::os::windows::process::CommandExt;
    use std::process::Command;

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let output = Command::new("reg")
        .args([
            "query",
            r"HKLM\SYSTEM\CurrentControlSet\Control\TimeZoneInformation",
        ])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let mut bias: Option<i32> = None;
    let mut std_bias: i32 = 0;
    let mut dst_bias: i32 = 0;
    let mut dst_disabled: i32 = 0;
    let mut std_start: Option<TransitionRule> = None;
    let mut dst_start: Option<TransitionRule> = None;
    let mut key_name: Option<String> = None;
    let mut std_name: Option<String> = None;
    let mut dst_name: Option<String> = None;

    for line in text.lines() {
        let trimmed = line.trim();
        let mut parts = trimmed.splitn(3, "    ");
        let Some(name) = parts.next().map(str::trim) else {
            continue;
        };
        let Some(_kind) = parts.next().map(str::trim) else {
            continue;
        };
        let Some(value) = parts.next().map(str::trim) else {
            continue;
        };
        match name {
            "Bias" => bias = parse_reg_i32(value),
            "StandardBias" => {
                if let Some(v) = parse_reg_i32(value) {
                    std_bias = v;
                }
            }
            "DaylightBias" => {
                if let Some(v) = parse_reg_i32(value) {
                    dst_bias = v;
                }
            }
            "DynamicDaylightTimeDisabled" => {
                if let Some(v) = parse_reg_i32(value) {
                    dst_disabled = v;
                }
            }
            "StandardStart" => std_start = TransitionRule::from_hex_le(value),
            "DaylightStart" => dst_start = TransitionRule::from_hex_le(value),
            "TimeZoneKeyName" if !value.is_empty() => key_name = Some(value.to_string()),
            "StandardName" if !value.is_empty() && !value.starts_with('@') => {
                std_name = Some(value.to_string());
            }
            "DaylightName" if !value.is_empty() && !value.starts_with('@') => {
                dst_name = Some(value.to_string());
            }
            _ => {}
        }
    }

    let bias = bias?;
    // Windows sign is `utc - local` in minutes; negate for `local - utc` in ms.
    let std_offset_ms = -f64::from(bias.saturating_add(std_bias)) * MS_PER_MINUTE;
    let dst_offset_ms = -f64::from(bias.saturating_add(dst_bias)) * MS_PER_MINUTE;
    let dst = if dst_disabled == 0
        && let (Some(ds), Some(ss)) = (dst_start, std_start)
        && ds.month != 0
        && ss.month != 0
    {
        Some((ds, ss))
    } else {
        None
    };

    let resolved_std = std_name.or_else(|| key_name.clone());
    let resolved_dst = dst_name.or_else(|| {
        resolved_std.as_ref().map(|s| {
            if let Some(prefix) = s.strip_suffix(" Standard Time") {
                format!("{prefix} Daylight Time")
            } else {
                s.clone()
            }
        })
    });

    Some(SystemTz {
        std_offset_ms,
        dst_offset_ms,
        dst,
        std_name: resolved_std,
        dst_name: resolved_dst,
    })
}

fn system_tz() -> &'static SystemTz {
    static TZ: OnceLock<SystemTz> = OnceLock::new();
    TZ.get_or_init(|| {
        #[cfg(windows)]
        {
            read_windows_tz().unwrap_or_else(SystemTz::utc)
        }
        #[cfg(not(windows))]
        {
            SystemTz::utc()
        }
    })
}

pub(crate) fn system_timezone_offset_ms(utc_ms: f64) -> f64 {
    system_tz().offset_ms(utc_ms)
}

pub(crate) fn system_timezone_name(utc_ms: f64) -> Option<String> {
    system_tz().name(utc_ms)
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

fn to_locale_string(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let (_, t) = this_time_value(cx, this, "toLocaleString")?;
    let text = feather_date::to_string(t, &HostTz(cx.host));
    Ok(cx.string(&text))
}

fn to_locale_date_string(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let (_, t) = this_time_value(cx, this, "toLocaleDateString")?;
    let text = feather_date::to_date_string(t, &HostTz(cx.host));
    Ok(cx.string(&text))
}

fn to_locale_time_string(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let (_, t) = this_time_value(cx, this, "toLocaleTimeString")?;
    let text = feather_date::to_time_string(t, &HostTz(cx.host));
    Ok(cx.string(&text))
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
