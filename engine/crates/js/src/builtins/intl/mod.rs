//! `Intl` (ECMA-402) over `feather-icu`: the namespace object, locale
//! negotiation and the options helpers every service constructor shares.
//!
//! A service object (`Intl.Collator`, ...) is a `Kind::Intl` object whose
//! Rust state (`heap::intl`) owns its ICU handles and resolved options;
//! the collector drops the state, closing the handles, with the object.
//! Locale data is ICU's: tags are matched against ICU's list of
//! available locales and nothing else is copied.

pub(crate) mod collator;
pub(crate) mod date_time_format;
mod display_names;
pub(crate) mod duration_format;
mod list_format;
pub(crate) mod locale;
pub(crate) mod locale_id;
pub(crate) mod number_format;
mod plural_rules;
mod relative_time_format;
mod segmenter;

use super::define_tag;
use crate::heap::Kind;
use crate::heap::shape::ATTR_HIDDEN;
use crate::value::{ObjRef, Value};
use crate::vm::native::{Args, NativeSpec};
use crate::vm::{Cx, Intrinsic, JsResult};
use locale_id::{LanguageId, LocaleId};
use std::any::Any;
use std::sync::OnceLock;

static FUNCTIONS: &[NativeSpec] = &[
    NativeSpec::function("getCanonicalLocales", 1, get_canonical_locales),
    NativeSpec::function("supportedValuesOf", 1, supported_values_of),
];

pub(super) fn create(cx: &mut Cx<'_>) {
    let intl = cx.new_object();
    cx.set_intrinsic(Intrinsic::Intl, intl);
    define_tag(cx, intl, "Intl");
    cx.define_functions(intl, FUNCTIONS);
    collator::create(cx, intl);
    number_format::create(cx, intl);
    date_time_format::create(cx, intl);
    plural_rules::create(cx, intl);
    relative_time_format::create(cx, intl);
    list_format::create(cx, intl);
    display_names::create(cx, intl);
    segmenter::create(cx, intl);
    locale::create(cx, intl);
    duration_format::create(cx, intl);
}

/// Defines the constructor `name` on `Intl` with its prototype, the
/// prototype's `@@toStringTag` and the constructor's `supportedLocalesOf`.
#[allow(clippy::too_many_arguments)]
pub(super) fn install(
    cx: &mut Cx<'_>,
    intl: ObjRef,
    ctor_spec: &'static NativeSpec,
    ctor_id: Intrinsic,
    proto_id: Intrinsic,
    tag: &str,
    statics: &'static [NativeSpec],
    methods: &'static [NativeSpec],
) -> (ObjRef, ObjRef) {
    let proto = cx.new_object();
    cx.set_intrinsic(proto_id, proto);
    let ctor = cx.make_constructor(ctor_spec, proto);
    cx.set_intrinsic(ctor_id, ctor);
    cx.define_functions(ctor, statics);
    cx.define_functions(proto, methods);
    define_tag(cx, proto, tag);
    cx.define_value(intl, ctor_spec.name, Value::object(ctor), ATTR_HIDDEN);
    (ctor, proto)
}

// ----- service objects -----

/// A new service object with the prototype `proto`, the state `state`
/// and `extra` internal slots (undefined) after the state's.
pub(super) fn new_service<T: Any + Send>(
    cx: &mut Cx<'_>,
    proto: ObjRef,
    state: T,
    extra: usize,
) -> ObjRef {
    let bytes = std::mem::size_of::<T>();
    cx.agent
        .heap
        .alloc_intl(Value::object(proto), extra, Box::new(state), bytes)
}

/// The state of type `T` of the service object `value`, if it is one.
pub(super) fn state<'a, T: 'static>(cx: &'a Cx<'_>, value: Value) -> Option<&'a T> {
    let o = value.as_object()?;
    let heap = &cx.agent.heap;
    if heap.kind(o) != Kind::Intl {
        return None;
    }
    heap.intl_state(o)?.downcast_ref::<T>()
}

/// The same, mutable.
pub(super) fn state_mut<'a, T: 'static>(cx: &'a mut Cx<'_>, value: Value) -> Option<&'a mut T> {
    let o = value.as_object()?;
    let heap = &mut cx.agent.heap;
    if heap.kind(o) != Kind::Intl {
        return None;
    }
    heap.intl_state_mut(o)?.downcast_mut::<T>()
}

/// Internal slot `index` (after the state id) of a service object.
pub(super) fn slot(cx: &Cx<'_>, o: ObjRef, index: usize) -> Value {
    cx.agent.heap.slot(o, 1 + index)
}

pub(super) fn set_slot(cx: &mut Cx<'_>, o: ObjRef, index: usize, value: Value) {
    cx.agent.heap.set_slot(o, 1 + index, value);
}

/// The TypeError of a method called on the wrong object.
pub(super) fn incompatible(cx: &mut Cx<'_>, method: &str) -> crate::vm::Thrown {
    cx.type_error(&format!("Method {method} called on incompatible receiver"))
}

// ----- locales -----

/// The locales ICU has data for, canonical, sorted.
pub(super) fn available_locales() -> &'static [String] {
    static LIST: OnceLock<Vec<String>> = OnceLock::new();
    LIST.get_or_init(|| {
        let mut list: Vec<String> = feather_icu::intl::available_locales()
            .unwrap_or_default()
            .iter()
            .filter_map(|t| locale_id::canonicalize_tag(t))
            .collect();
        // The tags without the script that mean the same (`zh-TW` for
        // `zh-Hant-TW`): ICU resolves them as aliases.
        let mut aliases = Vec::new();
        for tag in &list {
            let Some(id) = LanguageId::parse(tag) else {
                continue;
            };
            if id.script.is_none() || id.region.is_none() {
                continue;
            }
            let mut short = id.clone();
            short.script = None;
            let short = short.to_tag();
            let full = feather_icu::maximize_locale(&short).ok();
            if full.as_deref().map(|f| f.replace('_', "-")) == Some(id.to_tag()) {
                aliases.push(short);
            }
        }
        list.extend(aliases);
        for extra in ["en", "en-US"] {
            list.push(extra.to_string());
        }
        list.sort();
        list.dedup();
        list
    })
}

fn is_available(tag: &str) -> bool {
    available_locales()
        .binary_search_by(|probe| probe.as_str().cmp(tag))
        .is_ok()
}

/// DefaultLocale: the host's locale as ICU names it (or `FEATHER_LOCALE`),
/// canonical and available; else `en-US`.
pub(super) fn default_locale() -> &'static str {
    static LOCALE: OnceLock<String> = OnceLock::new();
    LOCALE.get_or_init(|| {
        let wanted = std::env::var("FEATHER_LOCALE")
            .ok()
            .filter(|s| !s.is_empty())
            .or_else(|| feather_icu::default_locale().ok());
        let canonical = wanted
            .and_then(|t| LocaleId::parse(&t))
            .map(|mut l| {
                l.canonicalize();
                l.without_unicode()
            });
        match canonical {
            Some(tag) => match best_available(&tag) {
                Some(found) => found,
                None => "en-US".to_string(),
            },
            None => "en-US".to_string(),
        }
    })
}

/// BestAvailableLocale (9.2.2).
pub(super) fn best_available(locale: &str) -> Option<String> {
    let mut candidate = locale.to_string();
    loop {
        if is_available(&candidate) {
            return Some(candidate);
        }
        let mut pos = candidate.rfind('-')?;
        if pos >= 2 && candidate.as_bytes()[pos - 2] == b'-' {
            pos -= 2;
        }
        candidate.truncate(pos);
    }
}

/// CanonicalizeLocaleList (9.2.1).
pub(super) fn canonicalize_locale_list(cx: &mut Cx<'_>, locales: Value) -> JsResult<Vec<String>> {
    let mut seen: Vec<String> = Vec::new();
    if locales.is_undefined() {
        return Ok(seen);
    }
    let single = locales.is_string() || locale::locale_tag(cx, locales).is_some();
    let object = if single {
        cx.array_from(&[locales])
    } else {
        cx.to_object(locales)?
    };
    cx.root(Value::object(object));
    let length_key = cx.key("length");
    let len_value = cx.get_of(object, length_key)?;
    let len = cx.to_length(len_value)?;
    for k in 0..len {
        cx.tick()?;
        let key = cx.index_key(k);
        if !cx.has_property(object, key)? {
            continue;
        }
        let value = cx.get_of(object, key)?;
        if !value.is_string() && !value.is_object() {
            return Err(cx.type_error("Language tags must be strings or objects"));
        }
        let tag = match locale::locale_tag(cx, value) {
            Some(tag) => tag,
            None => cx.to_rust_string(value)?,
        };
        let Some(canonical) = locale_id::canonicalize_tag(&tag) else {
            return Err(cx.range_error(&format!("Incorrect locale information provided: {tag}")));
        };
        if !seen.contains(&canonical) {
            seen.push(canonical);
        }
    }
    Ok(seen)
}

/// What ResolveLocale found.
#[derive(Clone, Debug, Default)]
pub(super) struct Resolved {
    /// The locale with the supported `-u-` keywords (the `locale` of
    /// `resolvedOptions`).
    pub locale: String,
    /// The available locale the data comes from.
    pub data_locale: String,
    /// The value of each relevant extension key (`None`: no data).
    pub values: Vec<(&'static str, Option<String>)>,
}

impl Resolved {
    pub(super) fn get(&self, key: &str) -> Option<&str> {
        self.values
            .iter()
            .find(|(k, _)| *k == key)
            .and_then(|(_, v)| v.as_deref())
    }

    /// The locale to give ICU: the data locale with the keywords ICU
    /// should honour.
    pub(super) fn icu_locale(&self, keys: &[(&str, &str)]) -> String {
        let mut l = LocaleId::parse(&self.data_locale).unwrap_or_default();
        for (key, value) in keys {
            if !value.is_empty() {
                l.set_keyword(key, Some(value));
            }
        }
        l.to_tag()
    }
}

/// DefaultLocale for `cx`: honors `Host::default_locale()` when set, falling
/// back to the process's [`default_locale`].
pub(super) fn default_locale_for(cx: &Cx<'_>) -> String {
    if let Some(raw) = cx.host.default_locale()
        && let Some(mut parsed) = LocaleId::parse(raw)
    {
        parsed.canonicalize();
        let no_ext = parsed.without_unicode();
        if let Some(avail) = best_available(&no_ext) {
            return avail;
        }
        return no_ext;
    }
    default_locale().to_string()
}

/// ResolveLocale (9.2.7) with the lookup matcher (also used for "best
/// fit"). `options` holds the option value for some keys (already
/// validated); `data(key, locale)` lists the values a key may take for a
/// locale, the default first (empty: anything well formed is taken, the
/// default being the first item of `fallback` values).
pub(super) fn resolve_locale(
    cx: &Cx<'_>,
    requested: &[String],
    keys: &[&'static str],
    options: &[(&'static str, Option<String>)],
    data: &dyn Fn(&str, &str) -> Vec<String>,
) -> Resolved {
    let mut found: Option<(String, Option<LocaleId>)> = None;
    for tag in requested {
        let Some(parsed) = LocaleId::parse(tag) else {
            continue;
        };
        let no_ext = parsed.without_unicode();
        if let Some(available) = best_available(&no_ext) {
            let ext = (parsed.has_unicode).then_some(parsed);
            found = Some((available, ext));
            break;
        }
    }
    let (data_locale, extension) = found.unwrap_or_else(|| (default_locale_for(cx), None));
    let mut result_locale = LocaleId::parse(&data_locale).unwrap_or_default();
    let mut supported: Vec<(String, String)> = Vec::new();
    let mut values = Vec::new();
    for &key in keys {
        let key_data = data(key, &data_locale);
        let mut value = key_data.first().cloned();
        let mut supported_keyword: Option<(String, String)> = None;
        if let Some(ext) = &extension
            && let Some(requested_value) = ext.keyword(key)
        {
            if !requested_value.is_empty() {
                if key_data.iter().any(|v| v == requested_value) {
                    value = Some(requested_value.to_string());
                    supported_keyword = Some((key.to_string(), requested_value.to_string()));
                }
            } else if key_data.iter().any(|v| v == "true") {
                value = Some("true".to_string());
                supported_keyword = Some((key.to_string(), String::new()));
            }
        }
        if let Some((_, Some(option))) = options.iter().find(|(k, _)| *k == key) {
            let lower = option.to_ascii_lowercase();
            let mut canonical = locale_id::canonicalize_uvalue(key, &lower);
            if canonical.is_empty() {
                canonical = "true".to_string();
            }
            if value.as_deref() != Some(canonical.as_str())
                && key_data.contains(&canonical)
            {
                value = Some(canonical);
                supported_keyword = None;
            }
        }
        if let Some(kw) = supported_keyword {
            supported.push(kw);
        }
        values.push((key, value));
    }
    // Attributes of the -u- extension are not supported keywords, so the
    // resolved locale leaves them out.
    for (k, v) in &supported {
        result_locale.keywords.push((k.clone(), v.clone()));
        result_locale.has_unicode = true;
    }
    result_locale.keywords.sort_by(|a, b| a.0.cmp(&b.0));
    Resolved {
        locale: result_locale.to_tag(),
        data_locale,
        values,
    }
}

/// SupportedLocales (9.2.10) as the `supportedLocalesOf` of every service.
pub(super) fn supported_locales_of(cx: &mut Cx<'_>, args: &Args) -> JsResult<Value> {
    let locales = args.get(cx, 0);
    let options = args.get(cx, 1);
    let requested = canonicalize_locale_list(cx, locales)?;
    let options = coerce_options_to_object(cx, options)?;
    get_string_option(
        cx,
        options,
        "localeMatcher",
        &["lookup", "best fit"],
        Some("best fit"),
    )?;
    let mut out = Vec::new();
    for tag in &requested {
        let no_ext = LocaleId::parse(tag)
            .map(|l| l.without_unicode())
            .unwrap_or_default();
        if best_available(&no_ext).is_some() {
            out.push(cx.string(tag));
        }
    }
    Ok(Value::object(cx.array_from(&out)))
}

// ----- options -----

/// CoerceOptionsToObject (9.2.11): an object without a prototype for
/// undefined.
pub(super) fn coerce_options_to_object(cx: &mut Cx<'_>, options: Value) -> JsResult<ObjRef> {
    if options.is_undefined() {
        return Ok(cx.new_object_with_proto(Value::NULL));
    }
    let o = cx.to_object(options)?;
    cx.root(Value::object(o));
    Ok(o)
}

/// GetOptionsObject: undefined as an empty object, objects as they are,
/// anything else a TypeError.
pub(super) fn get_options_object(cx: &mut Cx<'_>, options: Value) -> JsResult<ObjRef> {
    if options.is_undefined() {
        return Ok(cx.new_object_with_proto(Value::NULL));
    }
    match options.as_object() {
        Some(o) => Ok(o),
        None => Err(cx.type_error("Options must be an object")),
    }
}

/// GetOption (9.2.12) of type "string": the string, checked against
/// `values` (any when empty), or `default` when undefined.
pub(super) fn get_string_option(
    cx: &mut Cx<'_>,
    options: ObjRef,
    property: &str,
    values: &[&str],
    default: Option<&str>,
) -> JsResult<Option<String>> {
    let value = cx.get_named(options, property)?;
    if value.is_undefined() {
        return Ok(default.map(str::to_string));
    }
    let text = cx.to_rust_string(value)?;
    if !values.is_empty() && !values.contains(&text.as_str()) {
        return Err(cx.range_error(&format!("Value {text} out of range for {property}")));
    }
    Ok(Some(text))
}

/// GetOption of type "boolean".
pub(super) fn get_bool_option(
    cx: &mut Cx<'_>,
    options: ObjRef,
    property: &str,
    default: Option<bool>,
) -> JsResult<Option<bool>> {
    let value = cx.get_named(options, property)?;
    if value.is_undefined() {
        return Ok(default);
    }
    Ok(Some(cx.to_boolean(value)))
}

/// DefaultNumberOption (9.2.14).
pub(super) fn default_number_option(
    cx: &mut Cx<'_>,
    value: Value,
    min: f64,
    max: f64,
    fallback: Option<f64>,
    property: &str,
) -> JsResult<Option<f64>> {
    if value.is_undefined() {
        return Ok(fallback);
    }
    let n = cx.to_number(value)?;
    if n.is_nan() || n < min || n > max {
        return Err(cx.range_error(&format!("{property} value is out of range.")));
    }
    Ok(Some(n.floor()))
}

/// GetNumberOption (9.2.15).
pub(super) fn get_number_option(
    cx: &mut Cx<'_>,
    options: ObjRef,
    property: &str,
    min: f64,
    max: f64,
    fallback: Option<f64>,
) -> JsResult<Option<f64>> {
    let value = cx.get_named(options, property)?;
    default_number_option(cx, value, min, max, fallback, property)
}

/// The `type` production of UTS 35 (`(3*8alphanum) *("-" (3*8alphanum))`),
/// which `calendar`, `collation` and `numberingSystem` options must match.
pub(super) fn is_unicode_type(text: &str) -> bool {
    locale_id::is_type_sequence(text)
}

/// An object `{ [key]: value, ... }` of `resolvedOptions`, in order;
/// absent values are left out.
pub(super) fn options_object(cx: &mut Cx<'_>, entries: &[(&str, OptValue)]) -> JsResult<Value> {
    let object = cx.new_object();
    cx.root(Value::object(object));
    for (name, value) in entries {
        let v = match value {
            OptValue::None => continue,
            OptValue::Str(s) => cx.string(s),
            OptValue::Bool(b) => Value::boolean(*b),
            OptValue::Num(n) => Value::number(*n),
            OptValue::Value(v) => *v,
        };
        let key = cx.key(name);
        cx.create_data_property_or_throw(object, key, v)?;
    }
    Ok(Value::object(object))
}

/// A value of [`options_object`].
pub(crate) enum OptValue {
    None,
    Str(String),
    Bool(bool),
    Num(f64),
    Value(Value),
}

impl OptValue {
    pub(super) fn opt_str(v: &Option<String>) -> OptValue {
        match v {
            Some(s) => OptValue::Str(s.clone()),
            None => OptValue::None,
        }
    }
}

// ----- Intl.getCanonicalLocales, Intl.supportedValuesOf -----

fn get_canonical_locales(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let locales = args.get(cx, 0);
    let list = canonicalize_locale_list(cx, locales)?;
    let values: Vec<Value> = list.iter().map(|t| cx.string(t)).collect();
    Ok(Value::object(cx.array_from(&values)))
}

/// The ECMA-402 sanctioned simple units (table 2).
pub(super) const SIMPLE_UNITS: &[&str] = &[
    "acre",
    "bit",
    "byte",
    "celsius",
    "centimeter",
    "day",
    "degree",
    "fahrenheit",
    "fluid-ounce",
    "foot",
    "gallon",
    "gigabit",
    "gigabyte",
    "gram",
    "hectare",
    "hour",
    "inch",
    "kilobit",
    "kilobyte",
    "kilogram",
    "kilometer",
    "liter",
    "megabit",
    "megabyte",
    "meter",
    "microsecond",
    "mile",
    "mile-scandinavian",
    "milliliter",
    "millimeter",
    "millisecond",
    "minute",
    "month",
    "nanosecond",
    "ounce",
    "percent",
    "petabyte",
    "pound",
    "second",
    "stone",
    "terabit",
    "terabyte",
    "week",
    "yard",
    "year",
];

/// ICU calendar names as BCP 47 `ca` values.
pub(super) fn calendar_to_bcp47(name: &str) -> String {
    match name {
        "gregorian" => "gregory".to_string(),
        "ethiopic-amete-alem" => "ethioaa".to_string(),
        other => other.to_string(),
    }
}

/// BCP 47 `ca` values as ICU calendar names.
pub(super) fn calendar_to_icu(name: &str) -> String {
    match name {
        "gregory" => "gregorian".to_string(),
        "ethioaa" => "ethiopic-amete-alem".to_string(),
        other => other.to_string(),
    }
}

/// ICU collation names as BCP 47 `co` values.
pub(super) fn collation_to_bcp47(name: &str) -> String {
    match name {
        "phonebook" => "phonebk".to_string(),
        "traditional" => "trad".to_string(),
        "dictionary" => "dict".to_string(),
        "gb2312han" => "gb2312".to_string(),
        other => other.to_string(),
    }
}

/// Numbering systems that are not simple digits (ECMA-402 lists only
/// those with digits).
pub(super) fn is_algorithmic_numbering(name: &str) -> bool {
    matches!(
        name,
        "armn"
            | "armnlow"
            | "cyrl"
            | "ethi"
            | "geor"
            | "grek"
            | "greklow"
            | "hanidays"
            | "hans"
            | "hansfin"
            | "hant"
            | "hantfin"
            | "hebr"
            | "jpan"
            | "jpanfin"
            | "jpanyear"
            | "roman"
            | "romanlow"
            | "taml"
    )
}

/// Every calendar, as BCP 47 values, sorted.
pub(super) fn all_calendars() -> &'static [String] {
    static LIST: OnceLock<Vec<String>> = OnceLock::new();
    LIST.get_or_init(|| {
        let mut list: Vec<String> =
            feather_icu::intl::keyword_values(feather_icu::intl::KeywordKind::Calendar, "und", false)
                .unwrap_or_default()
                .iter()
                .map(|c| calendar_to_bcp47(c))
                // Intl.Era-monthcode: the astronomical Islamic calendars
                // are not offered (DateTimeFormat falls back from them).
                .filter(|c| c != "islamic" && c != "islamic-rgsa")
                .collect();
        if list.is_empty() {
            list.push("gregory".to_string());
        }
        list.sort();
        list.dedup();
        list
    })
}

/// Every collation, as BCP 47 values, sorted, without `standard` and `search`.
pub(super) fn all_collations() -> &'static [String] {
    static LIST: OnceLock<Vec<String>> = OnceLock::new();
    LIST.get_or_init(|| {
        let mut list: Vec<String> = feather_icu::intl::keyword_values(
            feather_icu::intl::KeywordKind::AllCollations,
            "und",
            false,
        )
        .unwrap_or_default()
        .iter()
        .map(|c| collation_to_bcp47(c))
        .filter(|c| c != "standard" && c != "search" && !c.is_empty())
        .collect();
        list.sort();
        list.dedup();
        list
    })
}

/// Every numbering system with simple digits, sorted.
pub(super) fn all_numbering_systems() -> &'static [String] {
    static LIST: OnceLock<Vec<String>> = OnceLock::new();
    LIST.get_or_init(|| {
        let mut list: Vec<String> = feather_icu::intl::keyword_values(
            feather_icu::intl::KeywordKind::AllNumberingSystems,
            "und",
            false,
        )
        .unwrap_or_default()
        .into_iter()
        .filter(|n| !is_algorithmic_numbering(n))
        .collect();
        if list.is_empty() {
            list.push("latn".to_string());
        }
        list.sort();
        list.dedup();
        list
    })
}

/// Every current currency code, sorted.
pub(super) fn all_currencies() -> &'static [String] {
    static LIST: OnceLock<Vec<String>> = OnceLock::new();
    LIST.get_or_init(|| {
        let mut list: Vec<String> = feather_icu::intl::keyword_values(
            feather_icu::intl::KeywordKind::AllCurrencies,
            "und",
            false,
        )
        .unwrap_or_default()
        .into_iter()
        .map(|c| c.to_ascii_uppercase())
        .filter(|c| c.len() == 3)
        .collect();
        list.sort();
        list.dedup();
        list
    })
}

fn supported_values_of(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let key = args.get(cx, 0);
    let key = cx.to_rust_string(key)?;
    let list: Vec<String> = match key.as_str() {
        "calendar" => all_calendars().to_vec(),
        "collation" => all_collations().to_vec(),
        "currency" => all_currencies().to_vec(),
        "numberingSystem" => all_numbering_systems().to_vec(),
        "timeZone" => super::timezone::available_primary_zones(),
        "unit" => SIMPLE_UNITS.iter().map(|s| s.to_string()).collect(),
        _ => return Err(cx.range_error(&format!("Invalid key : {key}"))),
    };
    let values: Vec<Value> = list.iter().map(|t| cx.string(t)).collect();
    Ok(Value::object(cx.array_from(&values)))
}

/// The numbering systems a locale may use (`nu` data): its default first,
/// then every simple one.
pub(super) fn numbering_data(locale: &str) -> Vec<String> {
    let default = feather_icu::intl::default_numbering_system(locale)
        .ok()
        .filter(|(_, algorithmic)| !algorithmic)
        .map(|(n, _)| n)
        .unwrap_or_else(|| "latn".to_string());
    let mut out = vec![default];
    out.extend(all_numbering_systems().iter().cloned());
    out
}

/// The calendars a locale may use (`ca` data): its default first.
pub(super) fn calendar_data(locale: &str) -> Vec<String> {
    let mut out: Vec<String> =
        feather_icu::intl::keyword_values(feather_icu::intl::KeywordKind::Calendar, locale, true)
            .unwrap_or_default()
            .iter()
            .take(1)
            .map(|c| calendar_to_bcp47(c))
            .collect();
    if out.is_empty() {
        out.push("gregory".to_string());
    }
    out.extend(all_calendars().iter().cloned());
    out.push("islamic".to_string());
    out.push("islamic-rgsa".to_string());
    out
}

/// An ICU error as a JavaScript error (a RangeError: ICU refused the
/// options or the data is missing).
pub(super) fn icu_error(cx: &mut Cx<'_>, error: feather_icu::IcuError) -> crate::vm::Thrown {
    cx.range_error(&format!("Internal ICU error: {error}"))
}

/// Writes `parts` (type, value) as an array of `{ type, value }` objects,
/// with `extra` fields after `value` for each part.
/// One part of a `formatToParts` result: type, value and extra properties.
pub(crate) type Part = (String, Vec<u16>, Vec<(&'static str, Value)>);

pub(super) fn parts_array(
    cx: &mut Cx<'_>,
    parts: &[Part],
) -> JsResult<Value> {
    let array = cx.new_array(0);
    cx.root(Value::object(array));
    let type_key = cx.key("type");
    let value_key = cx.key("value");
    for (index, (kind, value, extra)) in parts.iter().enumerate() {
        let object = cx.new_object();
        cx.root(Value::object(object));
        let t = cx.string(kind);
        cx.create_data_property_or_throw(object, type_key, t)?;
        let v = cx.string_from_units(value);
        cx.create_data_property_or_throw(object, value_key, v)?;
        for (name, value) in extra {
            let key = cx.key(name);
            cx.create_data_property_or_throw(object, key, *value)?;
        }
        let key = cx.index_key(index as u64);
        cx.create_data_property_or_throw(array, key, Value::object(object))?;
    }
    Ok(Value::object(array))
}

/// The language of TransformCase (ECMA-402 19.1.2.1) when it has
/// language-sensitive case mappings: Lithuanian, Turkish, Azeri.
pub(crate) fn case_language(cx: &mut Cx<'_>, locales: Value) -> JsResult<Option<&'static str>> {
    let requested = canonicalize_locale_list(cx, locales)?;
    let first = match requested.first() {
        Some(tag) => tag.clone(),
        None => default_locale_for(cx),
    };
    let language = first.split('-').next().unwrap_or("");
    Ok(match language {
        "tr" => Some("tr"),
        "az" => Some("az"),
        "lt" => Some("lt"),
        _ => None,
    })
}
