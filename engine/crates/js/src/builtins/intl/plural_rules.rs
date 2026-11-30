//! `Intl.PluralRules` (ECMA-402 17).

use super::number_format::{DigitOptions, number_decimal, set_digit_options};
use super::{
    OptValue, canonicalize_locale_list, coerce_options_to_object, get_string_option, icu_error,
    incompatible, install, new_service, options_object, resolve_locale, state,
    supported_locales_of,
};
use crate::value::{ObjRef, Value};
use crate::vm::native::{Args, NativeSpec};
use crate::vm::{Cx, Intrinsic, JsResult};
use feather_icu::intl::PluralSelector;

struct PluralRulesState {
    locale: String,
    kind: &'static str,
    notation: String,
    compact_display: Option<String>,
    digits: DigitOptions,
    categories: Vec<String>,
    icu: PluralSelector,
}

static CONSTRUCTOR: NativeSpec = NativeSpec::constructor("PluralRules", 0, construct);
static STATICS: &[NativeSpec] = &[NativeSpec::function("supportedLocalesOf", 1, supported)];
static METHODS: &[NativeSpec] = &[
    NativeSpec::function("resolvedOptions", 0, resolved_options),
    NativeSpec::function("select", 1, select),
    NativeSpec::function("selectRange", 2, select_range),
];

pub(super) fn create(cx: &mut Cx<'_>, intl: ObjRef) {
    install(
        cx,
        intl,
        &CONSTRUCTOR,
        Intrinsic::IntlPluralRules,
        Intrinsic::IntlPluralRulesPrototype,
        "Intl.PluralRules",
        STATICS,
        METHODS,
    );
}

fn supported(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    supported_locales_of(cx, &args)
}

const CATEGORY_ORDER: [&str; 6] = ["zero", "one", "two", "few", "many", "other"];

fn construct(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    if !args.is_construct() {
        return Err(cx.type_error("Constructor Intl.PluralRules requires 'new'"));
    }
    let proto = cx.prototype_from_constructor(args.new_target, Intrinsic::IntlPluralRulesPrototype)?;
    cx.root(Value::object(proto));
    let locales = args.get(cx, 0);
    let options = args.get(cx, 1);
    let requested = canonicalize_locale_list(cx, locales)?;
    let options = coerce_options_to_object(cx, options)?;
    get_string_option(cx, options, "localeMatcher", &["lookup", "best fit"], Some("best fit"))?;
    let kind = get_string_option(cx, options, "type", &["cardinal", "ordinal"], Some("cardinal"))?;
    let kind = if kind.as_deref() == Some("ordinal") {
        "ordinal"
    } else {
        "cardinal"
    };
    let notation = get_string_option(
        cx,
        options,
        "notation",
        &["standard", "scientific", "engineering", "compact"],
        Some("standard"),
    )?
    .unwrap_or_default();
    let compact_display =
        get_string_option(cx, options, "compactDisplay", &["short", "long"], Some("short"))?;
    let compact_display = if notation == "compact" {
        compact_display
    } else {
        None
    };
    let digits = set_digit_options(cx, options, 0, 3, &notation)?;
    let resolved = resolve_locale(&requested, &[], &[], &|_, _| Vec::new());
    let mut stems = Vec::new();
    match notation.as_str() {
        "scientific" => stems.push("scientific".to_string()),
        "engineering" => stems.push("engineering".to_string()),
        "compact" => stems.push(
            if compact_display.as_deref() == Some("long") {
                "compact-long"
            } else {
                "compact-short"
            }
            .to_string(),
        ),
        _ => {}
    }
    digits.skeleton(&mut stems);
    let skeleton = stems.join(" ");
    let icu = match PluralSelector::new(&resolved.data_locale, kind == "ordinal", &skeleton) {
        Ok(icu) => icu,
        Err(e) => return Err(icu_error(cx, e)),
    };
    let mut categories = icu.keywords().unwrap_or_default();
    categories.sort_by_key(|c| CATEGORY_ORDER.iter().position(|o| o == c).unwrap_or(6));
    let state_value = PluralRulesState {
        locale: resolved.locale,
        kind,
        notation,
        compact_display,
        digits,
        categories,
        icu,
    };
    Ok(Value::object(new_service(cx, proto, state_value, 0)))
}

fn this_rules(cx: &mut Cx<'_>, this: Value, method: &str) -> JsResult<()> {
    if state::<PluralRulesState>(cx, this).is_some() {
        Ok(())
    } else {
        Err(incompatible(cx, method))
    }
}

fn resolved_options(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    this_rules(cx, this, "Intl.PluralRules.prototype.resolvedOptions")?;
    let (mut entries, categories) = {
        let Some(s) = state::<PluralRulesState>(cx, this) else {
            return Ok(Value::UNDEFINED);
        };
        let mut entries = vec![
            ("locale", OptValue::Str(s.locale.clone())),
            ("type", OptValue::Str(s.kind.to_string())),
            ("notation", OptValue::Str(s.notation.clone())),
            ("compactDisplay", OptValue::opt_str(&s.compact_display)),
        ];
        entries.extend(s.digits.resolved_digits());
        (entries, s.categories.clone())
    };
    let values: Vec<Value> = categories.iter().map(|c| cx.string(c)).collect();
    let array = cx.array_from(&values);
    cx.root(Value::object(array));
    entries.push(("pluralCategories", OptValue::Value(Value::object(array))));
    let Some(s) = state::<PluralRulesState>(cx, this) else {
        return Ok(Value::UNDEFINED);
    };
    entries.push((
        "roundingIncrement",
        OptValue::Num(f64::from(s.digits.rounding_increment)),
    ));
    entries.push(("roundingMode", OptValue::Str(s.digits.rounding_mode.clone())));
    entries.push(("roundingPriority", OptValue::Str(s.digits.computed_priority.clone())));
    entries.push(("trailingZeroDisplay", OptValue::Str(s.digits.trailing_zero.clone())));
    options_object(cx, &entries)
}

fn category(cx: &mut Cx<'_>, this: Value, n: f64) -> JsResult<String> {
    if !n.is_finite() {
        return Ok("other".to_string());
    }
    let result = match state::<PluralRulesState>(cx, this) {
        Some(s) => s.icu.select(&number_decimal(n)),
        None => return Err(incompatible(cx, "Intl.PluralRules.prototype.select")),
    };
    result.map_err(|e| icu_error(cx, e))
}

fn select(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    this_rules(cx, this, "Intl.PluralRules.prototype.select")?;
    let value = args.get(cx, 0);
    let n = cx.to_number(value)?;
    let c = category(cx, this, n)?;
    Ok(cx.string(&c))
}

fn select_range(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    this_rules(cx, this, "Intl.PluralRules.prototype.selectRange")?;
    let start = args.get(cx, 0);
    let end = args.get(cx, 1);
    if start.is_undefined() || end.is_undefined() {
        return Err(cx.type_error("start and end are required"));
    }
    let x = cx.to_number(start)?;
    let y = cx.to_number(end)?;
    if x.is_nan() || y.is_nan() {
        return Err(cx.range_error("Invalid number range"));
    }
    // CLDR's plural ranges mostly take the category of the end.
    let c = category(cx, this, y)?;
    Ok(cx.string(&c))
}
