//! `Intl.NumberFormat` (ECMA-402 15, with the NumberFormat v3 options),
//! `Number.prototype.toLocaleString` and `BigInt.prototype.toLocaleString`.

use super::Part;
use super::{
    OptValue, SIMPLE_UNITS, canonicalize_locale_list, coerce_options_to_object,
    default_number_option, get_number_option, get_string_option, icu_error, incompatible,
    install, is_unicode_type, new_service, numbering_data, options_object, parts_array,
    resolve_locale, set_slot, slot, state, supported_locales_of,
};
use crate::value::{ObjRef, Value};
use crate::vm::convert::Hint;
use crate::vm::native::{Args, NativeSpec};
use crate::vm::{Cx, Intrinsic, JsResult};
use feather_icu::NumberFormatter;
use feather_icu::intl::{Field, Formatted, NumberRangeFormatter};
use std::sync::OnceLock;

/// How a number is rounded ([[RoundingType]]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RoundingType {
    FractionDigits,
    SignificantDigits,
    MorePrecision,
    LessPrecision,
}

/// The digit options of SetNumberFormatDigitOptions.
#[derive(Clone, Debug)]
pub(crate) struct DigitOptions {
    pub min_int: u32,
    pub min_frac: Option<u32>,
    pub max_frac: Option<u32>,
    pub min_sig: Option<u32>,
    pub max_sig: Option<u32>,
    pub rounding_increment: u32,
    pub rounding_mode: String,
    pub rounding_type: RoundingType,
    pub computed_priority: String,
    pub trailing_zero: String,
}

/// SetNumberFormatDigitOptions (15.1.3).
pub(crate) fn set_digit_options(
    cx: &mut Cx<'_>,
    options: ObjRef,
    mnfd_default: u32,
    mut mxfd_default: u32,
    notation: &str,
) -> JsResult<DigitOptions> {
    let mnid = get_number_option(cx, options, "minimumIntegerDigits", 1.0, 21.0, Some(1.0))?
        .unwrap_or(1.0) as u32;
    let mnfd = cx.get_named(options, "minimumFractionDigits")?;
    let mxfd = cx.get_named(options, "maximumFractionDigits")?;
    let mnsd = cx.get_named(options, "minimumSignificantDigits")?;
    let mxsd = cx.get_named(options, "maximumSignificantDigits")?;
    let increment = get_number_option(cx, options, "roundingIncrement", 1.0, 5000.0, Some(1.0))?
        .unwrap_or(1.0) as u32;
    if ![1, 2, 5, 10, 20, 25, 50, 100, 200, 250, 500, 1000, 2000, 2500, 5000].contains(&increment) {
        return Err(cx.range_error("roundingIncrement value is out of range."));
    }
    let rounding_mode = get_string_option(
        cx,
        options,
        "roundingMode",
        &[
            "ceil",
            "floor",
            "expand",
            "trunc",
            "halfCeil",
            "halfFloor",
            "halfExpand",
            "halfTrunc",
            "halfEven",
        ],
        Some("halfExpand"),
    )?
    .unwrap_or_default();
    let priority = get_string_option(
        cx,
        options,
        "roundingPriority",
        &["auto", "morePrecision", "lessPrecision"],
        Some("auto"),
    )?
    .unwrap_or_default();
    let trailing_zero = get_string_option(
        cx,
        options,
        "trailingZeroDisplay",
        &["auto", "stripIfInteger"],
        Some("auto"),
    )?
    .unwrap_or_default();
    if increment != 1 {
        mxfd_default = mnfd_default;
    }
    let has_sd = !mnsd.is_undefined() || !mxsd.is_undefined();
    let has_fd = !mnfd.is_undefined() || !mxfd.is_undefined();
    let mut need_sd = true;
    let mut need_fd = true;
    if priority == "auto" {
        need_sd = has_sd;
        if need_sd || (!has_fd && notation == "compact") {
            need_fd = false;
        }
    }
    let mut out = DigitOptions {
        min_int: mnid,
        min_frac: None,
        max_frac: None,
        min_sig: None,
        max_sig: None,
        rounding_increment: increment,
        rounding_mode,
        rounding_type: RoundingType::FractionDigits,
        computed_priority: "auto".to_string(),
        trailing_zero,
    };
    if need_sd {
        if has_sd {
            let min = default_number_option(cx, mnsd, 1.0, 21.0, Some(1.0), "minimumSignificantDigits")?
                .unwrap_or(1.0);
            let max = default_number_option(cx, mxsd, min, 21.0, Some(21.0), "maximumSignificantDigits")?
                .unwrap_or(21.0);
            out.min_sig = Some(min as u32);
            out.max_sig = Some(max as u32);
        } else {
            out.min_sig = Some(1);
            out.max_sig = Some(21);
        }
    }
    if need_fd {
        if has_fd {
            let min = default_number_option(cx, mnfd, 0.0, 100.0, None, "minimumFractionDigits")?;
            let max = default_number_option(cx, mxfd, 0.0, 100.0, None, "maximumFractionDigits")?;
            let (min, max) = match (min, max) {
                (None, Some(max)) => ((mnfd_default as f64).min(max), max),
                (Some(min), None) => (min, (mxfd_default as f64).max(min)),
                (Some(min), Some(max)) => {
                    if min > max {
                        return Err(cx.range_error("maximumFractionDigits value is out of range."));
                    }
                    (min, max)
                }
                (None, None) => (mnfd_default as f64, mxfd_default as f64),
            };
            out.min_frac = Some(min as u32);
            out.max_frac = Some(max as u32);
        } else {
            out.min_frac = Some(mnfd_default);
            out.max_frac = Some(mxfd_default);
        }
    }
    if !need_sd && !need_fd {
        out.min_frac = Some(0);
        out.max_frac = Some(0);
        out.min_sig = Some(1);
        out.max_sig = Some(2);
        out.rounding_type = RoundingType::MorePrecision;
        out.computed_priority = "morePrecision".to_string();
    } else if priority == "auto" {
        out.rounding_type = if has_sd {
            RoundingType::SignificantDigits
        } else {
            RoundingType::FractionDigits
        };
    } else {
        out.rounding_type = if priority == "morePrecision" {
            RoundingType::MorePrecision
        } else {
            RoundingType::LessPrecision
        };
        out.computed_priority = priority;
    }
    if increment != 1 {
        if out.rounding_type != RoundingType::FractionDigits {
            return Err(cx.type_error("roundingIncrement requires fraction-digit rounding"));
        }
        if out.max_frac != out.min_frac {
            return Err(cx.range_error(
                "maximumFractionDigits must equal minimumFractionDigits with roundingIncrement",
            ));
        }
    }
    Ok(out)
}

impl DigitOptions {
    /// The ICU skeleton stems of these options.
    pub(crate) fn skeleton(&self, out: &mut Vec<String>) {
        if self.min_int > 1 {
            out.push(format!("integer-width/*{}", "0".repeat(self.min_int as usize)));
        }
        let frac = |min: u32, max: u32| -> String {
            if max == 0 {
                ".".to_string()
            } else {
                format!(".{}{}", "0".repeat(min as usize), "#".repeat(max.saturating_sub(min) as usize))
            }
        };
        let sig = |min: u32, max: u32| -> String {
            format!("{}{}", "@".repeat(min.max(1) as usize), "#".repeat(max.saturating_sub(min.max(1)) as usize))
        };
        let (min_f, max_f) = (self.min_frac.unwrap_or(0), self.max_frac.unwrap_or(0));
        let (min_s, max_s) = (self.min_sig.unwrap_or(1), self.max_sig.unwrap_or(21));
        let mut stem = match self.rounding_type {
            RoundingType::FractionDigits => {
                if self.rounding_increment != 1 {
                    let digits = self.rounding_increment.to_string();
                    let scale = max_f as usize;
                    let padded = if digits.len() <= scale {
                        format!("{}{}", "0".repeat(scale + 1 - digits.len()), digits)
                    } else {
                        digits
                    };
                    let (int_part, frac_part) = padded.split_at(padded.len() - scale);
                    if scale == 0 {
                        format!("precision-increment/{int_part}")
                    } else {
                        format!("precision-increment/{int_part}.{frac_part}")
                    }
                } else if max_f == 0 {
                    "precision-integer".to_string()
                } else {
                    frac(min_f, max_f)
                }
            }
            RoundingType::SignificantDigits => sig(min_s, max_s),
            RoundingType::MorePrecision => format!("{}/{}r", frac(min_f, max_f), sig(min_s, max_s)),
            RoundingType::LessPrecision => format!("{}/{}s", frac(min_f, max_f), sig(min_s, max_s)),
        };
        if self.trailing_zero == "stripIfInteger" && !stem.starts_with("precision-increment") {
            stem.push_str("/w");
        }
        out.push(stem);
        let mode = match self.rounding_mode.as_str() {
            "ceil" => "ceiling",
            "floor" => "floor",
            "expand" => "up",
            "trunc" => "down",
            "halfCeil" => "half-ceiling",
            "halfFloor" => "half-floor",
            "halfTrunc" => "half-down",
            "halfEven" => "half-even",
            _ => "half-up",
        };
        out.push(format!("rounding-mode-{mode}"));
    }

    /// The `resolvedOptions` entries of these options, in order (up to
    /// the significant digits; the rest is the caller's).
    pub(crate) fn resolved_digits(&self) -> Vec<(&'static str, OptValue)> {
        let num = |v: Option<u32>| v.map_or(OptValue::None, |n| OptValue::Num(f64::from(n)));
        vec![
            ("minimumIntegerDigits", OptValue::Num(f64::from(self.min_int))),
            ("minimumFractionDigits", num(self.min_frac)),
            ("maximumFractionDigits", num(self.max_frac)),
            ("minimumSignificantDigits", num(self.min_sig)),
            ("maximumSignificantDigits", num(self.max_sig)),
        ]
    }
}

pub(crate) struct NumberFormatState {
    locale: String,
    data_locale: String,
    numbering: String,
    style: String,
    currency: Option<String>,
    currency_display: Option<String>,
    currency_sign: Option<String>,
    unit: Option<String>,
    unit_display: Option<String>,
    digits: DigitOptions,
    use_grouping: Option<String>,
    notation: String,
    compact_display: Option<String>,
    sign_display: String,
    skeleton: String,
    icu: Option<NumberFormatter>,
    range: Option<NumberRangeFormatter>,
}

static CONSTRUCTOR: NativeSpec = NativeSpec::constructor("NumberFormat", 0, construct);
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
        Intrinsic::IntlNumberFormat,
        Intrinsic::IntlNumberFormatPrototype,
        "Intl.NumberFormat",
        STATICS,
        METHODS,
    );
    let key = cx.key("format");
    cx.define_accessor(proto, key, Some(&FORMAT_GETTER), None);
}

fn supported(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    supported_locales_of(cx, &args)
}

fn is_well_formed_unit(unit: &str) -> bool {
    if SIMPLE_UNITS.contains(&unit) {
        return true;
    }
    match unit.split_once("-per-") {
        Some((a, b)) => SIMPLE_UNITS.contains(&a) && SIMPLE_UNITS.contains(&b),
        None => false,
    }
}

/// GetBooleanOrStringNumberFormatOption for `useGrouping`.
fn get_use_grouping(cx: &mut Cx<'_>, options: ObjRef, default: &str) -> JsResult<Option<String>> {
    let value = cx.get_named(options, "useGrouping")?;
    if value.is_undefined() {
        return Ok(Some(default.to_string()));
    }
    if value.as_boolean() == Some(true) {
        return Ok(Some("always".to_string()));
    }
    if !cx.to_boolean(value) {
        return Ok(None);
    }
    let text = cx.to_rust_string(value)?;
    match text.as_str() {
        "min2" | "auto" | "always" => Ok(Some(text)),
        "true" | "false" => Ok(Some(default.to_string())),
        _ => Err(cx.range_error(&format!("Value {text} out of range for useGrouping"))),
    }
}

/// InitializeNumberFormat (15.1.2).
pub(crate) fn initialize(cx: &mut Cx<'_>, locales: Value, options: Value) -> JsResult<NumberFormatState> {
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
    // SetNumberFormatUnitOptions.
    let style = get_string_option(
        cx,
        options,
        "style",
        &["decimal", "percent", "currency", "unit"],
        Some("decimal"),
    )?
    .unwrap_or_default();
    let currency = get_string_option(cx, options, "currency", &[], None)?;
    match &currency {
        None if style == "currency" => {
            return Err(cx.type_error("Currency code is required with currency style."));
        }
        Some(c) if c.len() != 3 || !c.bytes().all(|b| b.is_ascii_alphabetic()) => {
            return Err(cx.range_error(&format!("Invalid currency code : {c}")));
        }
        _ => {}
    }
    let currency_display = get_string_option(
        cx,
        options,
        "currencyDisplay",
        &["code", "symbol", "narrowSymbol", "name"],
        Some("symbol"),
    )?;
    let currency_sign = get_string_option(
        cx,
        options,
        "currencySign",
        &["standard", "accounting"],
        Some("standard"),
    )?;
    let unit = get_string_option(cx, options, "unit", &[], None)?;
    match &unit {
        None if style == "unit" => {
            return Err(cx.type_error("Unit is required with unit style."));
        }
        Some(u) if !is_well_formed_unit(u) => {
            return Err(cx.range_error(&format!("Invalid unit argument for Intl.NumberFormat() '{u}'")));
        }
        _ => {}
    }
    let unit_display = get_string_option(
        cx,
        options,
        "unitDisplay",
        &["short", "narrow", "long"],
        Some("short"),
    )?;
    let (currency, currency_display, currency_sign) = if style == "currency" {
        (
            currency.map(|c| c.to_ascii_uppercase()),
            currency_display,
            currency_sign,
        )
    } else {
        (None, None, None)
    };
    let (unit, unit_display) = if style == "unit" {
        (unit, unit_display)
    } else {
        (None, None)
    };
    let notation = get_string_option(
        cx,
        options,
        "notation",
        &["standard", "scientific", "engineering", "compact"],
        Some("standard"),
    )?
    .unwrap_or_default();
    let (mnfd_default, mxfd_default) = if style == "currency" && notation == "standard" {
        let digits = currency
            .as_deref()
            .and_then(|c| feather_icu::intl::currency_digits(c).ok())
            .unwrap_or(2)
            .max(0) as u32;
        (digits, digits)
    } else {
        (0, if style == "percent" { 0 } else { 3 })
    };
    let digits = set_digit_options(cx, options, mnfd_default, mxfd_default, &notation)?;
    let compact_display =
        get_string_option(cx, options, "compactDisplay", &["short", "long"], Some("short"))?;
    let default_grouping = if notation == "compact" { "min2" } else { "auto" };
    let use_grouping = get_use_grouping(cx, options, default_grouping)?;
    let sign_display = get_string_option(
        cx,
        options,
        "signDisplay",
        &["auto", "never", "always", "exceptZero", "negative"],
        Some("auto"),
    )?
    .unwrap_or_default();
    let compact_display = if notation == "compact" {
        compact_display
    } else {
        None
    };
    let mut state = NumberFormatState {
        locale: resolved.locale.clone(),
        data_locale: resolved.data_locale.clone(),
        numbering,
        style,
        currency,
        currency_display,
        currency_sign,
        unit,
        unit_display,
        digits,
        use_grouping,
        notation,
        compact_display,
        sign_display,
        skeleton: String::new(),
        icu: None,
        range: None,
    };
    state.skeleton = state.make_skeleton();
    state.icu = NumberFormatter::from_skeleton(&state.data_locale, &state.skeleton).ok();
    if state.icu.is_none() {
        return Err(cx.range_error("Unsupported number format options"));
    }
    Ok(state)
}

impl NumberFormatState {
    fn make_skeleton(&self) -> String {
        let mut stems: Vec<String> = Vec::new();
        match self.notation.as_str() {
            "scientific" => stems.push("scientific".to_string()),
            "engineering" => stems.push("engineering".to_string()),
            "compact" => stems.push(
                if self.compact_display.as_deref() == Some("long") {
                    "compact-long"
                } else {
                    "compact-short"
                }
                .to_string(),
            ),
            _ => {}
        }
        match self.style.as_str() {
            "percent" => {
                stems.push("percent".to_string());
                stems.push("scale/100".to_string());
            }
            "currency" => {
                if let Some(c) = &self.currency {
                    stems.push(format!("currency/{c}"));
                }
                match self.currency_display.as_deref() {
                    Some("code") => stems.push("unit-width-iso-code".to_string()),
                    Some("narrowSymbol") => stems.push("unit-width-narrow".to_string()),
                    Some("name") => stems.push("unit-width-full-name".to_string()),
                    _ => {}
                }
            }
            "unit" => {
                if let Some(u) = &self.unit {
                    stems.push(format!("unit/{u}"));
                }
                match self.unit_display.as_deref() {
                    Some("narrow") => stems.push("unit-width-narrow".to_string()),
                    Some("long") => stems.push("unit-width-full-name".to_string()),
                    _ => stems.push("unit-width-short".to_string()),
                }
            }
            _ => {}
        }
        self.digits.skeleton(&mut stems);
        match self.use_grouping.as_deref() {
            None => stems.push("group-off".to_string()),
            Some("min2") => stems.push("group-min2".to_string()),
            Some("always") => stems.push("group-on-aligned".to_string()),
            _ => stems.push("group-auto".to_string()),
        }
        let accounting = self.currency_sign.as_deref() == Some("accounting");
        let sign = match (self.sign_display.as_str(), accounting) {
            ("never", _) => "sign-never",
            ("always", false) => "sign-always",
            ("always", true) => "sign-accounting-always",
            ("exceptZero", false) => "sign-except-zero",
            ("exceptZero", true) => "sign-accounting-except-zero",
            ("negative", false) => "sign-negative",
            ("negative", true) => "sign-accounting-negative",
            (_, true) => "sign-accounting",
            _ => "sign-auto",
        };
        stems.push(sign.to_string());
        stems.push(format!("numbering-system/{}", self.numbering));
        stems.join(" ")
    }
}

fn construct(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let new_target = if args.is_construct() {
        args.new_target
    } else {
        Value::object(cx.intrinsic(Intrinsic::IntlNumberFormat))
    };
    let proto = cx.prototype_from_constructor(new_target, Intrinsic::IntlNumberFormatPrototype)?;
    cx.root(Value::object(proto));
    let locales = args.get(cx, 0);
    let options = args.get(cx, 1);
    let state_value = initialize(cx, locales, options)?;
    let object = new_service(cx, proto, state_value, 1);
    // ChainNumberFormat (Annex B normative optional, 15.5.1): a call with
    // a `this` that inherits from %NumberFormat.prototype% gets the
    // formatter under the fallback symbol.
    if !args.is_construct() && this.is_object() {
        let ctor = Value::object(cx.intrinsic(Intrinsic::IntlNumberFormat));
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

/// %Intl%.[[FallbackSymbol]].
pub(crate) fn fallback_symbol(cx: &mut Cx<'_>) -> crate::heap::PropKey {
    let realm = cx.agent.realm as usize;
    let id = Intrinsic::IntlFallbackSymbol as usize;
    let sym = match cx.agent.realms[realm].intrinsics[id].as_symbol() {
        Some(sym) => sym,
        None => {
            let description = cx.string("IntlLegacyConstructedSymbol");
            let sym = cx.agent.heap.alloc_symbol(description);
            cx.agent.realms[realm].intrinsics[id] = Value::symbol(sym);
            sym
        }
    };
    crate::heap::PropKey::Key(crate::heap::Key::symbol(sym.index()))
}

/// UnwrapNumberFormat (15.5.2): the formatter, also through the fallback
/// symbol of an object that inherits from %NumberFormat.prototype%.
fn unwrap(cx: &mut Cx<'_>, this: Value, method: &str) -> JsResult<ObjRef> {
    if let Some(o) = this.as_object()
        && state::<NumberFormatState>(cx, this).is_some()
    {
        return Ok(o);
    }
    if this.is_object() {
        let ctor = Value::object(cx.intrinsic(Intrinsic::IntlNumberFormat));
        if cx.ordinary_has_instance(ctor, this)? {
            let symbol = fallback_symbol(cx);
            let inner = cx.get_v(this, symbol)?;
            if let Some(o) = inner.as_object()
                && state::<NumberFormatState>(cx, inner).is_some()
            {
                return Ok(o);
            }
        }
    }
    Err(incompatible(cx, method))
}

fn resolved_options(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let object = unwrap(cx, this, "Intl.NumberFormat.prototype.resolvedOptions")?;
    let Some(s) = state::<NumberFormatState>(cx, Value::object(object)) else {
        return Ok(Value::UNDEFINED);
    };
    let mut entries = vec![
        ("locale", OptValue::Str(s.locale.clone())),
        ("numberingSystem", OptValue::Str(s.numbering.clone())),
        ("style", OptValue::Str(s.style.clone())),
        ("currency", OptValue::opt_str(&s.currency)),
        ("currencyDisplay", OptValue::opt_str(&s.currency_display)),
        ("currencySign", OptValue::opt_str(&s.currency_sign)),
        ("unit", OptValue::opt_str(&s.unit)),
        ("unitDisplay", OptValue::opt_str(&s.unit_display)),
    ];
    entries.extend(s.digits.resolved_digits());
    entries.push((
        "useGrouping",
        match &s.use_grouping {
            Some(g) => OptValue::Str(g.clone()),
            None => OptValue::Bool(false),
        },
    ));
    entries.push(("notation", OptValue::Str(s.notation.clone())));
    entries.push(("compactDisplay", OptValue::opt_str(&s.compact_display)));
    entries.push(("signDisplay", OptValue::Str(s.sign_display.clone())));
    entries.push((
        "roundingIncrement",
        OptValue::Num(f64::from(s.digits.rounding_increment)),
    ));
    entries.push(("roundingMode", OptValue::Str(s.digits.rounding_mode.clone())));
    entries.push(("roundingPriority", OptValue::Str(s.digits.computed_priority.clone())));
    entries.push(("trailingZeroDisplay", OptValue::Str(s.digits.trailing_zero.clone())));
    options_object(cx, &entries)
}

fn get_format(cx: &mut Cx<'_>, this: Value, _args: Args) -> JsResult<Value> {
    let object = unwrap(cx, this, "get Intl.NumberFormat.prototype.format")?;
    let bound = slot(cx, object, 0);
    if bound.is_object() {
        return Ok(bound);
    }
    let f = cx.native_function_with(&BOUND_FORMAT, "", &[Value::object(object)]);
    set_slot(cx, object, 0, Value::object(f));
    Ok(Value::object(f))
}

/// An Intl mathematical value (ToIntlMathematicalValue).
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum MathValue {
    /// A Number, formatted the way ICU formats doubles.
    Number(f64),
    /// An exact decimal (from a BigInt or a string), ICU syntax.
    Decimal(String),
}

impl MathValue {
    pub(crate) fn is_nan(&self) -> bool {
        match self {
            MathValue::Number(n) => n.is_nan(),
            MathValue::Decimal(d) => d == "NaN",
        }
    }

    pub(crate) fn is_infinite(&self) -> bool {
        match self {
            MathValue::Number(n) => n.is_infinite(),
            MathValue::Decimal(d) => d.ends_with("Infinity"),
        }
    }

    /// The decimal ICU should see.
    pub(crate) fn decimal(&self) -> String {
        match self {
            MathValue::Number(n) => number_decimal(*n),
            MathValue::Decimal(d) => d.clone(),
        }
    }
}

/// The shortest decimal of a double, in ICU's decimal syntax.
pub(crate) fn number_decimal(n: f64) -> String {
    if n.is_nan() {
        "NaN".to_string()
    } else if n.is_infinite() {
        if n > 0.0 { "Infinity" } else { "-Infinity" }.to_string()
    } else if n == 0.0 {
        if n.is_sign_negative() { "-0" } else { "0" }.to_string()
    } else {
        format!("{n:e}")
    }
}

/// A StringNumericLiteral kept exact, or `None` (NaN).
fn string_decimal(text: &str) -> Option<String> {
    let t = text.trim_matches(|c: char| {
        c.is_whitespace() || c == '\u{feff}' || c == '\u{2028}' || c == '\u{2029}'
    });
    if t.is_empty() {
        return Some("0".to_string());
    }
    let (sign, body) = match t.as_bytes()[0] {
        b'-' => ("-", &t[1..]),
        b'+' => ("", &t[1..]),
        _ => ("", t),
    };
    if body == "Infinity" {
        return Some(format!("{sign}Infinity"));
    }
    let lower = body.to_ascii_lowercase();
    for (prefix, radix) in [("0x", 16u32), ("0o", 8), ("0b", 2)] {
        if let Some(digits) = lower.strip_prefix(prefix) {
            if !sign.is_empty() || t.starts_with('+') || digits.is_empty() {
                return None;
            }
            let big = feather_bigint::BigInt::from_radix_digits(digits, radix).ok()?;
            return Some(big.to_decimal_string());
        }
    }
    // decimal digits [. digits] [e [+-] digits]
    let bytes = body.as_bytes();
    let mut i = 0;
    let mut digits = 0;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
        digits += 1;
    }
    if i < bytes.len() && bytes[i] == b'.' {
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
            digits += 1;
        }
    }
    if digits == 0 {
        return None;
    }
    if i < bytes.len() && (bytes[i] == b'e' || bytes[i] == b'E') {
        i += 1;
        if i < bytes.len() && (bytes[i] == b'+' || bytes[i] == b'-') {
            i += 1;
        }
        let start = i;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
        if i == start {
            return None;
        }
    }
    if i != bytes.len() {
        return None;
    }
    let mut body = body.to_string();
    if body.starts_with('.') {
        body.insert(0, '0');
    }
    if body.ends_with('.') {
        body.push('0');
    }
    let body = body.replace(".e", ".0e").replace(".E", ".0E");
    Some(format!("{sign}{body}"))
}

/// ToIntlMathematicalValue.
pub(crate) fn to_math_value(cx: &mut Cx<'_>, value: Value) -> JsResult<MathValue> {
    let prim = cx.to_primitive(value, Hint::Number)?;
    if let Some(b) = prim.as_bigint() {
        return Ok(MathValue::Decimal(cx.agent.heap.bigint(b).to_decimal_string()));
    }
    if prim.is_string() {
        let text = cx.to_rust_string(prim)?;
        return Ok(match string_decimal(&text) {
            Some(d) => MathValue::Decimal(d),
            None => MathValue::Number(f64::NAN),
        });
    }
    Ok(MathValue::Number(cx.to_number(prim)?))
}

fn format_raw(s: &NumberFormatState, x: &MathValue) -> Result<Formatted, feather_icu::IcuError> {
    let Some(icu) = &s.icu else {
        return Err(feather_icu::IcuError::Unavailable);
    };
    match x {
        MathValue::Number(n) => icu.format_f64_raw(*n),
        MathValue::Decimal(d) => icu.format_decimal_raw(d),
    }
}

/// The ECMA-402 type of a number field (UNumberFormatFields).
fn field_type(field: i32, text: &[u16], x_nan: bool, x_inf: bool) -> &'static str {
    match field {
        0 => {
            if x_nan {
                "nan"
            } else if x_inf {
                "infinity"
            } else {
                "integer"
            }
        }
        1 => "fraction",
        2 => "decimal",
        3 => "exponentSeparator",
        4 => {
            if text.contains(&u16::from(b'-')) || text.contains(&0x2212) {
                "exponentMinusSign"
            } else {
                "exponentInteger"
            }
        }
        5 => "exponentInteger",
        6 => "group",
        7 => "currency",
        8 | 9 => "percentSign",
        10 => {
            if text.contains(&u16::from(b'+')) {
                "plusSign"
            } else {
                "minusSign"
            }
        }
        11 => "unit",
        12 => "compact",
        13 => "approximatelySign",
        _ => "literal",
    }
}

/// Splits formatted number text into ECMA-402 parts; with `spans`, the
/// source of each (`startRange`, `endRange`, `shared`).
pub(crate) fn number_parts(
    f: &Formatted,
    nan: bool,
    inf: bool,
    spans: bool,
) -> Vec<(String, Vec<u16>, Option<&'static str>)> {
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
        let mut best: Option<&Field> = None;
        for field in &f.fields {
            if field.category != 2 || field.start > s || field.end < e {
                continue;
            }
            let better = match best {
                None => true,
                Some(b) => {
                    let (bw, w) = (b.end - b.start, field.end - field.start);
                    w < bw || (w == bw && b.field == 0 && field.field != 0)
                }
            };
            if better {
                best = Some(field);
            }
        }
        let mut kind = match best {
            Some(field) => field_type(field.field, piece, nan, inf),
            None => "literal",
        };
        if kind == "literal" && best.is_none() {
            let text = String::from_utf16_lossy(piece);
            if nan && text.contains("NaN") {
                kind = "nan";
            } else if inf && text.contains('∞') {
                kind = "infinity";
            }
        }
        let source = if spans {
            let span = f
                .fields
                .iter()
                .find(|field| field.category == 0x1002 && field.start <= s && field.end >= e);
            Some(match span.map(|sp| sp.field) {
                Some(0) => "startRange",
                Some(1) => "endRange",
                _ => "shared",
            })
        } else {
            None
        };
        // Literal text next to a literal of the same source is one part.
        if kind == "literal"
            && let Some(last) = out.last_mut()
            && last.0 == "literal"
            && last.2 == source
        {
            last.1.extend_from_slice(piece);
            continue;
        }
        out.push((kind.to_string(), piece.to_vec(), source));
    }
    out
}

fn format_value(cx: &mut Cx<'_>, object: ObjRef, value: Value) -> JsResult<Vec<u16>> {
    cx.root(Value::object(object));
    let x = to_math_value(cx, value)?;
    let result = match state::<NumberFormatState>(cx, Value::object(object)) {
        Some(s) => format_raw(s, &x),
        None => return Err(incompatible(cx, "Intl.NumberFormat.prototype.format")),
    };
    match result {
        Ok(f) => Ok(f.text),
        Err(e) => Err(icu_error(cx, e)),
    }
}

fn bound_format(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let object = args.captured(cx, 0);
    let Some(object) = object.as_object() else {
        return Ok(Value::UNDEFINED);
    };
    let value = args.get(cx, 0);
    let text = format_value(cx, object, value)?;
    Ok(cx.string_from_units(&text))
}

fn format_to_parts(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let object = unwrap(cx, this, "Intl.NumberFormat.prototype.formatToParts")?;
    let value = args.get(cx, 0);
    let x = to_math_value(cx, value)?;
    let result = match state::<NumberFormatState>(cx, Value::object(object)) {
        Some(s) => format_raw(s, &x),
        None => return Err(incompatible(cx, "Intl.NumberFormat.prototype.formatToParts")),
    };
    let f = result.map_err(|e| icu_error(cx, e))?;
    let unit_style = is_unit_style(cx, object);
    let parts: Vec<Part> =
        number_parts(&f, x.is_nan(), x.is_infinite(), false)
            .into_iter()
            .map(|(k, v, _)| (unit_kind(k, unit_style), v, Vec::new()))
            .collect();
    parts_array(cx, &parts)
}

fn is_unit_style(cx: &Cx<'_>, object: ObjRef) -> bool {
    state::<NumberFormatState>(cx, Value::object(object)).is_some_and(|s| s.style == "unit")
}

/// With the unit style, the percent sign is the unit.
fn unit_kind(kind: String, unit_style: bool) -> String {
    if unit_style && kind == "percentSign" {
        "unit".to_string()
    } else {
        kind
    }
}

fn range_values(cx: &mut Cx<'_>, args: &Args) -> JsResult<(MathValue, MathValue)> {
    let start = args.get(cx, 0);
    let end = args.get(cx, 1);
    if start.is_undefined() || end.is_undefined() {
        return Err(cx.type_error("start and end are required"));
    }
    let x = to_math_value(cx, start)?;
    let y = to_math_value(cx, end)?;
    if x.is_nan() || y.is_nan() {
        return Err(cx.range_error("Invalid number range"));
    }
    Ok((x, y))
}

fn format_range_raw(cx: &mut Cx<'_>, object: ObjRef, x: &MathValue, y: &MathValue) -> JsResult<Formatted> {
    let value = Value::object(object);
    let needs_range = state::<NumberFormatState>(cx, value).is_some_and(|s| s.range.is_none());
    if needs_range {
        let made = state::<NumberFormatState>(cx, value)
            .and_then(|s| NumberRangeFormatter::new(&s.data_locale, &s.skeleton).ok());
        if let Some(s) = super::state_mut::<NumberFormatState>(cx, value) {
            s.range = made;
        }
    }
    let result = match state::<NumberFormatState>(cx, value).and_then(|s| s.range.as_ref()) {
        Some(r) => r.format(&x.decimal(), &y.decimal()),
        None => Err(feather_icu::IcuError::Unavailable),
    };
    result.map_err(|e| icu_error(cx, e))
}

fn format_range(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let object = unwrap(cx, this, "Intl.NumberFormat.prototype.formatRange")?;
    let (x, y) = range_values(cx, &args)?;
    let f = format_range_raw(cx, object, &x, &y)?;
    Ok(cx.string_from_units(&f.text))
}

fn format_range_to_parts(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let object = unwrap(cx, this, "Intl.NumberFormat.prototype.formatRangeToParts")?;
    let (x, y) = range_values(cx, &args)?;
    let f = format_range_raw(cx, object, &x, &y)?;
    let raw = number_parts(&f, false, x.is_infinite() || y.is_infinite(), true);
    let unit_style = is_unit_style(cx, object);
    let mut parts = Vec::new();
    for (kind, value, source) in raw {
        let kind = unit_kind(kind, unit_style);
        let source = cx.string(source.unwrap_or("shared"));
        parts.push((kind, value, vec![("source", source)]));
    }
    parts_array(cx, &parts)
}

/// The formatter of `toLocaleString` without locales or options.
fn default_formatter() -> Option<&'static NumberFormatter> {
    static DEFAULT: OnceLock<Option<NumberFormatter>> = OnceLock::new();
    DEFAULT
        .get_or_init(|| {
            NumberFormatter::from_skeleton(
                super::default_locale(),
                ".### rounding-mode-half-up group-auto sign-auto",
            )
            .ok()
        })
        .as_ref()
}

/// Number.prototype.toLocaleString and BigInt.prototype.toLocaleString
/// (ECMA-402 20.1.1, 20.2.1) for `x` (a Number or a BigInt).
pub(crate) fn to_locale_string(
    cx: &mut Cx<'_>,
    x: Value,
    locales: Value,
    options: Value,
) -> JsResult<Value> {
    if locales.is_undefined() && options.is_undefined() {
        let mv = if let Some(b) = x.as_bigint() {
            MathValue::Decimal(cx.agent.heap.bigint(b).to_decimal_string())
        } else {
            MathValue::Number(x.as_number().unwrap_or(f64::NAN))
        };
        if let Some(f) = default_formatter() {
            let r = match &mv {
                MathValue::Number(n) => f.format_f64_raw(*n),
                MathValue::Decimal(d) => f.format_decimal_raw(d),
            };
            if let Ok(r) = r {
                return Ok(cx.string_from_units(&r.text));
            }
        }
    }
    let s = initialize(cx, locales, options)?;
    let mv = if let Some(b) = x.as_bigint() {
        MathValue::Decimal(cx.agent.heap.bigint(b).to_decimal_string())
    } else {
        MathValue::Number(x.as_number().unwrap_or(f64::NAN))
    };
    match format_raw(&s, &mv) {
        Ok(f) => Ok(cx.string_from_units(&f.text)),
        Err(e) => Err(icu_error(cx, e)),
    }
}
