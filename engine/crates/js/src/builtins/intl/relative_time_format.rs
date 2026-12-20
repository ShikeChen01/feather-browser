//! `Intl.RelativeTimeFormat` (ECMA-402 18).

use super::{
    OptValue, canonicalize_locale_list, coerce_options_to_object, get_string_option, icu_error,
    incompatible, install, is_unicode_type, new_service, numbering_data, options_object,
    parts_array, resolve_locale, state, supported_locales_of,
};
use crate::value::{ObjRef, Value};
use crate::vm::native::{Args, NativeSpec};
use crate::vm::{Cx, Intrinsic, JsResult};
use feather_icu::{RelativeTimeFormatter, RelativeTimeNumeric, RelativeTimeStyle, RelativeTimeUnit};

struct RelativeTimeFormatState {
    locale: String,
    style: &'static str,
    numeric: &'static str,
    numbering: String,
    icu: RelativeTimeFormatter,
}

static CONSTRUCTOR: NativeSpec = NativeSpec::constructor("RelativeTimeFormat", 0, construct);
static STATICS: &[NativeSpec] = &[NativeSpec::function("supportedLocalesOf", 1, supported)];
static METHODS: &[NativeSpec] = &[
    NativeSpec::function("format", 2, format),
    NativeSpec::function("formatToParts", 2, format_to_parts),
    NativeSpec::function("resolvedOptions", 0, resolved_options),
];

pub(super) fn create(cx: &mut Cx<'_>, intl: ObjRef) {
    install(
        cx,
        intl,
        &CONSTRUCTOR,
        Intrinsic::IntlRelativeTimeFormat,
        Intrinsic::IntlRelativeTimeFormatPrototype,
        "Intl.RelativeTimeFormat",
        STATICS,
        METHODS,
    );
}

fn supported(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    supported_locales_of(cx, &args)
}

fn construct(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    if !args.is_construct() {
        return Err(cx.type_error("Constructor Intl.RelativeTimeFormat requires 'new'"));
    }
    let proto =
        cx.prototype_from_constructor(args.new_target, Intrinsic::IntlRelativeTimeFormatPrototype)?;
    cx.root(Value::object(proto));
    let locales = args.get(cx, 0);
    let options = args.get(cx, 1);
    let requested = canonicalize_locale_list(cx, locales)?;
    let options = coerce_options_to_object(cx, options)?;
    get_string_option(cx, options, "localeMatcher", &["lookup", "best fit"], Some("best fit"))?;
    let numbering = get_string_option(cx, options, "numberingSystem", &[], None)?;
    if let Some(n) = &numbering
        && !is_unicode_type(n)
    {
        return Err(cx.range_error("Invalid numberingSystem"));
    }
    let resolved = resolve_locale(cx, &requested, &["nu"], &[("nu", numbering)], &|_, locale| {
        numbering_data(locale)
    });
    let numbering = resolved.get("nu").unwrap_or("latn").to_string();
    let style = get_string_option(cx, options, "style", &["long", "short", "narrow"], Some("long"))?;
    let (style, icu_style) = match style.as_deref() {
        Some("short") => ("short", RelativeTimeStyle::Short),
        Some("narrow") => ("narrow", RelativeTimeStyle::Narrow),
        _ => ("long", RelativeTimeStyle::Long),
    };
    let numeric = get_string_option(cx, options, "numeric", &["always", "auto"], Some("always"))?;
    let (numeric, icu_numeric) = match numeric.as_deref() {
        Some("auto") => ("auto", RelativeTimeNumeric::Auto),
        _ => ("always", RelativeTimeNumeric::Always),
    };
    let icu_locale = resolved.icu_locale(&[("nu", &numbering)]);
    let icu = match RelativeTimeFormatter::new(&icu_locale, icu_style, icu_numeric) {
        Ok(icu) => icu,
        Err(e) => return Err(icu_error(cx, e)),
    };
    let state_value = RelativeTimeFormatState {
        locale: resolved.locale,
        style,
        numeric,
        numbering,
        icu,
    };
    Ok(Value::object(new_service(cx, proto, state_value, 0)))
}

fn check(cx: &mut Cx<'_>, this: Value, method: &str) -> JsResult<()> {
    if state::<RelativeTimeFormatState>(cx, this).is_some() {
        Ok(())
    } else {
        Err(incompatible(cx, method))
    }
}

/// SingularRelativeTimeUnit (18.5.1).
fn singular_unit(unit: &str) -> Option<RelativeTimeUnit> {
    Some(match unit {
        "second" | "seconds" => RelativeTimeUnit::Second,
        "minute" | "minutes" => RelativeTimeUnit::Minute,
        "hour" | "hours" => RelativeTimeUnit::Hour,
        "day" | "days" => RelativeTimeUnit::Day,
        "week" | "weeks" => RelativeTimeUnit::Week,
        "month" | "months" => RelativeTimeUnit::Month,
        "quarter" | "quarters" => RelativeTimeUnit::Quarter,
        "year" | "years" => RelativeTimeUnit::Year,
        _ => return None,
    })
}

fn arguments(cx: &mut Cx<'_>, args: &Args) -> JsResult<(f64, RelativeTimeUnit)> {
    let value = args.get(cx, 0);
    let unit = args.get(cx, 1);
    let value = cx.to_number(value)?;
    let unit = cx.to_rust_string(unit)?;
    if !value.is_finite() {
        return Err(cx.range_error("Invalid value: must be finite"));
    }
    match singular_unit(&unit) {
        Some(u) => Ok((value, u)),
        None => Err(cx.range_error(&format!("Invalid unit argument for format() '{unit}'"))),
    }
}

fn format(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    check(cx, this, "Intl.RelativeTimeFormat.prototype.format")?;
    let (value, unit) = arguments(cx, &args)?;
    let result = match state::<RelativeTimeFormatState>(cx, this) {
        Some(s) => s.icu.format(value, unit),
        None => return Err(incompatible(cx, "Intl.RelativeTimeFormat.prototype.format")),
    };
    match result {
        Ok(text) => Ok(cx.string(&text)),
        Err(e) => Err(icu_error(cx, e)),
    }
}

fn format_to_parts(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    check(cx, this, "Intl.RelativeTimeFormat.prototype.formatToParts")?;
    let (value, unit) = arguments(cx, &args)?;
    let result = match state::<RelativeTimeFormatState>(cx, this) {
        Some(s) => s.icu.format_to_parts(value, unit),
        None => return Err(incompatible(cx, "Intl.RelativeTimeFormat.prototype.formatToParts")),
    };
    let formatted = result.map_err(|e| icu_error(cx, e))?;
    let mut parts = Vec::new();
    for p in &formatted.parts {
        let extra = match p.unit {
            Some(u) => vec![("unit", cx.string(u.as_str()))],
            None => Vec::new(),
        };
        parts.push((p.kind.as_str().to_string(), p.value.encode_utf16().collect(), extra));
    }
    for (_, _, extra) in &parts {
        for (_, v) in extra {
            cx.root(*v);
        }
    }
    parts_array(cx, &parts)
}

fn resolved_options(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    check(cx, this, "Intl.RelativeTimeFormat.prototype.resolvedOptions")?;
    let Some(s) = state::<RelativeTimeFormatState>(cx, this) else {
        return Ok(Value::UNDEFINED);
    };
    let entries = [
        ("locale", OptValue::Str(s.locale.clone())),
        ("style", OptValue::Str(s.style.to_string())),
        ("numeric", OptValue::Str(s.numeric.to_string())),
        ("numberingSystem", OptValue::Str(s.numbering.clone())),
    ];
    options_object(cx, &entries)
}
