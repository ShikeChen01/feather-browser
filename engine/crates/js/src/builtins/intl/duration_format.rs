//! `Intl.DurationFormat` (ECMA-402 ES2025 1).
//!
//! Each unit is formatted by an ICU number formatter (unit style, or a
//! plain number for the numeric `h:mm:ss` run) and the pieces are joined
//! by ICU's unit list pattern, as PartitionDurationFormatPattern says.

use super::number_format::number_parts;
use super::{
    OptValue, canonicalize_locale_list, get_number_option, get_options_object, get_string_option,
    icu_error, incompatible, install, is_unicode_type, new_service, numbering_data,
    options_object, parts_array, resolve_locale, state, state_mut, supported_locales_of,
};
use crate::value::{ObjRef, Value};
use crate::vm::native::{Args, NativeSpec};
use crate::vm::{Cx, Intrinsic, JsResult};
use feather_icu::intl::Formatted;
use feather_icu::{ListFormatter, ListStyle, ListType, NumberFormatter};

/// The units, largest first, with their singular names.
const UNITS: [(&str, &str); 10] = [
    ("years", "year"),
    ("months", "month"),
    ("weeks", "week"),
    ("days", "day"),
    ("hours", "hour"),
    ("minutes", "minute"),
    ("seconds", "second"),
    ("milliseconds", "millisecond"),
    ("microseconds", "microsecond"),
    ("nanoseconds", "nanosecond"),
];

const HOURS: usize = 4;
const MINUTES: usize = 5;
const SECONDS: usize = 6;

struct DurationFormatState {
    locale: String,
    data_locale: String,
    numbering: String,
    style: &'static str,
    /// Style and display of each unit of [`UNITS`].
    units: [(&'static str, &'static str); 10],
    fractional_digits: Option<u32>,
    /// Number formatters by skeleton, made on first use.
    formatters: Vec<(String, NumberFormatter)>,
    list: Option<ListFormatter>,
}

static CONSTRUCTOR: NativeSpec = NativeSpec::constructor("DurationFormat", 0, construct);
static STATICS: &[NativeSpec] = &[NativeSpec::function("supportedLocalesOf", 1, supported)];
static METHODS: &[NativeSpec] = &[
    NativeSpec::function("resolvedOptions", 0, resolved_options),
    NativeSpec::function("format", 1, format),
    NativeSpec::function("formatToParts", 1, format_to_parts),
];

pub(super) fn create(cx: &mut Cx<'_>, intl: ObjRef) {
    install(
        cx,
        intl,
        &CONSTRUCTOR,
        Intrinsic::IntlDurationFormat,
        Intrinsic::IntlDurationFormatPrototype,
        "Intl.DurationFormat",
        STATICS,
        METHODS,
    );
}

fn supported(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    supported_locales_of(cx, &args)
}

fn static_str(s: &str) -> &'static str {
    match s {
        "long" => "long",
        "short" => "short",
        "narrow" => "narrow",
        "numeric" => "numeric",
        "2-digit" => "2-digit",
        "fractional" => "fractional",
        "always" => "always",
        "auto" => "auto",
        _ => "digital",
    }
}

/// GetDurationUnitOptions.
fn unit_options(
    cx: &mut Cx<'_>,
    options: ObjRef,
    index: usize,
    base_style: &str,
    prev_style: &str,
) -> JsResult<(&'static str, &'static str)> {
    let unit = UNITS[index].0;
    let (styles, digital_base): (&[&str], &str) = match index {
        0..=3 => (&["long", "short", "narrow"], "short"),
        4..=6 => (&["long", "short", "narrow", "numeric", "2-digit"], "numeric"),
        _ => (&["long", "short", "narrow", "numeric"], "numeric"),
    };
    let style = get_string_option(cx, options, unit, styles, None)?;
    let mut display_default = "always";
    let mut style: &'static str = match style {
        Some(s) => static_str(&s),
        None => {
            if base_style == "digital" {
                if !(HOURS..=SECONDS).contains(&index) {
                    display_default = "auto";
                }
                static_str(digital_base)
            } else if matches!(prev_style, "fractional" | "numeric" | "2-digit") {
                if index != MINUTES && index != SECONDS {
                    display_default = "auto";
                }
                "numeric"
            } else {
                display_default = "auto";
                static_str(base_style)
            }
        }
    };
    if style == "numeric" && index > SECONDS {
        style = "fractional";
        display_default = "auto";
    }
    let display_field = format!("{unit}Display");
    let display = get_string_option(
        cx,
        options,
        &display_field,
        &["auto", "always"],
        Some(display_default),
    )?;
    let display = static_str(display.as_deref().unwrap_or(display_default));
    if display == "always" && style == "fractional" {
        return Err(cx.range_error(&format!("{unit}Display must be \"auto\" with numeric {unit}")));
    }
    if prev_style == "fractional" && style != "fractional" {
        return Err(cx.range_error(&format!("Invalid {unit} style after a fractional unit")));
    }
    if matches!(prev_style, "numeric" | "2-digit") {
        if !matches!(style, "fractional" | "numeric" | "2-digit") {
            return Err(cx.range_error(&format!("Invalid {unit} style after a numeric unit")));
        }
        if index == MINUTES || index == SECONDS {
            style = "2-digit";
        }
    }
    Ok((style, display))
}

fn construct(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    if !args.is_construct() {
        return Err(cx.type_error("Constructor Intl.DurationFormat requires 'new'"));
    }
    let proto =
        cx.prototype_from_constructor(args.new_target, Intrinsic::IntlDurationFormatPrototype)?;
    cx.root(Value::object(proto));
    let locales = args.get(cx, 0);
    let options = args.get(cx, 1);
    let requested = canonicalize_locale_list(cx, locales)?;
    let options = get_options_object(cx, options)?;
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
    let style = get_string_option(
        cx,
        options,
        "style",
        &["long", "short", "narrow", "digital"],
        Some("short"),
    )?;
    let style = static_str(style.as_deref().unwrap_or("short"));
    let mut units = [("short", "auto"); 10];
    let mut prev = "";
    for (index, slot) in units.iter_mut().enumerate() {
        let (s, d) = unit_options(cx, options, index, style, prev)?;
        *slot = (s, d);
        prev = s;
    }
    let fractional_digits =
        get_number_option(cx, options, "fractionalDigits", 0.0, 9.0, None)?.map(|n| n as u32);
    let state_value = DurationFormatState {
        locale: resolved.locale,
        data_locale: resolved.data_locale,
        numbering,
        style,
        units,
        fractional_digits,
        formatters: Vec::new(),
        list: None,
    };
    Ok(Value::object(new_service(cx, proto, state_value, 0)))
}

fn check(cx: &mut Cx<'_>, this: Value, method: &str) -> JsResult<()> {
    if state::<DurationFormatState>(cx, this).is_some() {
        Ok(())
    } else {
        Err(incompatible(cx, method))
    }
}

fn resolved_options(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    check(cx, this, "Intl.DurationFormat.prototype.resolvedOptions")?;
    let Some(s) = state::<DurationFormatState>(cx, this) else {
        return Ok(Value::UNDEFINED);
    };
    let mut entries = vec![
        ("locale", OptValue::Str(s.locale.clone())),
        ("numberingSystem", OptValue::Str(s.numbering.clone())),
        ("style", OptValue::Str(s.style.to_string())),
    ];
    const DISPLAYS: [&str; 10] = [
        "yearsDisplay",
        "monthsDisplay",
        "weeksDisplay",
        "daysDisplay",
        "hoursDisplay",
        "minutesDisplay",
        "secondsDisplay",
        "millisecondsDisplay",
        "microsecondsDisplay",
        "nanosecondsDisplay",
    ];
    for (index, (style, display)) in s.units.iter().enumerate() {
        let style = if *style == "fractional" {
            "numeric"
        } else {
            style
        };
        entries.push((UNITS[index].0, OptValue::Str(style.to_string())));
        entries.push((DISPLAYS[index], OptValue::Str(display.to_string())));
    }
    entries.push((
        "fractionalDigits",
        s.fractional_digits
            .map_or(OptValue::None, |n| OptValue::Num(f64::from(n))),
    ));
    options_object(cx, &entries)
}

/// ToDurationRecord: the ten fields as integers.
fn to_duration_record(cx: &mut Cx<'_>, input: Value) -> JsResult<[i128; 10]> {
    let mut input = input;
    if input.is_string() {
        // A Temporal duration string, through Temporal.Duration.from.
        let ctor = cx.intrinsic(Intrinsic::TemporalDuration);
        let from = cx.get_named(ctor, "from")?;
        if !cx.is_callable(from) {
            return Err(cx.range_error("Invalid duration string"));
        }
        input = cx.call(from, Value::object(ctor), &[input])?;
        cx.root(input);
    }
    let Some(object) = input.as_object() else {
        return Err(cx.type_error("Duration must be an object"));
    };
    // A Temporal.Duration gives its internal slots (its getters may be
    // replaced).
    if let Some(o) = crate::builtins::temporal::as_temporal(cx, input, crate::builtins::temporal::T_DURATION) {
        let fields = crate::builtins::temporal::read_duration(cx, o);
        let mut record = [0i128; 10];
        for (r, f) in record.iter_mut().zip(fields) {
            *r = f as i128;
        }
        return Ok(record);
    }
    const ALPHABETICAL: [usize; 10] = [3, 4, 8, 7, 5, 1, 9, 6, 2, 0];
    let mut record = [0i128; 10];
    let mut any = false;
    for index in ALPHABETICAL {
        let value = cx.get_named(object, UNITS[index].0)?;
        if value.is_undefined() {
            continue;
        }
        any = true;
        let n = cx.to_number(value)?;
        if !n.is_finite() || n.trunc() != n {
            return Err(cx.range_error(&format!("{} must be an integer", UNITS[index].0)));
        }
        if n.abs() > 1e30 {
            return Err(cx.range_error("Duration is out of range"));
        }
        record[index] = n as i128;
    }
    if !any {
        return Err(cx.type_error("Duration must have at least one unit"));
    }
    // IsValidDuration.
    let positive = record.iter().any(|v| *v > 0);
    let negative = record.iter().any(|v| *v < 0);
    if positive && negative {
        return Err(cx.range_error("Duration fields must have one sign"));
    }
    let limit32 = 1i128 << 32;
    if record[..3].iter().any(|v| v.abs() >= limit32) {
        return Err(cx.range_error("Duration is out of range"));
    }
    let ns: i128 = record[3] * 86_400_000_000_000
        + record[4] * 3_600_000_000_000
        + record[5] * 60_000_000_000
        + record[6] * 1_000_000_000
        + record[7] * 1_000_000
        + record[8] * 1_000
        + record[9];
    if (ns / 1_000_000_000).abs() >= (1i128 << 53) {
        return Err(cx.range_error("Duration is out of range"));
    }
    Ok(record)
}

/// The decimal of `record[index]` with the smaller units below it as a
/// fraction (ComputeFractionalDigits).
fn fractional(record: &[i128; 10], index: usize) -> String {
    let ns: i128 = match index {
        SECONDS => {
            record[6] * 1_000_000_000 + record[7] * 1_000_000 + record[8] * 1_000 + record[9]
        }
        7 => record[7] * 1_000_000 + record[8] * 1_000 + record[9],
        _ => record[8] * 1_000 + record[9],
    };
    let scale: i128 = match index {
        SECONDS => 1_000_000_000,
        7 => 1_000_000,
        _ => 1_000,
    };
    let negative = ns < 0;
    let ns = ns.abs();
    let (q, r) = (ns / scale, ns % scale);
    let digits = scale.to_string().len() - 1;
    let mut frac = format!("{r:0digits$}");
    while frac.ends_with('0') {
        frac.pop();
    }
    let sign = if negative { "-" } else { "" };
    if frac.is_empty() {
        format!("{sign}{q}")
    } else {
        format!("{sign}{q}.{frac}")
    }
}

/// One formatted piece: (type, text, unit).
type Piece = (String, Vec<u16>, Option<&'static str>);

fn format_number(
    cx: &mut Cx<'_>,
    this: Value,
    skeleton: &str,
    decimal: &str,
) -> JsResult<Formatted> {
    let have = state::<DurationFormatState>(cx, this)
        .is_some_and(|s| s.formatters.iter().any(|(k, _)| k == skeleton));
    if !have {
        let made = match state::<DurationFormatState>(cx, this) {
            Some(s) => NumberFormatter::from_skeleton(&s.data_locale, skeleton),
            None => Err(feather_icu::IcuError::Unavailable),
        };
        let made = made.map_err(|e| icu_error(cx, e))?;
        if let Some(s) = state_mut::<DurationFormatState>(cx, this) {
            if s.formatters.len() >= 32 {
                s.formatters.remove(0);
            }
            s.formatters.push((skeleton.to_string(), made));
        }
    }
    let result = match state::<DurationFormatState>(cx, this)
        .and_then(|s| s.formatters.iter().find(|(k, _)| k == skeleton))
    {
        Some((_, f)) => f.format_decimal_raw(decimal),
        None => Err(feather_icu::IcuError::Unavailable),
    };
    result.map_err(|e| icu_error(cx, e))
}

/// PartitionDurationFormatPattern.
fn partition(cx: &mut Cx<'_>, this: Value, record: &[i128; 10]) -> JsResult<Vec<Piece>> {
    let Some(s) = state::<DurationFormatState>(cx, this) else {
        return Err(incompatible(cx, "Intl.DurationFormat.prototype.format"));
    };
    let units = s.units;
    let numbering = s.numbering.clone();
    let fractional_digits = s.fractional_digits;
    let list_style = match s.style {
        "long" => ListStyle::Long,
        "narrow" => ListStyle::Narrow,
        _ => ListStyle::Short,
    };
    let negative = record.iter().any(|v| *v < 0);
    let mut result: Vec<Vec<Piece>> = Vec::new();
    let mut need_separator = false;
    let mut sign_displayed = true;
    for (index, &(style, display)) in units.iter().enumerate() {
        let (_, singular) = UNITS[index];
        let mut decimal = record[index].to_string();
        let mut precision: Option<String> = None;
        let mut done = false;
        if (SECONDS..=8).contains(&index) && units[index + 1].0 == "fractional" {
            decimal = fractional(record, index);
            let (min, max) = match fractional_digits {
                Some(n) => (n, n),
                None => (0, 9),
            };
            precision = Some(format!(
                ".{}{} rounding-mode-down",
                "0".repeat(min as usize),
                "#".repeat((max - min) as usize)
            ));
            done = true;
        }
        let is_zero = decimal.trim_start_matches('-').bytes().all(|b| b == b'0' || b == b'.');
        let display_required = index == MINUTES
            && need_separator
            && (units[SECONDS].1 == "always" || record[SECONDS..].iter().any(|v| *v != 0));
        if !is_zero || display != "auto" || display_required {
            let mut stems: Vec<String> = Vec::new();
            if sign_displayed {
                sign_displayed = false;
                if is_zero && negative {
                    decimal = "-0".to_string();
                }
            } else {
                stems.push("sign-never".to_string());
            }
            stems.push(format!("numbering-system/{numbering}"));
            let numeric = style == "numeric" || style == "2-digit";
            if style == "2-digit" {
                stems.push("integer-width/*00".to_string());
            }
            if numeric {
                stems.push("group-off".to_string());
            } else {
                stems.push(format!("unit/{singular}"));
                stems.push(
                    match style {
                        "long" => "unit-width-full-name",
                        "narrow" => "unit-width-narrow",
                        _ => "unit-width-short",
                    }
                    .to_string(),
                );
            }
            stems.push(precision.clone().unwrap_or_else(|| ".### rounding-mode-half-up".to_string()));
            let skeleton = stems.join(" ");
            let f = format_number(cx, this, &skeleton, &decimal)?;
            let parts = number_parts(&f, false, false, false);
            let mut list: Vec<Piece> = if need_separator {
                let mut last = result.pop().unwrap_or_default();
                last.push(("literal".to_string(), vec![u16::from(b':')], None));
                last
            } else {
                Vec::new()
            };
            for (kind, value, _) in parts {
                list.push((kind, value, Some(singular)));
            }
            if !need_separator && numeric {
                need_separator = true;
            }
            result.push(list);
        }
        if done {
            break;
        }
    }
    // ListFormatParts.
    let strings: Vec<String> = result
        .iter()
        .map(|parts| {
            let units: Vec<u16> = parts.iter().flat_map(|p| p.1.iter().copied()).collect();
            String::from_utf16_lossy(&units)
        })
        .collect();
    let needs_list = state::<DurationFormatState>(cx, this).is_some_and(|s| s.list.is_none());
    if needs_list {
        let made = match state::<DurationFormatState>(cx, this) {
            Some(s) => ListFormatter::new(&s.data_locale, ListType::Unit, list_style),
            None => Err(feather_icu::IcuError::Unavailable),
        };
        let made = made.map_err(|e| icu_error(cx, e))?;
        if let Some(s) = state_mut::<DurationFormatState>(cx, this) {
            s.list = Some(made);
        }
    }
    let formatted = match state::<DurationFormatState>(cx, this).and_then(|s| s.list.as_ref()) {
        Some(l) => l.format_to_parts(&strings),
        None => Err(feather_icu::IcuError::Unavailable),
    };
    let formatted = formatted.map_err(|e| icu_error(cx, e))?;
    let mut pieces = result.into_iter();
    let mut out = Vec::new();
    for part in formatted.parts {
        if part.kind == feather_icu::ListPartKind::Element {
            out.extend(pieces.next().unwrap_or_default());
        } else {
            out.push(("literal".to_string(), part.value.encode_utf16().collect(), None));
        }
    }
    Ok(out)
}

fn format(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    check(cx, this, "Intl.DurationFormat.prototype.format")?;
    let duration = args.get(cx, 0);
    let record = to_duration_record(cx, duration)?;
    let pieces = partition(cx, this, &record)?;
    let text: Vec<u16> = pieces.iter().flat_map(|p| p.1.iter().copied()).collect();
    Ok(cx.string_from_units(&text))
}

fn format_to_parts(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    check(cx, this, "Intl.DurationFormat.prototype.formatToParts")?;
    let duration = args.get(cx, 0);
    let record = to_duration_record(cx, duration)?;
    let pieces = partition(cx, this, &record)?;
    let mut parts = Vec::new();
    for (kind, value, unit) in pieces {
        let extra = match unit {
            Some(u) => {
                let v = cx.string(u);
                cx.root(v);
                vec![("unit", v)]
            }
            None => Vec::new(),
        };
        parts.push((kind, value, extra));
    }
    parts_array(cx, &parts)
}

/// Temporal.Duration.prototype.toLocaleString: an `Intl.DurationFormat`
/// for (locales, options) formats the duration.
pub(crate) fn duration_to_locale_string(
    cx: &mut Cx<'_>,
    duration: Value,
    locales: Value,
    options: Value,
) -> JsResult<Value> {
    let ctor = cx.intrinsic(Intrinsic::IntlDurationFormat);
    let format = cx.construct(Value::object(ctor), &[locales, options], Value::object(ctor))?;
    cx.root(format);
    let record = to_duration_record(cx, duration)?;
    let pieces = partition(cx, format, &record)?;
    let text: Vec<u16> = pieces.iter().flat_map(|p| p.1.iter().copied()).collect();
    Ok(cx.string_from_units(&text))
}
