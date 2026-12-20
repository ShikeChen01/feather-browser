//! `Intl.DateTimeFormat` (ECMA-402 11) and the `toLocale*String` methods
//! of `Date`.
//!
//! The options become an ICU skeleton (or the locale's style pattern),
//! ICU's pattern generator picks the pattern, and a `udat` formatter with
//! the time zone (proleptic Gregorian) formats it. `resolvedOptions`
//! reads the fields back from the pattern, as the spec's "best format".

use super::Part;
use super::number_format::fallback_symbol;
use super::{
    OptValue, calendar_data, canonicalize_locale_list, coerce_options_to_object,
    get_bool_option, get_number_option, get_string_option, icu_error, incompatible, install,
    is_unicode_type, new_service, numbering_data, options_object, parts_array, resolve_locale,
    set_slot, slot, state, supported_locales_of,
};
use crate::builtins::timezone;
use crate::value::{ObjRef, Value};
use crate::vm::native::{Args, NativeSpec};
use crate::vm::{Cx, Intrinsic, JsResult};
use feather_icu::intl::{Formatted, IntervalFormatter, PatternFormatter};
use std::sync::{Mutex, OnceLock};

/// The fields of a format (Table 16), as option strings.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Fields {
    pub weekday: Option<String>,
    pub era: Option<String>,
    pub year: Option<String>,
    pub month: Option<String>,
    pub day: Option<String>,
    pub day_period: Option<String>,
    pub hour: Option<String>,
    pub minute: Option<String>,
    pub second: Option<String>,
    pub fractional: Option<u32>,
    pub time_zone_name: Option<String>,
}

impl Fields {
    fn any_date(&self) -> bool {
        self.weekday.is_some() || self.year.is_some() || self.month.is_some() || self.day.is_some()
    }

    fn any_time(&self) -> bool {
        self.day_period.is_some()
            || self.hour.is_some()
            || self.minute.is_some()
            || self.second.is_some()
            || self.fractional.is_some()
    }
}

pub(crate) struct DateTimeFormatState {
    pub locale: String,
    /// The ICU locale (data locale with `ca` and `nu`).
    pub icu_locale: String,
    pub calendar: String,
    pub numbering: String,
    /// The time zone as `resolvedOptions` reports it.
    pub time_zone: String,
    /// The time zone as ICU takes it.
    pub icu_zone: String,
    pub hour_cycle: Option<String>,
    pub fields: Fields,
    pub date_style: Option<String>,
    pub time_style: Option<String>,
    /// The skeleton for ranges (the pattern's fields).
    pub skeleton: String,
    pub icu: PatternFormatter,
    pub interval: Option<IntervalFormatter>,
    /// The format options as given (before defaults), for the formats of
    /// Temporal objects.
    pub asked: Fields,
    /// The hour cycle and whether an option or the locale forced it.
    pub hc: String,
    pub hc_forced: bool,
    /// Formatters of Temporal objects by type tag, made on first use.
    pub temporal: Vec<(i32, PatternFormatter, Option<IntervalFormatter>)>,
}

static CONSTRUCTOR: NativeSpec = NativeSpec::constructor("DateTimeFormat", 0, construct);
static STATICS: &[NativeSpec] = &[NativeSpec::function("supportedLocalesOf", 1, supported)];
static METHODS: &[NativeSpec] = &[
    NativeSpec::function("resolvedOptions", 0, resolved_options),
    NativeSpec::function("formatToParts", 1, format_to_parts),
    NativeSpec::function("formatRange", 2, format_range),
    NativeSpec::function("formatRangeToParts", 2, format_range_to_parts),
];
static FORMAT_GETTER: NativeSpec = NativeSpec::function("format", 0, get_format);
static BOUND_FORMAT: NativeSpec = NativeSpec::function("", 1, bound_format);

pub(super) fn create(cx: &mut Cx<'_>, intl: ObjRef) {
    let (_, proto) = install(
        cx,
        intl,
        &CONSTRUCTOR,
        Intrinsic::IntlDateTimeFormat,
        Intrinsic::IntlDateTimeFormatPrototype,
        "Intl.DateTimeFormat",
        STATICS,
        METHODS,
    );
    let key = cx.key("format");
    cx.define_accessor(proto, key, Some(&FORMAT_GETTER), None);
}

fn supported(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    supported_locales_of(cx, &args)
}

/// Which fields a caller needs ([[Required]]) and which it defaults.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Which {
    Date,
    Time,
    Any,
    All,
}

/// A time zone option as an offset (`+hh:mm`): the canonical string.
fn offset_zone(text: &str) -> Option<String> {
    let b = text.as_bytes();
    let sign = match b.first()? {
        b'+' => '+',
        b'-' => '-',
        _ => return None,
    };
    let digits = |s: &[u8]| s.iter().all(u8::is_ascii_digit);
    let (h, m) = match b.len() {
        3 if digits(&b[1..3]) => (&text[1..3], "00"),
        5 if digits(&b[1..5]) => (&text[1..3], &text[3..5]),
        6 if b[3] == b':' && digits(&b[1..3]) && digits(&b[4..6]) => (&text[1..3], &text[4..6]),
        _ => return None,
    };
    let (hours, minutes): (u32, u32) = (h.parse().ok()?, m.parse().ok()?);
    if hours > 23 || minutes > 59 {
        return None;
    }
    let sign = if hours == 0 && minutes == 0 { '+' } else { sign };
    Some(format!("{sign}{hours:02}:{minutes:02}"))
}

/// The zone of `timeZone` (identifier as reported, ICU's id), or `None`
/// when it is not a valid zone.
pub(crate) fn resolve_time_zone(text: &str) -> Option<(String, String)> {
    if let Some(offset) = offset_zone(text) {
        let icu = format!("GMT{offset}");
        return Some((offset, icu));
    }
    let (identifier, primary) = timezone::available_named_zone(text)?;
    let icu = if timezone::is_utc_alias(&primary) {
        "UTC".to_string()
    } else {
        primary
    };
    Some((identifier, icu))
}

/// DefaultTimeZone.
pub(crate) fn default_time_zone(cx: &Cx<'_>) -> (String, String) {
    let id = cx
        .host
        .default_timezone_id()
        .unwrap_or_else(|| timezone::system_zone_id());
    resolve_time_zone(id).unwrap_or_else(|| ("UTC".to_string(), "UTC".to_string()))
}

fn hour_cycle_letter(hc: &str) -> char {
    match hc {
        "h11" => 'K',
        "h12" => 'h',
        "h24" => 'k',
        _ => 'H',
    }
}

/// The skeleton of `fields` with the hour letter `hour`.
fn skeleton_of(fields: &Fields, hour: char) -> String {
    let mut s = String::new();
    let mut push = |c: char, n: usize| {
        for _ in 0..n {
            s.push(c);
        }
    };
    let text_width = |v: &str| match v {
        "narrow" => 5,
        "long" => 4,
        _ => 3,
    };
    if let Some(v) = &fields.era {
        push('G', match v.as_str() {
            "narrow" => 5,
            "long" => 4,
            _ => 1,
        });
    }
    if let Some(v) = &fields.year {
        push('y', if v == "2-digit" { 2 } else { 1 });
    }
    if let Some(v) = &fields.month {
        push('M', match v.as_str() {
            "numeric" => 1,
            "2-digit" => 2,
            other => text_width(other),
        });
    }
    if let Some(v) = &fields.weekday {
        push('E', text_width(v));
    }
    if let Some(v) = &fields.day {
        push('d', if v == "2-digit" { 2 } else { 1 });
    }
    if let Some(v) = &fields.day_period {
        push('B', match v.as_str() {
            "narrow" => 5,
            "long" => 4,
            _ => 1,
        });
    }
    if let Some(v) = &fields.hour {
        push(hour, if v == "2-digit" { 2 } else { 1 });
    }
    if let Some(v) = &fields.minute {
        push('m', if v == "2-digit" { 2 } else { 1 });
    }
    if let Some(v) = &fields.second {
        push('s', if v == "2-digit" { 2 } else { 1 });
    }
    if let Some(n) = fields.fractional {
        push('S', n as usize);
    }
    if let Some(v) = &fields.time_zone_name {
        let (c, n) = match v.as_str() {
            "long" => ('z', 4),
            "shortOffset" => ('O', 1),
            "longOffset" => ('O', 4),
            "shortGeneric" => ('v', 1),
            "longGeneric" => ('v', 4),
            _ => ('z', 1),
        };
        push(c, n);
    }
    s
}

/// The pattern's letters (outside quotes) as runs: `(letter, count)`.
fn pattern_runs(pattern: &str) -> Vec<(char, usize)> {
    let mut runs: Vec<(char, usize)> = Vec::new();
    let mut quoted = false;
    let mut prev: Option<char> = None;
    for c in pattern.chars() {
        if c == '\'' {
            quoted = !quoted;
            prev = None;
            continue;
        }
        if quoted || !c.is_ascii_alphabetic() {
            prev = None;
            continue;
        }
        if prev == Some(c)
            && let Some(last) = runs.last_mut()
        {
            last.1 += 1;
        } else {
            runs.push((c, 1));
        }
        prev = Some(c);
    }
    runs
}

/// The fields a pattern shows, and its hour cycle.
fn fields_of_pattern(pattern: &str) -> (Fields, Option<String>) {
    let mut f = Fields::default();
    let mut hc = None;
    let text = |n: usize| -> String {
        match n {
            4 => "long",
            5 => "narrow",
            _ => "short",
        }
        .to_string()
    };
    let digits = |n: usize| -> String { if n == 2 { "2-digit" } else { "numeric" }.to_string() };
    for (c, n) in pattern_runs(pattern) {
        match c {
            'G' => f.era = Some(text(n)),
            'y' | 'u' | 'U' | 'r' => f.year = Some(digits(n)),
            'M' | 'L' => {
                f.month = Some(match n {
                    1 => "numeric".to_string(),
                    2 => "2-digit".to_string(),
                    _ => text(n),
                })
            }
            'd' => f.day = Some(digits(n)),
            'E' => f.weekday = Some(text(n)),
            'c' | 'e' if n >= 3 => f.weekday = Some(text(n)),
            'B' | 'b' => f.day_period = Some(text(n)),
            'h' | 'H' | 'K' | 'k' => {
                f.hour = Some(digits(n));
                hc = Some(
                    match c {
                        'h' => "h12",
                        'K' => "h11",
                        'k' => "h24",
                        _ => "h23",
                    }
                    .to_string(),
                );
            }
            'm' => f.minute = Some(digits(n)),
            's' => f.second = Some(digits(n)),
            'S' => f.fractional = Some(n.min(3) as u32),
            'z' => f.time_zone_name = Some(if n >= 4 { "long" } else { "short" }.to_string()),
            'O' => {
                f.time_zone_name = Some(if n >= 4 { "longOffset" } else { "shortOffset" }.to_string())
            }
            'v' => {
                f.time_zone_name =
                    Some(if n >= 4 { "longGeneric" } else { "shortGeneric" }.to_string())
            }
            'V' | 'x' | 'X' | 'Z' => f.time_zone_name = Some("shortOffset".to_string()),
            _ => {}
        }
    }
    (f, hc)
}

/// `pattern` with its hour letters replaced by `letter` (the hour cycle)
/// and, for a 24-hour cycle, without the day period.
fn force_hour_cycle(pattern: &str, letter: char) -> String {
    let twelve = matches!(letter, 'h' | 'K');
    let mut out = String::new();
    let mut quoted = false;
    for c in pattern.chars() {
        if c == '\'' {
            quoted = !quoted;
            out.push(c);
            continue;
        }
        if !quoted {
            if matches!(c, 'h' | 'H' | 'K' | 'k') {
                out.push(letter);
                continue;
            }
            if !twelve && matches!(c, 'a' | 'b' | 'B') {
                continue;
            }
        }
        out.push(c);
    }
    if twelve {
        return out;
    }
    // Drop the space the day period leaves behind.
    let trimmed = out.trim().to_string();
    trimmed.replace("  ", " ")
}

fn style_index(style: &Option<String>) -> i32 {
    match style.as_deref() {
        Some("full") => 0,
        Some("long") => 1,
        Some("medium") => 2,
        Some("short") => 3,
        _ => -1,
    }
}

/// The options of CreateDateTimeFormat after ResolveLocale, for both the
/// constructor and the `toLocale*String` methods.
fn create_state(
    cx: &mut Cx<'_>,
    locales: Value,
    options: Value,
    required: Which,
    defaults: Which,
    zone: Option<&str>,
) -> JsResult<DateTimeFormatState> {
    let requested = canonicalize_locale_list(cx, locales)?;
    let options = coerce_options_to_object(cx, options)?;
    get_string_option(cx, options, "localeMatcher", &["lookup", "best fit"], Some("best fit"))?;
    let calendar = get_string_option(cx, options, "calendar", &[], None)?;
    if let Some(c) = &calendar
        && !is_unicode_type(c)
    {
        return Err(cx.range_error("Invalid calendar"));
    }
    let numbering = get_string_option(cx, options, "numberingSystem", &[], None)?;
    if let Some(n) = &numbering
        && !is_unicode_type(n)
    {
        return Err(cx.range_error("Invalid numberingSystem"));
    }
    let hour12 = get_bool_option(cx, options, "hour12", None)?;
    let mut hour_cycle =
        get_string_option(cx, options, "hourCycle", &["h11", "h12", "h23", "h24"], None)?;
    if hour12.is_some() {
        hour_cycle = None;
    }
    let mut resolved = resolve_locale(
        cx,
        &requested,
        &["ca", "hc", "nu"],
        &[("ca", calendar), ("hc", hour_cycle.clone()), ("nu", numbering)],
        &|key, locale| match key {
            "ca" => calendar_data(locale),
            "nu" => numbering_data(locale),
            _ => vec![
                String::new(),
                "h11".to_string(),
                "h12".to_string(),
                "h23".to_string(),
                "h24".to_string(),
            ],
        },
    );
    if hour12.is_some()
        && let Some(mut l) = super::locale_id::LocaleId::parse(&resolved.locale)
        && l.keyword("hc").is_some()
    {
        l.set_keyword("hc", None);
        resolved.locale = l.to_tag();
    }
    let mut calendar = resolved.get("ca").unwrap_or("gregory").to_string();
    // Intl.Era-monthcode: "islamic" and "islamic-rgsa" fall back.
    if calendar == "islamic" || calendar == "islamic-rgsa" {
        calendar = "islamic-civil".to_string();
    }
    let numbering = resolved.get("nu").unwrap_or("latn").to_string();
    let hc_resolved = resolved.get("hc").filter(|h| !h.is_empty()).map(str::to_string);
    // The time zone.
    let tz_value = cx.get_named(options, "timeZone")?;
    let (time_zone, icu_zone) = if let Some(zone) = zone {
        if !tz_value.is_undefined() {
            return Err(cx.type_error("ZonedDateTime toLocaleString does not take a timeZone option"));
        }
        resolve_time_zone(zone).unwrap_or_else(|| (zone.to_string(), zone.to_string()))
    } else if tz_value.is_undefined() {
        default_time_zone(cx)
    } else {
        let text = cx.to_rust_string(tz_value)?;
        match resolve_time_zone(&text) {
            Some(z) => z,
            None => return Err(cx.range_error(&format!("Invalid time zone specified: {text}"))),
        }
    };
    // The format options (Table 16 order).
    let mut fields = Fields {
        weekday: get_string_option(cx, options, "weekday", &["narrow", "short", "long"], None)?,
        era: get_string_option(cx, options, "era", &["narrow", "short", "long"], None)?,
        year: get_string_option(cx, options, "year", &["2-digit", "numeric"], None)?,
        month: get_string_option(
            cx,
            options,
            "month",
            &["2-digit", "numeric", "narrow", "short", "long"],
            None,
        )?,
        day: get_string_option(cx, options, "day", &["2-digit", "numeric"], None)?,
        day_period: get_string_option(cx, options, "dayPeriod", &["narrow", "short", "long"], None)?,
        hour: get_string_option(cx, options, "hour", &["2-digit", "numeric"], None)?,
        minute: get_string_option(cx, options, "minute", &["2-digit", "numeric"], None)?,
        second: get_string_option(cx, options, "second", &["2-digit", "numeric"], None)?,
        fractional: get_number_option(cx, options, "fractionalSecondDigits", 1.0, 3.0, None)?
            .map(|n| n as u32),
        time_zone_name: get_string_option(
            cx,
            options,
            "timeZoneName",
            &["short", "long", "shortOffset", "longOffset", "shortGeneric", "longGeneric"],
            None,
        )?,
    };
    get_string_option(cx, options, "formatMatcher", &["basic", "best fit"], Some("best fit"))?;
    let date_style =
        get_string_option(cx, options, "dateStyle", &["full", "long", "medium", "short"], None)?;
    let time_style =
        get_string_option(cx, options, "timeStyle", &["full", "long", "medium", "short"], None)?;
    let explicit = fields != Fields::default();
    let asked = fields.clone();
    let data_locale = resolved.data_locale.clone();
    let locale_hc = match feather_icu::intl::default_hour_cycle(&data_locale).unwrap_or(1) {
        0 => "h11",
        1 => "h12",
        3 => "h24",
        _ => "h23",
    };
    let mut icu_locale = super::locale_id::LocaleId::parse(&data_locale).unwrap_or_default();
    icu_locale.set_keyword("ca", Some(&calendar));
    if numbering != "latn" {
        icu_locale.set_keyword("nu", Some(&numbering));
    }
    let icu_locale = icu_locale.to_tag();
    // The hour cycle the format uses if it has an hour: [[hourCycle12]]
    // is the locale's 12-hour pattern letter (`K` in Japanese), and
    // [[hourCycle24]] is h23 everywhere.
    let hc: String = match hour12 {
        Some(true) => {
            let p = feather_icu::intl::best_pattern(&icu_locale, "h", 0).unwrap_or_default();
            if fields_of_pattern(&p).1.as_deref() == Some("h11") {
                "h11"
            } else {
                "h12"
            }
            .to_string()
        }
        Some(false) => "h23".to_string(),
        None => hc_resolved.clone().unwrap_or_else(|| locale_hc.to_string()),
    };
    let hc_forced = hour12.is_some() || hc_resolved.is_some();
    let pattern = if date_style.is_some() || time_style.is_some() {
        if explicit {
            return Err(cx.type_error("Can't set option with dateStyle or timeStyle"));
        }
        if required == Which::Date && time_style.is_some() {
            return Err(cx.type_error("Invalid option : timeStyle"));
        }
        if required == Which::Time && date_style.is_some() {
            return Err(cx.type_error("Invalid option : dateStyle"));
        }
        let base = feather_icu::intl::styles_pattern(
            &icu_locale,
            style_index(&date_style),
            style_index(&time_style),
        )
        .map_err(|e| icu_error(cx, e))?;
        if time_style.is_some() && hc_forced {
            let (_, pattern_hc) = fields_of_pattern(&base);
            if pattern_hc.as_deref() != Some(hc.as_str()) {
                let mut skeleton: String = pattern_runs(&base)
                    .iter()
                    .filter(|(c, _)| !matches!(c, 'a' | 'b' | 'B'))
                    .map(|(c, n)| {
                        let c = if matches!(c, 'h' | 'H' | 'K' | 'k') {
                            hour_cycle_letter(&hc)
                        } else {
                            *c
                        };
                        std::iter::repeat_n(c, *n).collect::<String>()
                    })
                    .collect();
                if skeleton.is_empty() {
                    skeleton = "jmm".to_string();
                }
                let p = feather_icu::intl::best_pattern(
                    &icu_locale,
                    &skeleton,
                    feather_icu::intl::MATCH_HOUR_FIELD_LENGTH,
                )
                .map_err(|e| icu_error(cx, e))?;
                force_hour_cycle(&p, hour_cycle_letter(&hc))
            } else {
                base
            }
        } else {
            base
        }
    } else {
        let mut need_defaults = true;
        if matches!(required, Which::Date | Which::Any) && fields.any_date() {
            need_defaults = false;
        }
        if matches!(required, Which::Time | Which::Any) && fields.any_time() {
            need_defaults = false;
        }
        if need_defaults && matches!(defaults, Which::Date | Which::All) {
            fields.year = Some("numeric".to_string());
            fields.month = Some("numeric".to_string());
            fields.day = Some("numeric".to_string());
        }
        if need_defaults && matches!(defaults, Which::Time | Which::All) {
            fields.hour = Some("numeric".to_string());
            fields.minute = Some("numeric".to_string());
            fields.second = Some("numeric".to_string());
        }
        let hour_letter = if hc_forced {
            hour_cycle_letter(&hc)
        } else if fields.day_period.is_some() {
            'h'
        } else {
            'j'
        };
        let skeleton = skeleton_of(&fields, hour_letter);
        let p = feather_icu::intl::best_pattern(
            &icu_locale,
            &skeleton,
            feather_icu::intl::MATCH_HOUR_FIELD_LENGTH,
        )
        .map_err(|e| icu_error(cx, e))?;
        if hc_forced && fields.hour.is_some() {
            force_hour_cycle(&p, hour_cycle_letter(&hc))
        } else {
            p
        }
    };
    let (shown, pattern_hc) = fields_of_pattern(&pattern);
    let hour_cycle = if shown.hour.is_some() {
        pattern_hc.or(Some(hc.clone()))
    } else {
        None
    };
    let skeleton: String = pattern_runs(&pattern)
        .iter()
        .filter(|(c, _)| !matches!(c, 'a'))
        .map(|(c, n)| std::iter::repeat_n(*c, *n).collect::<String>())
        .collect();
    let icu = PatternFormatter::new(&icu_locale, &icu_zone, &pattern).map_err(|e| icu_error(cx, e))?;
    let styled = date_style.is_some() || time_style.is_some();
    Ok(DateTimeFormatState {
        locale: resolved.locale,
        icu_locale,
        calendar,
        numbering,
        time_zone,
        icu_zone,
        hour_cycle,
        fields: if styled { Fields::default() } else { shown },
        date_style,
        time_style,
        skeleton,
        icu,
        interval: None,
        asked,
        hc,
        hc_forced,
        temporal: Vec::new(),
    })
}

fn construct(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let new_target = if args.is_construct() {
        args.new_target
    } else {
        Value::object(cx.intrinsic(Intrinsic::IntlDateTimeFormat))
    };
    let proto = cx.prototype_from_constructor(new_target, Intrinsic::IntlDateTimeFormatPrototype)?;
    cx.root(Value::object(proto));
    let locales = args.get(cx, 0);
    let options = args.get(cx, 1);
    let state_value = create_state(cx, locales, options, Which::Any, Which::Date, None)?;
    let object = new_service(cx, proto, state_value, 1);
    // ChainDateTimeFormat (Annex B normative optional).
    if !args.is_construct() && this.is_object() {
        let ctor = Value::object(cx.intrinsic(Intrinsic::IntlDateTimeFormat));
        if cx.ordinary_has_instance(ctor, this)? {
            let this_object = this.as_object().unwrap_or(object);
            let symbol = fallback_symbol(cx);
            let desc = crate::vm::object::Descriptor::data(Value::object(object), 0);
            cx.define_property_or_throw(this_object, symbol, &desc)?;
            return Ok(this);
        }
    }
    Ok(Value::object(object))
}

/// UnwrapDateTimeFormat.
fn unwrap(cx: &mut Cx<'_>, this: Value, method: &str) -> JsResult<ObjRef> {
    if let Some(o) = this.as_object()
        && state::<DateTimeFormatState>(cx, this).is_some()
    {
        return Ok(o);
    }
    if this.is_object() {
        let ctor = Value::object(cx.intrinsic(Intrinsic::IntlDateTimeFormat));
        if cx.ordinary_has_instance(ctor, this)? {
            let symbol = fallback_symbol(cx);
            let inner = cx.get_v(this, symbol)?;
            if let Some(o) = inner.as_object()
                && state::<DateTimeFormatState>(cx, inner).is_some()
            {
                return Ok(o);
            }
        }
    }
    Err(incompatible(cx, method))
}

fn resolved_options(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let object = unwrap(cx, this, "Intl.DateTimeFormat.prototype.resolvedOptions")?;
    let Some(s) = state::<DateTimeFormatState>(cx, Value::object(object)) else {
        return Ok(Value::UNDEFINED);
    };
    let f = &s.fields;
    let hour12 = s
        .hour_cycle
        .as_deref()
        .map_or(OptValue::None, |h| OptValue::Bool(h == "h11" || h == "h12"));
    let entries = [
        ("locale", OptValue::Str(s.locale.clone())),
        ("calendar", OptValue::Str(s.calendar.clone())),
        ("numberingSystem", OptValue::Str(s.numbering.clone())),
        ("timeZone", OptValue::Str(s.time_zone.clone())),
        ("hourCycle", OptValue::opt_str(&s.hour_cycle)),
        ("hour12", hour12),
        ("weekday", OptValue::opt_str(&f.weekday)),
        ("era", OptValue::opt_str(&f.era)),
        ("year", OptValue::opt_str(&f.year)),
        ("month", OptValue::opt_str(&f.month)),
        ("day", OptValue::opt_str(&f.day)),
        ("dayPeriod", OptValue::opt_str(&f.day_period)),
        ("hour", OptValue::opt_str(&f.hour)),
        ("minute", OptValue::opt_str(&f.minute)),
        ("second", OptValue::opt_str(&f.second)),
        (
            "fractionalSecondDigits",
            f.fractional.map_or(OptValue::None, |n| OptValue::Num(f64::from(n))),
        ),
        ("timeZoneName", OptValue::opt_str(&f.time_zone_name)),
        ("dateStyle", OptValue::opt_str(&s.date_style)),
        ("timeStyle", OptValue::opt_str(&s.time_style)),
    ];
    options_object(cx, &entries)
}

fn get_format(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let object = unwrap(cx, this, "get Intl.DateTimeFormat.prototype.format")?;
    let bound = slot(cx, object, 0);
    if bound.is_object() {
        return Ok(bound);
    }
    let f = cx.native_function_with(&BOUND_FORMAT, "", &[Value::object(object)]);
    set_slot(cx, object, 0, Value::object(f));
    Ok(Value::object(f))
}

/// The time value of a `date` argument: now when undefined, else
/// ToNumber and TimeClip (a RangeError for NaN).
fn date_value(cx: &mut Cx<'_>, date: Value) -> JsResult<f64> {
    let t = if date.is_undefined() {
        cx.host.now_ms()
    } else {
        cx.to_number(date)?
    };
    let t = time_clip(t);
    if t.is_nan() {
        return Err(cx.range_error("Invalid time value"));
    }
    Ok(t)
}

fn time_clip(t: f64) -> f64 {
    if !t.is_finite() || t.abs() > 8.64e15 {
        return f64::NAN;
    }
    t.trunc() + 0.0
}

fn format_raw(cx: &mut Cx<'_>, object: ObjRef, t: f64) -> JsResult<Formatted> {
    let result = match state::<DateTimeFormatState>(cx, Value::object(object)) {
        Some(s) => s.icu.format(t),
        None => return Err(incompatible(cx, "Intl.DateTimeFormat.prototype.format")),
    };
    result.map_err(|e| icu_error(cx, e))
}

fn bound_format(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let object = args.captured(cx, 0);
    let Some(object) = object.as_object() else {
        return Ok(Value::UNDEFINED);
    };
    let date = args.get(cx, 0);
    let f = format_any(cx, object, date)?;
    Ok(cx.string_from_units(&f.text))
}

/// FormatDateTime of a Date value or a Temporal object.
fn format_any(cx: &mut Cx<'_>, object: ObjRef, date: Value) -> JsResult<Formatted> {
    if let Some(x) = temporal_value(cx, date)? {
        if x.tag == crate::builtins::temporal::T_ZONED {
            return Err(zoned_error(cx));
        }
        return format_temporal(cx, object, &x);
    }
    let t = date_value(cx, date)?;
    format_raw(cx, object, t)
}

/// The ECMA-402 type of a `UDateFormatField`.
fn date_field_type(field: i32) -> &'static str {
    match field {
        0 => "era",
        1 | 18 | 20 => "year",
        2 | 26 => "month",
        3 => "day",
        4 | 5 | 15 | 16 => "hour",
        6 => "minute",
        7 => "second",
        8 => "fractionalSecond",
        9 | 19 | 25 => "weekday",
        14 | 35 | 36 => "dayPeriod",
        17 | 23 | 24 | 29 | 31 | 32 | 33 => "timeZoneName",
        30 => "yearName",
        34 => "relatedYear",
        _ => "literal",
    }
}

/// The parts of formatted date text; with `spans`, the source of each.
fn date_parts(f: &Formatted, spans: bool) -> Vec<(String, Vec<u16>, Option<&'static str>)> {
    let len = f.text.len();
    let mut bounds = vec![0, len];
    for field in &f.fields {
        bounds.push(field.start);
        bounds.push(field.end);
    }
    bounds.sort_unstable();
    bounds.dedup();
    let mut out: Vec<(String, Vec<u16>, Option<&'static str>)> = Vec::new();
    for w in bounds.windows(2) {
        let (s, e) = (w[0], w[1]);
        if s >= e || e > len {
            continue;
        }
        let piece = &f.text[s..e];
        let kind = f
            .fields
            .iter()
            .filter(|field| field.category == 1 && field.start <= s && field.end >= e)
            .min_by_key(|field| field.end - field.start)
            .map_or("literal", |field| date_field_type(field.field));
        let source = if spans {
            let span = f
                .fields
                .iter()
                .find(|field| field.category == 0x1005 && field.start <= s && field.end >= e);
            Some(match span.map(|sp| sp.field) {
                Some(0) => "startRange",
                Some(1) => "endRange",
                _ => "shared",
            })
        } else {
            None
        };
        if let Some(last) = out.last_mut()
            && last.0 == kind
            && last.2 == source
            && (kind == "literal" || f.fields.iter().all(|x| x.start != s))
        {
            last.1.extend_from_slice(piece);
            continue;
        }
        out.push((kind.to_string(), piece.to_vec(), source));
    }
    out
}

fn format_to_parts(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let object = unwrap(cx, this, "Intl.DateTimeFormat.prototype.formatToParts")?;
    let date = args.get(cx, 0);
    let f = format_any(cx, object, date)?;
    let parts: Vec<Part> = date_parts(&f, false)
        .into_iter()
        .map(|(k, v, _)| (k, v, Vec::new()))
        .collect();
    parts_array(cx, &parts)
}

fn range_values(cx: &mut Cx<'_>, args: &Args) -> JsResult<(f64, f64)> {
    let start = args.get(cx, 0);
    let end = args.get(cx, 1);
    if start.is_undefined() || end.is_undefined() {
        return Err(cx.type_error("startDate and endDate are required"));
    }
    let x = cx.to_number(start)?;
    let y = cx.to_number(end)?;
    let (x, y) = (time_clip(x), time_clip(y));
    if x.is_nan() || y.is_nan() {
        return Err(cx.range_error("Invalid time value"));
    }
    Ok((x, y))
}

fn format_range_raw(cx: &mut Cx<'_>, object: ObjRef, x: f64, y: f64) -> JsResult<Formatted> {
    let value = Value::object(object);
    let needs = state::<DateTimeFormatState>(cx, value).is_some_and(|s| s.interval.is_none());
    if needs {
        let made = match state::<DateTimeFormatState>(cx, value) {
            Some(s) => IntervalFormatter::new(&s.icu_locale, &s.icu_zone, &s.skeleton),
            None => Err(feather_icu::IcuError::Unavailable),
        };
        let made = made.map_err(|e| icu_error(cx, e))?;
        if let Some(s) = super::state_mut::<DateTimeFormatState>(cx, value) {
            s.interval = Some(made);
        }
    }
    let result = match state::<DateTimeFormatState>(cx, value).and_then(|s| s.interval.as_ref()) {
        Some(i) => i.format(x, y),
        None => Err(feather_icu::IcuError::Unavailable),
    };
    let f = result.map_err(|e| icu_error(cx, e))?;
    // Equal dates (as far as the format shows): ICU gives the one date,
    // which must be the format of the date itself.
    if !f.fields.iter().any(|field| field.category == 0x1005) {
        return format_raw(cx, object, x);
    }
    Ok(f)
}

/// The two ends of a range: Date values, or Temporal objects of one type.
fn range_any(cx: &mut Cx<'_>, object: ObjRef, args: &Args) -> JsResult<Formatted> {
    let start = args.get(cx, 0);
    let end = args.get(cx, 1);
    if start.is_undefined() || end.is_undefined() {
        return Err(cx.type_error("startDate and endDate are required"));
    }
    let a = temporal_value(cx, start)?;
    let b = temporal_value(cx, end)?;
    match (a, b) {
        (None, None) => {
            let (x, y) = range_values(cx, args)?;
            format_range_raw(cx, object, x, y)
        }
        (Some(a), Some(b)) if a.tag == b.tag => {
            if a.tag == crate::builtins::temporal::T_ZONED {
                return Err(zoned_error(cx));
            }
            format_temporal_range(cx, object, &a, &b)
        }
        (a, b) => {
            // ToDateTimeFormattable converts the side that is no Temporal
            // object before the kinds are compared.
            if a.is_none() {
                cx.to_number(start)?;
            }
            if b.is_none() {
                cx.to_number(end)?;
            }
            Err(cx.type_error("formatRange needs two values of the same type"))
        }
    }
}

fn format_range(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let object = unwrap(cx, this, "Intl.DateTimeFormat.prototype.formatRange")?;
    let f = range_any(cx, object, &args)?;
    Ok(cx.string_from_units(&f.text))
}

fn format_range_to_parts(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let object = unwrap(cx, this, "Intl.DateTimeFormat.prototype.formatRangeToParts")?;
    let f = range_any(cx, object, &args)?;
    let mut parts = Vec::new();
    for (kind, value, source) in date_parts(&f, true) {
        let source = cx.string(source.unwrap_or("shared"));
        parts.push((kind, value, vec![("source", source)]));
    }
    parts_array(cx, &parts)
}

/// The formatters of `toLocaleString`, `toLocaleDateString` and
/// `toLocaleTimeString` without locales or options, made once.
fn default_formatter(which: Which) -> Option<std::sync::MutexGuard<'static, Vec<(u8, PatternFormatter)>>> {
    static CACHE: OnceLock<Mutex<Vec<(u8, PatternFormatter)>>> = OnceLock::new();
    let _ = which;
    CACHE.get_or_init(|| Mutex::new(Vec::new())).lock().ok()
}

/// Date.prototype.toLocaleString and friends (ECMA-402 21.4.1-3) on the
/// time value `t`.
pub(crate) fn date_to_locale_string(
    cx: &mut Cx<'_>,
    t: f64,
    locales: Value,
    options: Value,
    required: Which,
    defaults: Which,
) -> JsResult<Value> {
    if t.is_nan() {
        return Ok(cx.string("Invalid Date"));
    }
    let key = match (required, defaults) {
        (Which::Any, _) => 0u8,
        (Which::Date, _) => 1,
        _ => 2,
    };
    let simple = locales.is_undefined() && options.is_undefined();
    if simple
        && let Some(cache) = default_formatter(required)
        && let Some((_, f)) = cache.iter().find(|(k, _)| *k == key)
    {
        let result = f.format(t);
        drop(cache);
        return match result {
            Ok(r) => Ok(cx.string_from_units(&r.text)),
            Err(e) => Err(icu_error(cx, e)),
        };
    }
    let s = create_state(cx, locales, options, required, defaults, None)?;
    let result = s.icu.format(t);
    if simple && let Some(mut cache) = default_formatter(required) {
        cache.push((key, s.icu));
    }
    match result {
        Ok(r) => Ok(cx.string_from_units(&r.text)),
        Err(e) => Err(icu_error(cx, e)),
    }
}

// ----- Temporal objects (Temporal proposal, Intl part) -----

/// A Temporal object to format: its type tag, the time value to give ICU
/// (wall-clock time as UTC for the plain types), and its calendar (if any).
#[derive(Clone, Debug)]
struct TemporalValue {
    tag: i32,
    ms: f64,
    calendar: Option<crate::builtins::temporal::Calendar>,
}

/// The Temporal object `value` is, as a time value; `None` when it is not
/// one. A ZonedDateTime is a TypeError (only its toLocaleString formats it).
fn temporal_value(cx: &mut Cx<'_>, value: Value) -> JsResult<Option<TemporalValue>> {
    use crate::builtins::temporal as t;
    let Some(tag) = t::tag_of(cx, value) else {
        return Ok(None);
    };
    let Some(o) = value.as_object() else {
        return Ok(None);
    };
    let day_ms = |d: t::iso::IsoDate| -> f64 {
        t::iso::epoch_days(d.year, i64::from(d.month), i64::from(d.day)) as f64 * 86_400_000.0
    };
    let time_ms = |tm: t::iso::Time| -> f64 {
        f64::from(tm.hour) * 3_600_000.0
            + f64::from(tm.minute) * 60_000.0
            + f64::from(tm.second) * 1000.0
            + f64::from(tm.millisecond)
    };
    let (ms, calendar) = match tag {
        t::T_INSTANT => (t::read_ns(cx, o).div_euclid(1_000_000) as f64, None),
        t::T_DATE | t::T_YEAR_MONTH | t::T_MONTH_DAY => {
            (day_ms(t::read_date(cx, o)) + 43_200_000.0, Some(t::read_calendar(cx, o)))
        }
        t::T_TIME => (time_ms(t::read_time(cx, o)), None),
        t::T_DATE_TIME => {
            let dt = t::read_date_time(cx, o);
            (day_ms(dt.date) + time_ms(dt.time), Some(t::read_calendar(cx, o)))
        }
        t::T_ZONED => (f64::NAN, Some(t::read_calendar(cx, o))),
        _ => return Ok(None),
    };
    Ok(Some(TemporalValue { tag, ms, calendar }))
}

/// GetDateTimeFormat (Temporal, 15.6.x): the fields to format a Temporal
/// type with, from the options as given; `None` when none of them fits.
fn temporal_fields(asked: &Fields, tag: i32, zoned: bool) -> Option<Fields> {
    use crate::builtins::temporal as t;
    let mut out = Fields::default();
    // Era and timeZoneName alone never ask for a field of the type.
    let any_present = asked.weekday.is_some()
        || asked.year.is_some()
        || asked.month.is_some()
        || asked.day.is_some()
        || asked.day_period.is_some()
        || asked.hour.is_some()
        || asked.minute.is_some()
        || asked.second.is_some()
        || asked.fractional.is_some();
    let (date, time, year_month, month_day) = match tag {
        t::T_DATE => (true, false, false, false),
        t::T_TIME => (false, true, false, false),
        t::T_YEAR_MONTH => (false, false, true, false),
        t::T_MONTH_DAY => (false, false, false, true),
        _ => (true, true, false, false),
    };
    let inherit_all = tag == t::T_INSTANT || zoned;
    if inherit_all {
        out = asked.clone();
    } else {
        if date || year_month {
            out.era = asked.era.clone();
        }
        if date {
            out.weekday = asked.weekday.clone();
            out.year = asked.year.clone();
            out.month = asked.month.clone();
            out.day = asked.day.clone();
        }
        if year_month {
            out.year = asked.year.clone();
            out.month = asked.month.clone();
        }
        if month_day {
            out.month = asked.month.clone();
            out.day = asked.day.clone();
        }
        if time {
            out.day_period = asked.day_period.clone();
            out.hour = asked.hour.clone();
            out.minute = asked.minute.clone();
            out.second = asked.second.clone();
            out.fractional = asked.fractional;
        }
    }
    let required_present = (date && (out.weekday.is_some() || out.year.is_some() || out.month.is_some() || out.day.is_some()))
        || (time
            && (out.day_period.is_some()
                || out.hour.is_some()
                || out.minute.is_some()
                || out.second.is_some()
                || out.fractional.is_some()))
        || (year_month && (out.year.is_some() || out.month.is_some()))
        || (month_day && (out.month.is_some() || out.day.is_some()));
    if !required_present {
        if any_present && !inherit_all {
            return None;
        }
        let numeric = Some("numeric".to_string());
        if date || year_month {
            out.year = numeric.clone();
            out.month = numeric.clone();
        }
        if date || month_day {
            out.month = numeric.clone();
            out.day = numeric.clone();
        }
        if time {
            out.hour = numeric.clone();
            out.minute = numeric.clone();
            out.second = numeric;
        }
        if zoned && out.time_zone_name.is_none() {
            out.time_zone_name = Some("short".to_string());
        }
    }
    Some(out)
}

/// The skeleton of a style pattern restricted to some letters.
fn style_skeleton(pattern: &str, keep: &dyn Fn(char) -> bool) -> String {
    pattern_runs(pattern)
        .iter()
        .filter(|(c, _)| keep(*c))
        .map(|(c, n)| std::iter::repeat_n(*c, *n).collect::<String>())
        .collect()
}

/// The pattern for formatting a Temporal type with `s`'s options.
fn temporal_pattern(s: &DateTimeFormatState, tag: i32, zoned: bool) -> Result<Option<String>, feather_icu::IcuError> {
    use crate::builtins::temporal as t;
    let letter = hour_cycle_letter(&s.hc);
    if s.date_style.is_some() || s.time_style.is_some() {
        let (ds, ts) = match tag {
            t::T_DATE | t::T_YEAR_MONTH | t::T_MONTH_DAY => (s.date_style.clone(), None),
            t::T_TIME => (None, s.time_style.clone()),
            _ => (s.date_style.clone(), s.time_style.clone()),
        };
        if ds.is_none() && ts.is_none() {
            return Ok(None);
        }
        let base = feather_icu::intl::styles_pattern(&s.icu_locale, style_index(&ds), style_index(&ts))?;
        let keep: Option<&dyn Fn(char) -> bool> = match tag {
            t::T_YEAR_MONTH => Some(&|c| matches!(c, 'G' | 'y' | 'M' | 'L')),
            t::T_MONTH_DAY => Some(&|c| matches!(c, 'M' | 'L' | 'd')),
            t::T_DATE_TIME | t::T_DATE | t::T_TIME if !zoned => {
                Some(&|c| !matches!(c, 'z' | 'Z' | 'O' | 'v' | 'V' | 'x' | 'X'))
            }
            _ => None,
        };
        let pattern = match keep {
            Some(keep) => {
                let skeleton = style_skeleton(&base, keep);
                if skeleton == style_skeleton(&base, &|_| true) {
                    base
                } else {
                    feather_icu::intl::best_pattern(
                        &s.icu_locale,
                        &skeleton,
                        feather_icu::intl::MATCH_HOUR_FIELD_LENGTH,
                    )?
                }
            }
            None => base,
        };
        let pattern = if s.hc_forced && fields_of_pattern(&pattern).0.hour.is_some() {
            force_hour_cycle(&pattern, letter)
        } else {
            pattern
        };
        return Ok(Some(pattern));
    }
    let Some(fields) = temporal_fields(&s.asked, tag, zoned) else {
        return Ok(None);
    };
    let hour_letter = if s.hc_forced {
        letter
    } else if fields.day_period.is_some() {
        'h'
    } else {
        'j'
    };
    let skeleton = skeleton_of(&fields, hour_letter);
    let p = feather_icu::intl::best_pattern(
        &s.icu_locale,
        &skeleton,
        feather_icu::intl::MATCH_HOUR_FIELD_LENGTH,
    )?;
    Ok(Some(if s.hc_forced && fields.hour.is_some() {
        force_hour_cycle(&p, letter)
    } else {
        p
    }))
}

const GREGORIAN_CUTOVER_MS: f64 = -12_219_292_800_000.0; // 1582-10-15T00:00:00Z

fn check_temporal_calendar(cx: &mut Cx<'_>, object: ObjRef, x: &TemporalValue) -> JsResult<()> {
    use crate::builtins::temporal as t;
    let Some(s) = state::<DateTimeFormatState>(cx, Value::object(object)) else {
        return Err(incompatible(cx, "Intl.DateTimeFormat.prototype.format"));
    };
    let Some(cal) = x.calendar else {
        return Ok(());
    };
    let must_match = matches!(x.tag, t::T_YEAR_MONTH | t::T_MONTH_DAY);
    if (must_match || cal != t::Calendar::Iso8601) && cal.id() != s.calendar {
        let fmt_cal = s.calendar.clone();
        return Err(cx.range_error(&format!(
            "The calendar of the value ({}) is not the format's calendar ({fmt_cal})",
            cal.id()
        )));
    }
    Ok(())
}

/// Makes (once) the formatter of a Temporal type and checks the calendar.
fn temporal_formatter(cx: &mut Cx<'_>, object: ObjRef, x: &TemporalValue, zoned: bool) -> JsResult<()> {
    use crate::builtins::temporal as t;
    check_temporal_calendar(cx, object, x)?;
    let value = Value::object(object);
    let Some(s) = state::<DateTimeFormatState>(cx, value) else {
        return Err(incompatible(cx, "Intl.DateTimeFormat.prototype.format"));
    };
    let key = if zoned { 100 + x.tag } else { x.tag };
    if s.temporal.iter().any(|(k, _, _)| *k == key) {
        return Ok(());
    }
    let pattern = temporal_pattern(s, x.tag, zoned);
    let zone = if matches!(x.tag, t::T_INSTANT) || zoned {
        s.icu_zone.clone()
    } else {
        "UTC".to_string()
    };
    let locale = s.icu_locale.clone();
    let pattern = match pattern {
        Ok(Some(p)) => p,
        Ok(None) => {
            return Err(cx.type_error("The format options do not fit this Temporal type"));
        }
        Err(e) => return Err(icu_error(cx, e)),
    };
    let f = PatternFormatter::new(&locale, &zone, &pattern).map_err(|e| icu_error(cx, e))?;
    if let Some(s) = super::state_mut::<DateTimeFormatState>(cx, value) {
        s.temporal.push((key, f, None));
    }
    Ok(())
}

fn format_temporal_with(cx: &mut Cx<'_>, object: ObjRef, x: &TemporalValue, zoned: bool) -> JsResult<Formatted> {
    temporal_formatter(cx, object, x, zoned)?;
    let key = if zoned { 100 + x.tag } else { x.tag };
    let result = match state::<DateTimeFormatState>(cx, Value::object(object))
        .and_then(|s| s.temporal.iter().find(|(k, _, _)| *k == key))
    {
        Some((_, f, _)) => f.format(x.ms),
        None => Err(feather_icu::IcuError::Unavailable),
    };
    result.map_err(|e| icu_error(cx, e))
}

fn format_temporal(cx: &mut Cx<'_>, object: ObjRef, x: &TemporalValue) -> JsResult<Formatted> {
    format_temporal_with(cx, object, x, false)
}

/// Joins two proleptic `PatternFormatter` outputs with the locale's range
/// separator when an endpoint predates ICU's 1582-10-15 Julian cutover.
fn join_proleptic_range(fa: Formatted, fb: Formatted, interval: &IntervalFormatter) -> Formatted {
    if fa.text == fb.text {
        return fa;
    }
    // Extract the locale's range separator from two safe distinct Gregorian years (2000 & 2001).
    let sep: Vec<u16> = interval
        .format(946_684_800_000.0, 978_307_200_000.0)
        .ok()
        .and_then(|sample| {
            let s0 = sample
                .fields
                .iter()
                .find(|f| f.category == 0x1005 && f.field == 0)?;
            let s1 = sample
                .fields
                .iter()
                .find(|f| f.category == 0x1005 && f.field == 1)?;
            (s0.end <= s1.start && s1.start <= sample.text.len()).then(|| sample.text[s0.end..s1.start].to_vec())
        })
        .unwrap_or_else(|| vec![0x0020, 0x2013, 0x0020]);
    let a_len = fa.text.len();
    let offset = a_len + sep.len();
    let b_len = fb.text.len();
    let mut text = Vec::with_capacity(offset + b_len);
    text.extend_from_slice(&fa.text);
    text.extend_from_slice(&sep);
    text.extend_from_slice(&fb.text);
    let mut fields = fa.fields;
    fields.push(feather_icu::intl::Field {
        category: 0x1005,
        field: 0,
        start: 0,
        end: a_len,
    });
    for mut fld in fb.fields {
        fld.start += offset;
        fld.end += offset;
        fields.push(fld);
    }
    fields.push(feather_icu::intl::Field {
        category: 0x1005,
        field: 1,
        start: offset,
        end: offset + b_len,
    });
    Formatted { text, fields }
}

fn format_temporal_range(
    cx: &mut Cx<'_>,
    object: ObjRef,
    a: &TemporalValue,
    b: &TemporalValue,
) -> JsResult<Formatted> {
    temporal_formatter(cx, object, a, false)?;
    check_temporal_calendar(cx, object, b)?;
    let value = Value::object(object);
    let key = a.tag;
    let needs = state::<DateTimeFormatState>(cx, value)
        .and_then(|s| s.temporal.iter().find(|(k, _, _)| *k == key))
        .is_some_and(|(_, _, i)| i.is_none());
    if needs {
        let made = match state::<DateTimeFormatState>(cx, value) {
            Some(s) => {
                let zone = if a.tag == crate::builtins::temporal::T_INSTANT {
                    s.icu_zone.clone()
                } else {
                    "UTC".to_string()
                };
                match temporal_pattern(s, a.tag, false) {
                    Ok(Some(p)) => {
                        let skeleton = style_skeleton(&p, &|c| c != 'a');
                        IntervalFormatter::new(&s.icu_locale, &zone, &skeleton)
                    }
                    Ok(None) => Err(feather_icu::IcuError::InvalidArgument),
                    Err(e) => Err(e),
                }
            }
            None => Err(feather_icu::IcuError::Unavailable),
        };
        let made = made.map_err(|e| icu_error(cx, e))?;
        if let Some(s) = super::state_mut::<DateTimeFormatState>(cx, value)
            && let Some(entry) = s.temporal.iter_mut().find(|(k, _, _)| *k == key)
        {
            entry.2 = Some(made);
        }
    }
    let use_proleptic = state::<DateTimeFormatState>(cx, value).is_some_and(|s| {
        (s.calendar == "gregory" || s.calendar == "iso8601")
            && (a.ms < GREGORIAN_CUTOVER_MS || b.ms < GREGORIAN_CUTOVER_MS)
    });
    if use_proleptic {
        let result = match state::<DateTimeFormatState>(cx, value)
            .and_then(|s| s.temporal.iter().find(|(k, _, _)| *k == key))
        {
            Some((_, pat, Some(itv))) => pat
                .format(a.ms)
                .and_then(|fa| pat.format(b.ms).map(|fb| join_proleptic_range(fa, fb, itv))),
            _ => Err(feather_icu::IcuError::Unavailable),
        };
        return result.map_err(|e| icu_error(cx, e));
    }
    let result = match state::<DateTimeFormatState>(cx, value)
        .and_then(|s| s.temporal.iter().find(|(k, _, _)| *k == key))
        .and_then(|(_, _, i)| i.as_ref())
    {
        Some(i) => i.format(a.ms, b.ms),
        None => Err(feather_icu::IcuError::Unavailable),
    };
    let f = result.map_err(|e| icu_error(cx, e))?;
    if !f.fields.iter().any(|field| field.category == 0x1005) {
        return format_temporal(cx, object, a);
    }
    Ok(f)
}

/// `toLocaleString` of the Temporal date/time types: a DateTimeFormat
/// for (locales, options) formats the object; a ZonedDateTime is
/// formatted in its own time zone.
pub(crate) fn temporal_to_locale_string(
    cx: &mut Cx<'_>,
    value: Value,
    locales: Value,
    options: Value,
) -> JsResult<Value> {
    use crate::builtins::temporal as t;
    let Some(tag) = t::tag_of(cx, value) else {
        return Err(cx.type_error("not a Temporal object"));
    };
    let (required, defaults) = match tag {
        t::T_DATE | t::T_YEAR_MONTH | t::T_MONTH_DAY => (Which::Date, Which::Date),
        t::T_TIME => (Which::Time, Which::Time),
        _ => (Which::Any, Which::All),
    };
    let (x, zone) = if tag == t::T_ZONED {
        let Some(o) = value.as_object() else {
            return Err(cx.type_error("not a Temporal object"));
        };
        let (ns, tz, cal) = t::read_zoned(cx, o);
        (
            TemporalValue {
                tag: t::T_INSTANT,
                ms: ns.div_euclid(1_000_000) as f64,
                calendar: Some(cal),
            },
            Some(tz),
        )
    } else {
        match temporal_value(cx, value)? {
            Some(x) => (x, None),
            None => return Err(cx.type_error("not a Temporal object")),
        }
    };
    let s = create_state(cx, locales, options, required, defaults, zone.as_deref())?;
    let proto = cx.intrinsic(Intrinsic::IntlDateTimeFormatPrototype);
    let object = new_service(cx, proto, s, 1);
    cx.root(Value::object(object));
    let f = format_temporal_with(cx, object, &x, zone.is_some())?;
    Ok(cx.string_from_units(&f.text))
}

fn zoned_error(cx: &mut Cx<'_>) -> crate::vm::Thrown {
    cx.type_error("Intl.DateTimeFormat cannot format a Temporal.ZonedDateTime; use its toLocaleString")
}
