//! `Intl.Locale` (ECMA-402 14).

use super::locale_id::{self, LanguageId, LocaleId};
use super::{
    coerce_options_to_object, get_bool_option, get_string_option, incompatible, install,
    is_unicode_type, new_service, state,
};
use crate::value::{ObjRef, Value};
use crate::vm::native::{Args, NativeSpec};
use crate::vm::{Cx, Intrinsic, JsResult};

/// What an `Intl.Locale` holds.
#[derive(Clone)]
pub(crate) struct LocaleState {
    /// The whole canonical tag ([[Locale]]).
    pub tag: String,
    pub base: LanguageId,
    pub calendar: Option<String>,
    pub collation: Option<String>,
    pub first_day: Option<String>,
    pub hour_cycle: Option<String>,
    pub case_first: Option<String>,
    pub numeric: bool,
    pub numbering: Option<String>,
}

static CONSTRUCTOR: NativeSpec = NativeSpec::constructor("Locale", 1, construct);
static STATICS: &[NativeSpec] = &[];
static METHODS: &[NativeSpec] = &[
    NativeSpec::function("maximize", 0, maximize),
    NativeSpec::function("minimize", 0, minimize),
    NativeSpec::function("toString", 0, to_string),
    NativeSpec::function("getCalendars", 0, get_calendars),
    NativeSpec::function("getCollations", 0, get_collations),
    NativeSpec::function("getHourCycles", 0, get_hour_cycles),
    NativeSpec::function("getNumberingSystems", 0, get_numbering_systems),
    NativeSpec::function("getTimeZones", 0, get_time_zones),
    NativeSpec::function("getTextInfo", 0, get_text_info),
    NativeSpec::function("getWeekInfo", 0, get_week_info),
];

static GETTERS: &[NativeSpec] = &[
    NativeSpec::function("baseName", 0, get_base_name),
    NativeSpec::function("calendar", 0, get_calendar),
    NativeSpec::function("caseFirst", 0, get_case_first),
    NativeSpec::function("collation", 0, get_collation),
    NativeSpec::function("firstDayOfWeek", 0, get_first_day),
    NativeSpec::function("hourCycle", 0, get_hour_cycle),
    NativeSpec::function("numeric", 0, get_numeric),
    NativeSpec::function("numberingSystem", 0, get_numbering_system),
    NativeSpec::function("language", 0, get_language),
    NativeSpec::function("script", 0, get_script),
    NativeSpec::function("region", 0, get_region),
    NativeSpec::function("variants", 0, get_variants),
];

pub(super) fn create(cx: &mut Cx<'_>, intl: ObjRef) {
    let (_, proto) = install(
        cx,
        intl,
        &CONSTRUCTOR,
        Intrinsic::IntlLocale,
        Intrinsic::IntlLocalePrototype,
        "Intl.Locale",
        STATICS,
        METHODS,
    );
    for spec in GETTERS {
        let key = cx.key(spec.name);
        cx.define_accessor(proto, key, Some(spec), None);
    }
}

/// The tag of an `Intl.Locale` object ([[InitializedLocale]]).
pub(crate) fn locale_tag(cx: &Cx<'_>, value: Value) -> Option<String> {
    state::<LocaleState>(cx, value).map(|s| s.tag.clone())
}

fn weekday_to_string(fw: &str) -> String {
    match fw {
        "0" | "7" => "sun",
        "1" => "mon",
        "2" => "tue",
        "3" => "wed",
        "4" => "thu",
        "5" => "fri",
        "6" => "sat",
        other => other,
    }
    .to_string()
}

fn construct(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    if !args.is_construct() {
        return Err(cx.type_error("Constructor Intl.Locale requires 'new'"));
    }
    let new_target = args.new_target;
    let proto = cx.prototype_from_constructor(new_target, Intrinsic::IntlLocalePrototype)?;
    cx.root(Value::object(proto));
    let tag_value = args.get(cx, 0);
    let options = args.get(cx, 1);
    if !tag_value.is_string() && !tag_value.is_object() {
        return Err(cx.type_error("First argument to Intl.Locale constructor can't be empty or missing"));
    }
    let tag = match locale_tag(cx, tag_value) {
        Some(tag) => tag,
        None => cx.to_rust_string(tag_value)?,
    };
    let Some(mut parsed) = LocaleId::parse(&tag) else {
        return Err(cx.range_error(&format!("Incorrect locale information provided: {tag}")));
    };
    let options = coerce_options_to_object(cx, options)?;
    parsed.canonicalize();
    // UpdateLanguageId.
    let base = parsed.id.clone();
    let language = get_string_option(cx, options, "language", &[], Some(&base.language))?
        .unwrap_or_default();
    if !locale_id::is_language_subtag(&language) {
        return Err(cx.range_error("Invalid language subtag"));
    }
    let script = get_string_option(cx, options, "script", &[], base.script.as_deref())?;
    if let Some(s) = &script
        && !locale_id::is_script_subtag(s)
    {
        return Err(cx.range_error("Invalid script subtag"));
    }
    let region = get_string_option(cx, options, "region", &[], base.region.as_deref())?;
    if let Some(r) = &region
        && !locale_id::is_region_subtag(r)
    {
        return Err(cx.range_error("Invalid region subtag"));
    }
    let base_variants = (!base.variants.is_empty()).then(|| base.variants.join("-"));
    let variants = get_string_option(cx, options, "variants", &[], base_variants.as_deref())?;
    let mut variant_list: Vec<String> = Vec::new();
    if let Some(v) = &variants {
        if v.is_empty() {
            return Err(cx.range_error("Invalid variants subtag"));
        }
        for part in v.to_ascii_lowercase().split('-') {
            if !locale_id::is_variant_subtag(part) || variant_list.iter().any(|x| x == part) {
                return Err(cx.range_error("Invalid variants subtag"));
            }
            variant_list.push(part.to_string());
        }
    }
    let mut new_id = LanguageId {
        language: language.to_ascii_lowercase(),
        script: script.map(|s| {
            let mut t = s.to_ascii_lowercase();
            if let Some(first) = t.get_mut(0..1) {
                first.make_ascii_uppercase();
            }
            t
        }),
        region: region.map(|r| r.to_ascii_uppercase()),
        variants: variant_list,
    };
    locale_id::canonicalize_language_id(&mut new_id);
    parsed.id = new_id;
    // Options of the extension keys.
    let calendar = get_string_option(cx, options, "calendar", &[], None)?;
    if let Some(c) = &calendar
        && !is_unicode_type(c)
    {
        return Err(cx.range_error("Invalid calendar"));
    }
    let collation = get_string_option(cx, options, "collation", &[], None)?;
    if let Some(c) = &collation
        && !is_unicode_type(c)
    {
        return Err(cx.range_error("Invalid collation"));
    }
    let first_day = get_string_option(cx, options, "firstDayOfWeek", &[], None)?;
    let first_day = match first_day {
        Some(fw) => {
            let fw = weekday_to_string(&fw);
            if !is_unicode_type(&fw) {
                return Err(cx.range_error("Invalid firstDayOfWeek"));
            }
            Some(fw)
        }
        None => None,
    };
    let hour_cycle = get_string_option(cx, options, "hourCycle", &["h11", "h12", "h23", "h24"], None)?;
    let case_first = get_string_option(cx, options, "caseFirst", &["upper", "lower", "false"], None)?;
    let numeric = get_bool_option(cx, options, "numeric", None)?;
    let numbering = get_string_option(cx, options, "numberingSystem", &[], None)?;
    if let Some(n) = &numbering
        && !is_unicode_type(n)
    {
        return Err(cx.range_error("Invalid numberingSystem"));
    }
    // MakeLocaleRecord.
    let overrides: [(&str, Option<String>); 7] = [
        ("ca", calendar),
        ("co", collation),
        ("fw", first_day),
        ("hc", hour_cycle),
        ("kf", case_first),
        ("kn", numeric.map(|b| b.to_string())),
        ("nu", numbering),
    ];
    for (key, value) in &overrides {
        if let Some(v) = value {
            let canonical = locale_id::canonicalize_uvalue(key, &v.to_ascii_lowercase());
            parsed.set_keyword(key, Some(if canonical.is_empty() { "true" } else { &canonical }));
        }
    }
    let tag = parsed.to_tag();
    let Some(mut reparsed) = LocaleId::parse(&tag) else {
        return Err(cx.range_error("Incorrect locale information provided"));
    };
    reparsed.canonicalize();
    let tag = reparsed.to_tag();
    let value = |key: &str| -> Option<String> {
        reparsed.keyword(key).map(str::to_string)
    };
    let state_value = LocaleState {
        tag,
        base: reparsed.id.clone(),
        calendar: value("ca"),
        collation: value("co"),
        first_day: value("fw"),
        hour_cycle: value("hc"),
        case_first: value("kf"),
        numeric: matches!(value("kn").as_deref(), Some("" | "true")),
        numbering: value("nu"),
    };
    let object = new_service(cx, proto, state_value, 0);
    Ok(Value::object(object))
}

fn this_locale(cx: &mut Cx<'_>, this: Value, method: &str) -> JsResult<LocaleState> {
    match state::<LocaleState>(cx, this) {
        Some(s) => Ok(s.clone()),
        None => Err(incompatible(cx, method)),
    }
}

fn opt_string(cx: &mut Cx<'_>, value: Option<String>) -> Value {
    match value {
        Some(s) => cx.string(&s),
        None => Value::UNDEFINED,
    }
}

fn get_base_name(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let v = this_locale(cx, this, "Intl.Locale.prototype.baseName")?.base.to_tag();
    Ok(cx.string(&v))
}

fn get_calendar(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let v = this_locale(cx, this, "Intl.Locale.prototype.calendar")?.calendar.clone();
    Ok(opt_string(cx, v))
}

fn get_case_first(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let v = this_locale(cx, this, "Intl.Locale.prototype.caseFirst")?.case_first.clone();
    Ok(opt_string(cx, v))
}

fn get_collation(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let v = this_locale(cx, this, "Intl.Locale.prototype.collation")?.collation.clone();
    Ok(opt_string(cx, v))
}

fn get_first_day(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let v = this_locale(cx, this, "Intl.Locale.prototype.firstDayOfWeek")?.first_day.clone();
    Ok(opt_string(cx, v))
}

fn get_hour_cycle(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let v = this_locale(cx, this, "Intl.Locale.prototype.hourCycle")?.hour_cycle.clone();
    Ok(opt_string(cx, v))
}

fn get_numeric(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let v = this_locale(cx, this, "Intl.Locale.prototype.numeric")?.numeric;
    Ok(Value::boolean(v))
}

fn get_numbering_system(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let v = this_locale(cx, this, "Intl.Locale.prototype.numberingSystem")?.numbering.clone();
    Ok(opt_string(cx, v))
}

fn get_language(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let v = this_locale(cx, this, "Intl.Locale.prototype.language")?.base.language.clone();
    Ok(cx.string(&v))
}

fn get_script(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let v = this_locale(cx, this, "Intl.Locale.prototype.script")?.base.script.clone();
    Ok(opt_string(cx, v))
}

fn get_region(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let v = this_locale(cx, this, "Intl.Locale.prototype.region")?.base.region.clone();
    Ok(opt_string(cx, v))
}

fn get_variants(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let s = this_locale(cx, this, "Intl.Locale.prototype.variants")?;
    let v = (!s.base.variants.is_empty()).then(|| s.base.variants.join("-"));
    Ok(opt_string(cx, v))
}

fn to_string(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let v = this_locale(cx, this, "Intl.Locale.prototype.toString")?.tag.clone();
    Ok(cx.string(&v))
}

/// A new `Intl.Locale` (from `%Intl.Locale.prototype%`) for `tag`.
fn locale_from_tag(cx: &mut Cx<'_>, tag: &str) -> JsResult<Value> {
    let ctor = cx.intrinsic(Intrinsic::IntlLocale);
    let text = cx.string(tag);
    cx.construct(Value::object(ctor), &[text], Value::object(ctor))
}

fn with_base(tag: &str, base: &LanguageId) -> String {
    let Some(mut parsed) = LocaleId::parse(tag) else {
        return tag.to_string();
    };
    parsed.id = base.clone();
    parsed.to_tag()
}

fn maximize(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let (tag, base) = {
        let s = this_locale(cx, this, "Intl.Locale.prototype.maximize")?;
        (s.tag.clone(), s.base.clone())
    };
    let max = feather_icu::maximize_locale(&base.to_tag())
        .ok()
        .and_then(|t| LanguageId::parse(&t));
    let new_base = match max {
        Some(mut m) => {
            m.variants = base.variants.clone();
            m
        }
        None => base,
    };
    locale_from_tag(cx, &with_base(&tag, &new_base))
}

fn minimize(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let (tag, base) = {
        let s = this_locale(cx, this, "Intl.Locale.prototype.minimize")?;
        (s.tag.clone(), s.base.clone())
    };
    let min = feather_icu::minimize_locale(&base.to_tag())
        .ok()
        .and_then(|t| LanguageId::parse(&t));
    let new_base = match min {
        Some(mut m) => {
            m.variants = base.variants.clone();
            m
        }
        None => base,
    };
    locale_from_tag(cx, &with_base(&tag, &new_base))
}

/// The tag whose region data applies to a locale: the `rg` override,
/// else the region of the `sd` subdivision, else its own region.
fn region_tag(s: &LocaleState) -> String {
    let parsed = LocaleId::parse(&s.tag);
    let region_of = |v: &str| -> Option<String> {
        let b = v.as_bytes();
        if b.len() >= 3 && b[..3].iter().all(u8::is_ascii_digit) {
            return Some(v[..3].to_string());
        }
        if b.len() >= 2 && b[..2].iter().all(u8::is_ascii_alphabetic) {
            return Some(v[..2].to_ascii_uppercase());
        }
        None
    };
    let region = parsed
        .as_ref()
        .and_then(|p| p.keyword("rg").filter(|v| v.len() == 6).and_then(region_of))
        .or_else(|| s.base.region.clone())
        .or_else(|| {
            parsed
                .as_ref()
                .and_then(|p| p.keyword("sd").filter(|v| v.len() >= 3).and_then(region_of))
        });
    let mut base = s.base.clone();
    base.variants.clear();
    if let Some(r) = region {
        base.region = Some(r);
    }
    base.to_tag()
}

fn string_array(cx: &mut Cx<'_>, items: &[String]) -> Value {
    let values: Vec<Value> = items.iter().map(|s| cx.string(s)).collect();
    Value::object(cx.array_from(&values))
}

fn get_calendars(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let (tag, calendar) = {
        let s = this_locale(cx, this, "Intl.Locale.prototype.getCalendars")?;
        (region_tag(&s), s.calendar.clone())
    };
    let list = match calendar {
        Some(c) => vec![c],
        None => {
            let mut list: Vec<String> = feather_icu::intl::keyword_values(
                feather_icu::intl::KeywordKind::Calendar,
                &tag,
                true,
            )
            .unwrap_or_default()
            .iter()
            .map(|c| super::calendar_to_bcp47(c))
            .collect();
            if list.is_empty() {
                list.push("gregory".to_string());
            }
            list
        }
    };
    Ok(string_array(cx, &list))
}

fn get_collations(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let (tag, collation) = {
        let s = this_locale(cx, this, "Intl.Locale.prototype.getCollations")?;
        (s.base.to_tag(), s.collation.clone())
    };
    let list = match collation {
        Some(c) => vec![c],
        None => {
            let mut list: Vec<String> = feather_icu::intl::keyword_values(
                feather_icu::intl::KeywordKind::Collation,
                &tag,
                false,
            )
            .unwrap_or_default()
            .iter()
            .map(|c| super::collation_to_bcp47(c))
            .filter(|c| c != "standard" && c != "search")
            .collect();
            if list.is_empty() {
                list.push("emoji".to_string());
                list.push("eor".to_string());
            }
            list.sort();
            list.dedup();
            list
        }
    };
    Ok(string_array(cx, &list))
}

fn hour_cycle_name(code: i32) -> &'static str {
    match code {
        0 => "h11",
        1 => "h12",
        3 => "h24",
        _ => "h23",
    }
}

fn get_hour_cycles(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let (tag, hc) = {
        let s = this_locale(cx, this, "Intl.Locale.prototype.getHourCycles")?;
        (region_tag(&s), s.hour_cycle.clone())
    };
    let list = match hc {
        Some(h) => vec![h],
        None => {
            let code = feather_icu::intl::default_hour_cycle(&tag).unwrap_or(2);
            vec![hour_cycle_name(code).to_string()]
        }
    };
    Ok(string_array(cx, &list))
}

fn get_numbering_systems(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let (tag, nu) = {
        let s = this_locale(cx, this, "Intl.Locale.prototype.getNumberingSystems")?;
        (s.base.to_tag(), s.numbering.clone())
    };
    let list = match nu {
        Some(n) => vec![n],
        None => {
            let name = feather_icu::intl::default_numbering_system(&tag)
                .map(|(n, _)| n)
                .unwrap_or_else(|_| "latn".to_string());
            vec![name]
        }
    };
    Ok(string_array(cx, &list))
}

fn get_time_zones(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let region = this_locale(cx, this, "Intl.Locale.prototype.getTimeZones")?
        .base
        .region
        .clone();
    let Some(region) = region else {
        return Ok(Value::UNDEFINED);
    };
    let mut list: Vec<String> = feather_icu::intl::keyword_values(
        feather_icu::intl::KeywordKind::CountryTimeZones,
        &region,
        false,
    )
    .unwrap_or_default()
    .iter()
    .filter_map(|z| super::super::timezone::available_named_zone(z).map(|(_, p)| p))
    .collect();
    list.sort();
    list.dedup();
    Ok(string_array(cx, &list))
}

/// Scripts written right to left (Unicode's `Bidi_Class` of their letters).
const RTL_SCRIPTS: &[&str] = &[
    "Adlm", "Arab", "Aran", "Armi", "Avst", "Chrs", "Cprt", "Elym", "Hatr", "Hebr", "Hung",
    "Khar", "Lydi", "Mand", "Mani", "Mend", "Merc", "Mero", "Narb", "Nbat", "Nkoo", "Orkh",
    "Ougr", "Palm", "Phli", "Phlp", "Phnx", "Prti", "Rohg", "Samr", "Sarb", "Sogd", "Sogo",
    "Syrc", "Thaa", "Yezi",
];

fn get_text_info(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let base = this_locale(cx, this, "Intl.Locale.prototype.getTextInfo")?.base;
    let script = match &base.script {
        Some(s) => Some(s.clone()),
        None => feather_icu::maximize_locale(&base.to_tag())
            .ok()
            .and_then(|t| LanguageId::parse(&t))
            .and_then(|l| l.script),
    };
    let direction = match script.as_deref() {
        None => None,
        Some(s) if RTL_SCRIPTS.contains(&s) => Some("rtl"),
        Some("Zyyy" | "Zinh" | "Zxxx" | "Zzzz" | "Zmth" | "Zsym" | "Zsye" | "Brai") => None,
        Some(s) if s.starts_with("Qa") => None,
        Some(s) => feather_icu::display_name("en", feather_icu::DisplayNameKind::Script, s)
            .ok()
            .flatten()
            .filter(|n| n != s)
            .map(|_| "ltr"),
    };
    let object = cx.new_object();
    cx.root(Value::object(object));
    let key = cx.key("direction");
    let v = match direction {
        Some(d) => cx.string(d),
        None => Value::UNDEFINED,
    };
    cx.create_data_property_or_throw(object, key, v)?;
    Ok(Value::object(object))
}

fn get_week_info(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let (tag, fw) = {
        let s = this_locale(cx, this, "Intl.Locale.prototype.getWeekInfo")?;
        (region_tag(&s), s.first_day.clone())
    };
    let (first, _minimal, weekend) =
        feather_icu::intl::week_info(&tag).unwrap_or((1, 1, 0b1000_0010));
    // ICU: 1 Sunday .. 7 Saturday; ECMA-402: 1 Monday .. 7 Sunday.
    let to_iso = |d: i32| if d == 1 { 7 } else { d - 1 };
    let first_iso = match fw.as_deref() {
        Some("mon") => 1,
        Some("tue") => 2,
        Some("wed") => 3,
        Some("thu") => 4,
        Some("fri") => 5,
        Some("sat") => 6,
        Some("sun") => 7,
        _ => to_iso(first),
    };
    let mut weekend_days: Vec<i32> = (1..=7).filter(|d| weekend & (1 << d) != 0).map(to_iso).collect();
    weekend_days.sort();
    let object = cx.new_object();
    cx.root(Value::object(object));
    let key = cx.key("firstDay");
    cx.create_data_property_or_throw(object, key, Value::int(first_iso))?;
    let values: Vec<Value> = weekend_days.iter().map(|d| Value::int(*d)).collect();
    let array = cx.array_from(&values);
    let key = cx.key("weekend");
    cx.create_data_property_or_throw(object, key, Value::object(array))?;
    Ok(Value::object(object))
}
