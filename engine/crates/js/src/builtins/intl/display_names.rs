//! `Intl.DisplayNames` (ECMA-402 12).

use super::locale_id::{self, LanguageId};
use super::{
    OptValue, calendar_to_icu, canonicalize_locale_list, get_options_object, get_string_option,
    icu_error, incompatible, install, new_service, options_object, resolve_locale, state,
    supported_locales_of,
};
use crate::value::{ObjRef, Value};
use crate::vm::native::{Args, NativeSpec};
use crate::vm::{Cx, Intrinsic, JsResult};
use feather_icu::{
    DisplayNameFallback, DisplayNameKind, DisplayNameOptions, DisplayNameStyle, LanguageDisplay,
};

struct DisplayNamesState {
    locale: String,
    data_locale: String,
    style: &'static str,
    kind: &'static str,
    fallback: &'static str,
    language_display: Option<&'static str>,
}

static CONSTRUCTOR: NativeSpec = NativeSpec::constructor("DisplayNames", 2, construct);
static STATICS: &[NativeSpec] = &[NativeSpec::function("supportedLocalesOf", 1, supported)];
static METHODS: &[NativeSpec] = &[
    NativeSpec::function("of", 1, of),
    NativeSpec::function("resolvedOptions", 0, resolved_options),
];

pub(super) fn create(cx: &mut Cx<'_>, intl: ObjRef) {
    install(
        cx,
        intl,
        &CONSTRUCTOR,
        Intrinsic::IntlDisplayNames,
        Intrinsic::IntlDisplayNamesPrototype,
        "Intl.DisplayNames",
        STATICS,
        METHODS,
    );
}

fn supported(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    supported_locales_of(cx, &args)
}

fn construct(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    if !args.is_construct() {
        return Err(cx.type_error("Constructor Intl.DisplayNames requires 'new'"));
    }
    let proto = cx.prototype_from_constructor(args.new_target, Intrinsic::IntlDisplayNamesPrototype)?;
    cx.root(Value::object(proto));
    let locales = args.get(cx, 0);
    let options = args.get(cx, 1);
    let requested = canonicalize_locale_list(cx, locales)?;
    let options = get_options_object(cx, options)?;
    get_string_option(cx, options, "localeMatcher", &["lookup", "best fit"], Some("best fit"))?;
    let resolved = resolve_locale(cx, &requested, &[], &[], &|_, _| Vec::new());
    let style = get_string_option(cx, options, "style", &["narrow", "short", "long"], Some("long"))?;
    let style = match style.as_deref() {
        Some("narrow") => "narrow",
        Some("short") => "short",
        _ => "long",
    };
    let kind = get_string_option(
        cx,
        options,
        "type",
        &["language", "region", "script", "currency", "calendar", "dateTimeField"],
        None,
    )?;
    let kind = match kind.as_deref() {
        Some("language") => "language",
        Some("region") => "region",
        Some("script") => "script",
        Some("currency") => "currency",
        Some("calendar") => "calendar",
        Some("dateTimeField") => "dateTimeField",
        _ => return Err(cx.type_error("The type option is required")),
    };
    let fallback = get_string_option(cx, options, "fallback", &["code", "none"], Some("code"))?;
    let fallback = if fallback.as_deref() == Some("none") {
        "none"
    } else {
        "code"
    };
    let language_display = get_string_option(
        cx,
        options,
        "languageDisplay",
        &["dialect", "standard"],
        Some("dialect"),
    )?;
    let language_display = (kind == "language").then(|| {
        if language_display.as_deref() == Some("standard") {
            "standard"
        } else {
            "dialect"
        }
    });
    let state_value = DisplayNamesState {
        locale: resolved.locale,
        data_locale: resolved.data_locale,
        style,
        kind,
        fallback,
        language_display,
    };
    Ok(Value::object(new_service(cx, proto, state_value, 0)))
}

fn date_time_field(code: &str) -> Option<i32> {
    Some(match code {
        "era" => 0,
        "year" => 1,
        "quarter" => 2,
        "month" => 3,
        "weekOfYear" => 4,
        "weekday" => 6,
        "day" => 9,
        "dayPeriod" => 10,
        "hour" => 11,
        "minute" => 12,
        "second" => 13,
        "timeZoneName" => 15,
        _ => return None,
    })
}

fn of(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let Some(s) = state::<DisplayNamesState>(cx, this) else {
        return Err(incompatible(cx, "Intl.DisplayNames.prototype.of"));
    };
    let (kind, style, fallback, language_display, locale) = (
        s.kind,
        s.style,
        s.fallback,
        s.language_display,
        s.data_locale.clone(),
    );
    let code = args.get(cx, 0);
    let code = cx.to_rust_string(code)?;
    let invalid = |cx: &mut Cx<'_>| cx.range_error(&format!("invalid code for Intl.DisplayNames.prototype.of: {code}"));
    let options = DisplayNameOptions {
        style: match style {
            "narrow" => DisplayNameStyle::Narrow,
            "short" => DisplayNameStyle::Short,
            _ => DisplayNameStyle::Long,
        },
        fallback: DisplayNameFallback::None,
        language_display: if language_display == Some("standard") {
            LanguageDisplay::Standard
        } else {
            LanguageDisplay::Dialect
        },
    };
    let (canonical, name) = match kind {
        "language" => {
            let Some(mut id) = LanguageId::parse(&code) else {
                return Err(invalid(cx));
            };
            locale_id::canonicalize_language_id(&mut id);
            let tag = id.to_tag();
            let name =
                feather_icu::display_name_with_options(&locale, DisplayNameKind::Locale, &tag, &options);
            (tag, name)
        }
        "region" => {
            if !locale_id::is_region_subtag(&code) {
                return Err(invalid(cx));
            }
            let tag = code.to_ascii_uppercase();
            let name =
                feather_icu::display_name_with_options(&locale, DisplayNameKind::Region, &tag, &options);
            (tag, name)
        }
        "script" => {
            if !locale_id::is_script_subtag(&code) {
                return Err(invalid(cx));
            }
            let mut tag = code.to_ascii_lowercase();
            tag[..1].make_ascii_uppercase();
            let name =
                feather_icu::display_name_with_options(&locale, DisplayNameKind::Script, &tag, &options);
            (tag, name)
        }
        "currency" => {
            if code.len() != 3 || !code.bytes().all(|b| b.is_ascii_alphabetic()) {
                return Err(invalid(cx));
            }
            let tag = code.to_ascii_uppercase();
            let name = feather_icu::display_name_with_options(
                &locale,
                DisplayNameKind::Currency,
                &tag,
                &options,
            );
            (tag, name)
        }
        "calendar" => {
            if !locale_id::is_type_sequence(&code) {
                return Err(invalid(cx));
            }
            let tag = locale_id::canonicalize_uvalue("ca", &code);
            let name =
                feather_icu::display_key_value_name(&locale, "calendar", &calendar_to_icu(&tag), &options);
            (tag, name)
        }
        _ => {
            let Some(field) = date_time_field(&code) else {
                return Err(invalid(cx));
            };
            let width = match style {
                "narrow" => 2,
                "short" => 1,
                _ => 0,
            };
            let name = feather_icu::intl::field_display_name(&locale, field, width).map(Some);
            (code.clone(), name)
        }
    };
    let name = match name {
        Ok(n) => n.filter(|n| !n.is_empty()),
        Err(feather_icu::IcuError::NotFound) => None,
        Err(e) => return Err(icu_error(cx, e)),
    };
    // ICU echoes the code itself when it has no name.
    let name = name.filter(|n| *n != canonical || kind == "dateTimeField");
    match name {
        Some(n) => Ok(cx.string(&n)),
        None if fallback == "code" => Ok(cx.string(&canonical)),
        None => Ok(Value::UNDEFINED),
    }
}

fn resolved_options(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let Some(s) = state::<DisplayNamesState>(cx, this) else {
        return Err(incompatible(cx, "Intl.DisplayNames.prototype.resolvedOptions"));
    };
    let entries = [
        ("locale", OptValue::Str(s.locale.clone())),
        ("style", OptValue::Str(s.style.to_string())),
        ("type", OptValue::Str(s.kind.to_string())),
        ("fallback", OptValue::Str(s.fallback.to_string())),
        (
            "languageDisplay",
            s.language_display
                .map_or(OptValue::None, |l| OptValue::Str(l.to_string())),
        ),
    ];
    options_object(cx, &entries)
}
