//! `Intl.ListFormat` (ECMA-402 13).

use super::Part;
use super::{
    OptValue, canonicalize_locale_list, get_options_object, get_string_option, icu_error,
    incompatible, install, new_service, options_object, parts_array, resolve_locale, state,
    supported_locales_of,
};
use crate::value::{ObjRef, Value};
use crate::vm::native::{Args, NativeSpec};
use crate::vm::{Cx, Intrinsic, JsResult, Thrown};
use feather_icu::{ListFormatter, ListStyle, ListType};

struct ListFormatState {
    locale: String,
    kind: &'static str,
    style: &'static str,
    icu: ListFormatter,
}

static CONSTRUCTOR: NativeSpec = NativeSpec::constructor("ListFormat", 0, construct);
static STATICS: &[NativeSpec] = &[NativeSpec::function("supportedLocalesOf", 1, supported)];
static METHODS: &[NativeSpec] = &[
    NativeSpec::function("format", 1, format),
    NativeSpec::function("formatToParts", 1, format_to_parts),
    NativeSpec::function("resolvedOptions", 0, resolved_options),
];

pub(super) fn create(cx: &mut Cx<'_>, intl: ObjRef) {
    install(
        cx,
        intl,
        &CONSTRUCTOR,
        Intrinsic::IntlListFormat,
        Intrinsic::IntlListFormatPrototype,
        "Intl.ListFormat",
        STATICS,
        METHODS,
    );
}

fn supported(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    supported_locales_of(cx, &args)
}

fn construct(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    if !args.is_construct() {
        return Err(cx.type_error("Constructor Intl.ListFormat requires 'new'"));
    }
    let proto = cx.prototype_from_constructor(args.new_target, Intrinsic::IntlListFormatPrototype)?;
    cx.root(Value::object(proto));
    let locales = args.get(cx, 0);
    let options = args.get(cx, 1);
    let requested = canonicalize_locale_list(cx, locales)?;
    let options = get_options_object(cx, options)?;
    get_string_option(cx, options, "localeMatcher", &["lookup", "best fit"], Some("best fit"))?;
    let resolved = resolve_locale(cx, &requested, &[], &[], &|_, _| Vec::new());
    let kind = get_string_option(
        cx,
        options,
        "type",
        &["conjunction", "disjunction", "unit"],
        Some("conjunction"),
    )?;
    let (kind, icu_kind) = match kind.as_deref() {
        Some("disjunction") => ("disjunction", ListType::Disjunction),
        Some("unit") => ("unit", ListType::Unit),
        _ => ("conjunction", ListType::Conjunction),
    };
    let style = get_string_option(cx, options, "style", &["long", "short", "narrow"], Some("long"))?;
    let (style, icu_style) = match style.as_deref() {
        Some("short") => ("short", ListStyle::Short),
        Some("narrow") => ("narrow", ListStyle::Narrow),
        _ => ("long", ListStyle::Long),
    };
    let icu = match ListFormatter::new(&resolved.data_locale, icu_kind, icu_style) {
        Ok(icu) => icu,
        Err(e) => return Err(icu_error(cx, e)),
    };
    let state_value = ListFormatState {
        locale: resolved.locale,
        kind,
        style,
        icu,
    };
    Ok(Value::object(new_service(cx, proto, state_value, 0)))
}

fn check(cx: &mut Cx<'_>, this: Value, method: &str) -> JsResult<()> {
    if state::<ListFormatState>(cx, this).is_some() {
        Ok(())
    } else {
        Err(incompatible(cx, method))
    }
}

/// StringListFromIterable (13.5.3).
pub(super) fn string_list_from_iterable(cx: &mut Cx<'_>, iterable: Value) -> JsResult<Vec<String>> {
    let mut list = Vec::new();
    if iterable.is_undefined() {
        return Ok(list);
    }
    let record = cx.get_iterator(iterable)?;
    cx.root(record);
    loop {
        cx.tick()?;
        let Some(next) = cx.iterator_step(record)? else {
            break;
        };
        if !next.is_string() {
            let error = cx.type_error("Iterable yielded a value that is not a string");
            return Err(close_iterator(cx, record, error));
        }
        let text = cx.to_rust_string(next)?;
        list.push(text);
    }
    Ok(list)
}

fn close_iterator(cx: &mut Cx<'_>, record: Value, error: Thrown) -> Thrown {
    if error != Thrown::Exception {
        return error;
    }
    let pending = cx.take_exception();
    cx.root(pending);
    match cx.iterator_close(record, true) {
        Ok(()) => cx.throw(pending),
        Err(stopped) => stopped,
    }
}

fn format(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    check(cx, this, "Intl.ListFormat.prototype.format")?;
    let list = args.get(cx, 0);
    let items = string_list_from_iterable(cx, list)?;
    let result = match state::<ListFormatState>(cx, this) {
        Some(s) => s.icu.format(&items),
        None => return Err(incompatible(cx, "Intl.ListFormat.prototype.format")),
    };
    match result {
        Ok(text) => Ok(cx.string(&text)),
        Err(e) => Err(icu_error(cx, e)),
    }
}

fn format_to_parts(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    check(cx, this, "Intl.ListFormat.prototype.formatToParts")?;
    let list = args.get(cx, 0);
    let items = string_list_from_iterable(cx, list)?;
    let result = match state::<ListFormatState>(cx, this) {
        Some(s) => s.icu.format_to_parts(&items),
        None => return Err(incompatible(cx, "Intl.ListFormat.prototype.formatToParts")),
    };
    let formatted = result.map_err(|e| icu_error(cx, e))?;
    let parts: Vec<Part> = formatted
        .parts
        .iter()
        .map(|p| (p.kind.as_str().to_string(), p.value.encode_utf16().collect(), Vec::new()))
        .collect();
    parts_array(cx, &parts)
}

fn resolved_options(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    check(cx, this, "Intl.ListFormat.prototype.resolvedOptions")?;
    let Some(s) = state::<ListFormatState>(cx, this) else {
        return Ok(Value::UNDEFINED);
    };
    let entries = [
        ("locale", OptValue::Str(s.locale.clone())),
        ("type", OptValue::Str(s.kind.to_string())),
        ("style", OptValue::Str(s.style.to_string())),
    ];
    options_object(cx, &entries)
}
