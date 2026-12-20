//! `Temporal.Now`.

use super::*;
use crate::vm::native::Args;

static FUNCTIONS: &[NativeSpec] = &[
    NativeSpec::function("instant", 0, instant),
    NativeSpec::function("plainDateISO", 0, plain_date_iso),
    NativeSpec::function("plainDateTimeISO", 0, plain_date_time_iso),
    NativeSpec::function("plainTimeISO", 0, plain_time_iso),
    NativeSpec::function("timeZoneId", 0, time_zone_id),
    NativeSpec::function("zonedDateTimeISO", 0, zoned_date_time_iso),
];

pub(super) fn create(cx: &mut Cx<'_>) -> ObjRef {
    let now = cx.new_object();
    cx.set_intrinsic(Intrinsic::TemporalNow, now);
    cx.define_functions(now, FUNCTIONS);
    define_tag(cx, now, "Temporal.Now");
    now
}

/// SystemUTCEpochNanoseconds.
fn now_ns(cx: &mut Cx<'_>) -> i128 {
    let ms = cx.host.now_ms();
    let ms = if ms.is_finite() { ms.clamp(-8.64e15, 8.64e15) } else { 0.0 };
    // In integers: `ms * 1e6` as a double is off by up to 128 ns at
    // today's times, which can put the instant before `Date.now()`.
    let whole = ms.trunc();
    (whole as i128) * 1_000_000 + ((ms - whole) * 1e6) as i128
}

/// The time zone argument, or the system time zone.
fn zone_arg(cx: &mut Cx<'_>, v: Value) -> JsResult<String> {
    if v.is_undefined() {
        let id = cx
            .host
            .default_timezone_id()
            .unwrap_or_else(|| crate::builtins::timezone::system_zone_id());
        return Ok(match parse::parse_tz_identifier(id).map(|p| tz_from_parsed(cx, p)) {
            Some(Ok(tz)) => tz,
            _ => "UTC".to_string(),
        });
    }
    to_tz_identifier(cx, v)
}

fn instant(cx: &mut Cx<'_>, _this: Value, _args: Args) -> JsResult<Value> {
    let ns = now_ns(cx);
    create_instant(cx, ns, None)
}

fn time_zone_id(cx: &mut Cx<'_>, _this: Value, _args: Args) -> JsResult<Value> {
    let tz = zone_arg(cx, Value::UNDEFINED)?;
    Ok(cx.string(&tz))
}

fn zoned_date_time_iso(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let tz = zone_arg(cx, args.get(cx, 0))?;
    let ns = now_ns(cx);
    create_zoned(cx, ns, &tz, Calendar::Iso8601, None)
}

fn date_time_now(cx: &mut Cx<'_>, args: &Args) -> JsResult<iso::IsoDateTime> {
    let tz = zone_arg(cx, args.get(cx, 0))?;
    let ns = now_ns(cx);
    Ok(zone::date_time_for(&tz, ns))
}

fn plain_date_time_iso(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let dt = date_time_now(cx, &args)?;
    create_date_time(cx, dt, Calendar::Iso8601, None)
}

fn plain_date_iso(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let dt = date_time_now(cx, &args)?;
    create_date(cx, dt.date, Calendar::Iso8601, None)
}

fn plain_time_iso(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let dt = date_time_now(cx, &args)?;
    create_time(cx, dt.time, None)
}
