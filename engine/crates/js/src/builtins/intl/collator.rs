//! `Intl.Collator` (ECMA-402 10) and `String.prototype.localeCompare`.

use super::{
    OptValue, Resolved, canonicalize_locale_list, coerce_options_to_object, collation_to_bcp47,
    get_bool_option, get_string_option, icu_error, incompatible, install, is_unicode_type,
    new_service, options_object, resolve_locale, set_slot, slot, state, supported_locales_of,
};
use crate::value::{ObjRef, Value};
use crate::vm::native::{Args, NativeSpec};
use crate::vm::{Cx, Intrinsic, JsResult};
use feather_icu::{CaseFirst, Collator, CollatorOptions, CollatorUsage, Sensitivity};
use std::cmp::Ordering;
use std::sync::OnceLock;

pub(crate) struct CollatorState {
    locale: String,
    usage: &'static str,
    sensitivity: &'static str,
    ignore_punctuation: bool,
    collation: String,
    numeric: bool,
    case_first: String,
    icu: Option<Collator>,
}

static CONSTRUCTOR: NativeSpec = NativeSpec::constructor("Collator", 0, construct);
static STATICS: &[NativeSpec] = &[NativeSpec::function("supportedLocalesOf", 1, supported)];
static METHODS: &[NativeSpec] = &[NativeSpec::function("resolvedOptions", 0, resolved_options)];
static COMPARE_GETTER: NativeSpec = NativeSpec::function("compare", 0, get_compare);
static BOUND_COMPARE: NativeSpec = NativeSpec::function("", 2, bound_compare);

pub(super) fn create(cx: &mut Cx<'_>, intl: ObjRef) {
    let (_, proto) = install(
        cx,
        intl,
        &CONSTRUCTOR,
        Intrinsic::IntlCollator,
        Intrinsic::IntlCollatorPrototype,
        "Intl.Collator",
        STATICS,
        METHODS,
    );
    let key = cx.key("compare");
    cx.define_accessor(proto, key, Some(&COMPARE_GETTER), None);
}

fn supported(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    supported_locales_of(cx, &args)
}

fn collation_data(locale: &str) -> Vec<String> {
    let mut out = vec![String::new()];
    let list = feather_icu::intl::keyword_values(
        feather_icu::intl::KeywordKind::Collation,
        locale,
        false,
    )
    .unwrap_or_default();
    for c in list {
        let c = collation_to_bcp47(&c);
        if c != "standard" && c != "search" && !out.contains(&c) {
            out.push(c);
        }
    }
    out
}

/// InitializeCollator: the state for `locales` and `options`.
fn initialize(cx: &mut Cx<'_>, locales: Value, options: Value) -> JsResult<CollatorState> {
    let requested = canonicalize_locale_list(cx, locales)?;
    let options = coerce_options_to_object(cx, options)?;
    let usage = get_string_option(cx, options, "usage", &["sort", "search"], Some("sort"))?;
    let usage = if usage.as_deref() == Some("search") {
        "search"
    } else {
        "sort"
    };
    get_string_option(
        cx,
        options,
        "localeMatcher",
        &["lookup", "best fit"],
        Some("best fit"),
    )?;
    let collation = get_string_option(cx, options, "collation", &[], None)?;
    if let Some(c) = &collation
        && !is_unicode_type(c)
    {
        return Err(cx.range_error("Invalid collation"));
    }
    let numeric = get_bool_option(cx, options, "numeric", None)?;
    let case_first = get_string_option(cx, options, "caseFirst", &["upper", "lower", "false"], None)?;
    let resolved: Resolved = resolve_locale(
        cx,
        &requested,
        &["co", "kf", "kn"],
        &[
            ("co", collation),
            ("kn", numeric.map(|b| b.to_string())),
            ("kf", case_first),
        ],
        &|key, locale| match key {
            "co" => collation_data(locale),
            "kn" => vec!["false".to_string(), "true".to_string()],
            _ => vec!["false".to_string(), "lower".to_string(), "upper".to_string()],
        },
    );
    let collation = match resolved.get("co") {
        Some(c) if !c.is_empty() => c.to_string(),
        _ => "default".to_string(),
    };
    let numeric = resolved.get("kn") == Some("true");
    let case_first = resolved.get("kf").unwrap_or("false").to_string();
    let sensitivity = get_string_option(
        cx,
        options,
        "sensitivity",
        &["base", "accent", "case", "variant"],
        None,
    )?;
    let sensitivity: &'static str = match sensitivity.as_deref() {
        Some("base") => "base",
        Some("accent") => "accent",
        Some("case") => "case",
        _ => "variant",
    };
    let default_ignore = resolved.data_locale.starts_with("th");
    let ignore_punctuation =
        get_bool_option(cx, options, "ignorePunctuation", Some(default_ignore))?.unwrap_or(false);
    let mut icu_locale = resolved.data_locale.clone();
    if collation != "default" {
        icu_locale = resolved.icu_locale(&[("co", &collation)]);
    } else if usage == "search" {
        icu_locale = resolved.icu_locale(&[("co", "search")]);
    }
    let icu = Collator::new(
        &icu_locale,
        &CollatorOptions {
            usage: if usage == "search" {
                CollatorUsage::Search
            } else {
                CollatorUsage::Sort
            },
            sensitivity: match sensitivity {
                "base" => Sensitivity::Base,
                "accent" => Sensitivity::Accent,
                "case" => Sensitivity::Case,
                _ => Sensitivity::Variant,
            },
            ignore_punctuation,
            numeric,
            case_first: match case_first.as_str() {
                "upper" => CaseFirst::Upper,
                "lower" => CaseFirst::Lower,
                _ => CaseFirst::False,
            },
        },
    )
    .ok();
    Ok(CollatorState {
        locale: resolved.locale,
        usage,
        sensitivity,
        ignore_punctuation,
        collation,
        numeric,
        case_first,
        icu,
    })
}

fn construct(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let new_target = if args.is_construct() {
        args.new_target
    } else {
        Value::object(cx.intrinsic(Intrinsic::IntlCollator))
    };
    let proto = cx.prototype_from_constructor(new_target, Intrinsic::IntlCollatorPrototype)?;
    cx.root(Value::object(proto));
    let locales = args.get(cx, 0);
    let options = args.get(cx, 1);
    let state_value = initialize(cx, locales, options)?;
    Ok(Value::object(new_service(cx, proto, state_value, 1)))
}

fn this_collator(cx: &mut Cx<'_>, this: Value, method: &str) -> JsResult<ObjRef> {
    match this.as_object() {
        Some(o) if state::<CollatorState>(cx, this).is_some() => Ok(o),
        _ => Err(incompatible(cx, method)),
    }
}

fn resolved_options(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    this_collator(cx, this, "Intl.Collator.prototype.resolvedOptions")?;
    let Some(s) = state::<CollatorState>(cx, this) else {
        return Ok(Value::UNDEFINED);
    };
    let entries = [
        ("locale", OptValue::Str(s.locale.clone())),
        ("usage", OptValue::Str(s.usage.to_string())),
        ("sensitivity", OptValue::Str(s.sensitivity.to_string())),
        ("ignorePunctuation", OptValue::Bool(s.ignore_punctuation)),
        ("collation", OptValue::Str(s.collation.clone())),
        ("numeric", OptValue::Bool(s.numeric)),
        ("caseFirst", OptValue::Str(s.case_first.clone())),
    ];
    options_object(cx, &entries)
}

fn get_compare(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let object = this_collator(cx, this, "get Intl.Collator.prototype.compare")?;
    let bound = slot(cx, object, 0);
    if bound.is_object() {
        return Ok(bound);
    }
    let f = cx.native_function_with(&BOUND_COMPARE, "", &[Value::object(object)]);
    set_slot(cx, object, 0, Value::object(f));
    Ok(Value::object(f))
}

fn compare_units(icu: Option<&Collator>, a: &[u16], b: &[u16]) -> Ordering {
    match icu {
        Some(c) => c.compare_utf16(a, b),
        None => a.cmp(b),
    }
}

fn ordering_value(o: Ordering) -> Value {
    Value::int(match o {
        Ordering::Less => -1,
        Ordering::Equal => 0,
        Ordering::Greater => 1,
    })
}

fn bound_compare(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let collator = args.captured(cx, 0);
    let x = args.get(cx, 0);
    let y = args.get(cx, 1);
    let x = cx.to_string(x)?;
    cx.root(Value::string(x));
    let y = cx.to_string(y)?;
    let a = cx.string_units(x);
    let b = cx.string_units(y);
    let icu = state::<CollatorState>(cx, collator).and_then(|s| s.icu.as_ref());
    Ok(ordering_value(compare_units(icu, &a, &b)))
}

/// The collator of `localeCompare` without locales or options, made once.
fn default_collator() -> Option<&'static Collator> {
    static DEFAULT: OnceLock<Option<Collator>> = OnceLock::new();
    DEFAULT
        .get_or_init(|| Collator::new(super::default_locale(), &CollatorOptions::default()).ok())
        .as_ref()
}

/// String.prototype.localeCompare (ECMA-402 19.1.1) on two strings.
pub(crate) fn locale_compare(
    cx: &mut Cx<'_>,
    a: &[u16],
    b: &[u16],
    locales: Value,
    options: Value,
) -> JsResult<Value> {
    if locales.is_undefined() && options.is_undefined() {
        return Ok(ordering_value(compare_units(default_collator(), a, b)));
    }
    let s = initialize(cx, locales, options)?;
    if s.icu.is_none() {
        let _ = icu_error;
    }
    Ok(ordering_value(compare_units(s.icu.as_ref(), a, b)))
}
