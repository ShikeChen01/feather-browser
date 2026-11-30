//! ECMA-402 formatting, collation, plural rules, and text segmentation
//! primitives backed by Windows `System32\icu.dll`.
//!
//! Includes:
//! - [`Collator`] (`Intl.Collator`, `ucol_*`)
//! - [`NumberFormatter`] (`Intl.NumberFormat`, `unumf_*`)
//! - [`PluralRules`] (`Intl.PluralRules`, `uplrules_*`)
//! - [`ListFormatter`] (`Intl.ListFormat`, `ulistfmt_*`)
//! - [`DateTimeFormatter`] (`Intl.DateTimeFormat`, `udatpg_*` + `udat_*`)
//! - [`RelativeTimeFormatter`] (`Intl.RelativeTimeFormat`, `ureldatefmt_*`)
//! - [`Segmenter`] (`Intl.Segmenter`, `ubrk_*`)

use std::cmp::Ordering;
use std::ffi::c_void;
use std::fmt;

use crate::IcuError;
use crate::ffi::{self, PartsBufGuard, RawFieldPart, SegmentBufGuard, U16BufGuard};

const MAX_SKELETON_UNITS: usize = 4096;
const MAX_TZ_ID_UNITS: usize = 256;
const MAX_LIST_ITEMS: usize = 65_536;

// ===========================================================================
// Collator (Intl.Collator)
// ===========================================================================

/// Usage mode for [`Collator`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CollatorUsage {
    #[default]
    Sort,
    Search,
}

/// Difference sensitivity for [`Collator`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Sensitivity {
    /// Only strings differing in base letters compare unequal (`a != b`, `a == á`, `a == A`).
    Base,
    /// Base letters or accents differ (`a != b`, `a != á`, `a == A`).
    Accent,
    /// Base letters or case differ (`a != b`, `a == á`, `a != A`).
    Case,
    /// Base letters, accents, or case differ (`a != b`, `a != á`, `a != A`).
    #[default]
    Variant,
}

/// Whether upper or lower case sorts first in [`Collator`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CaseFirst {
    #[default]
    False,
    Upper,
    Lower,
}

/// Configuration for [`Collator`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CollatorOptions {
    pub usage: CollatorUsage,
    pub sensitivity: Sensitivity,
    pub ignore_punctuation: bool,
    pub numeric: bool,
    pub case_first: CaseFirst,
}

/// Locale-sensitive string comparator (`ucol_*`).
///
/// Configured once at construction and never mutated afterwards, so it is
/// safely `Send + Sync`.
pub struct Collator {
    handle: *mut c_void,
}

// SAFETY: `UCollator` is immutable after construction; `ucol_strcoll` /
// `ucol_strcollUTF8` take `const UCollator*` and are thread-safe in ICU 72.
unsafe impl Send for Collator {}
unsafe impl Sync for Collator {}

impl fmt::Debug for Collator {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Collator").finish_non_exhaustive()
    }
}

impl Drop for Collator {
    fn drop(&mut self) {
        // SAFETY: `self.handle` came from `feather_icu_collator_open` and is closed once.
        unsafe { ffi::feather_icu_collator_close(self.handle) };
    }
}

impl Collator {
    /// Opens a locale-aware collator with the given [`CollatorOptions`].
    pub fn new(locale: &str, options: &CollatorOptions) -> Result<Self, IcuError> {
        let usage = match options.usage {
            CollatorUsage::Sort => ffi::COLL_USAGE_SORT,
            CollatorUsage::Search => ffi::COLL_USAGE_SEARCH,
        };
        let sensitivity = match options.sensitivity {
            Sensitivity::Base => ffi::COLL_SENS_BASE,
            Sensitivity::Accent => ffi::COLL_SENS_ACCENT,
            Sensitivity::Case => ffi::COLL_SENS_CASE,
            Sensitivity::Variant => ffi::COLL_SENS_VARIANT,
        };
        let case_first = match options.case_first {
            CaseFirst::False => ffi::COLL_CASE_FALSE,
            CaseFirst::Upper => ffi::COLL_CASE_UPPER,
            CaseFirst::Lower => ffi::COLL_CASE_LOWER,
        };
        let mut handle: *mut c_void = std::ptr::null_mut();
        // SAFETY: `locale` and `&mut handle` are valid for the duration of the call.
        ffi::check_status(unsafe {
            ffi::feather_icu_collator_open(
                ffi::bytes_ptr(locale),
                locale.len(),
                usage,
                sensitivity,
                i32::from(options.ignore_punctuation),
                i32::from(options.numeric),
                case_first,
                &mut handle,
            )
        })?;
        if handle.is_null() {
            return Err(IcuError::Internal);
        }
        Ok(Self { handle })
    }

    /// Compares two UTF-8 strings according to this collator's locale and options.
    ///
    /// Never panics; falls back to code-point order only if an input exceeds
    /// the 16 MiB FFI cap.
    #[must_use]
    pub fn compare(&self, a: &str, b: &str) -> Ordering {
        self.try_compare(a, b).unwrap_or_else(|_| a.cmp(b))
    }

    /// Fallible UTF-8 collation comparison (`ucol_strcollUTF8`).
    pub fn try_compare(&self, a: &str, b: &str) -> Result<Ordering, IcuError> {
        let mut cmp: i32 = 0;
        // SAFETY: `self.handle` is live; `a` and `b` pointers are valid for their lengths.
        ffi::check_status(unsafe {
            ffi::feather_icu_collator_compare_utf8(
                self.handle,
                ffi::bytes_ptr(a),
                a.len(),
                ffi::bytes_ptr(b),
                b.len(),
                &mut cmp,
            )
        })?;
        Ok(cmp.cmp(&0))
    }

    /// Compares two UTF-16 code unit slices (including lone surrogates, for
    /// JavaScript strings).
    pub fn try_compare_utf16(&self, a: &[u16], b: &[u16]) -> Result<Ordering, IcuError> {
        let mut cmp: i32 = 0;
        // SAFETY: `self.handle` is live; `a` and `b` slices are valid for their lengths.
        ffi::check_status(unsafe {
            ffi::feather_icu_collator_compare_utf16(
                self.handle,
                ffi::u16_ptr(a),
                a.len(),
                ffi::u16_ptr(b),
                b.len(),
                &mut cmp,
            )
        })?;
        Ok(cmp.cmp(&0))
    }

    /// Infallible UTF-16 comparison matching [`Self::compare`].
    #[must_use]
    pub fn compare_utf16(&self, a: &[u16], b: &[u16]) -> Ordering {
        self.try_compare_utf16(a, b).unwrap_or_else(|_| a.cmp(b))
    }
}

// ===========================================================================
// NumberFormatter (Intl.NumberFormat)
// ===========================================================================

/// Currency symbol/code presentation style.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CurrencyDisplay {
    #[default]
    Symbol,
    NarrowSymbol,
    Code,
    Name,
}

/// Currency negative sign style.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CurrencySign {
    #[default]
    Standard,
    Accounting,
}

/// Measurement unit display length.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum UnitDisplay {
    #[default]
    Short,
    Narrow,
    Long,
}

/// Primary formatting style for [`NumberFormatter`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum NumberStyle {
    #[default]
    Decimal,
    Percent,
    Currency {
        code: String,
        display: CurrencyDisplay,
        sign: CurrencySign,
    },
    Unit {
        /// ICU unit identifier in `"<type>-<subtype>"` form (e.g. `"length-kilometer"`).
        unit: String,
        display: UnitDisplay,
    },
}

/// Compact notation length.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CompactDisplay {
    #[default]
    Short,
    Long,
}

/// Numeric notation style.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Notation {
    #[default]
    Standard,
    Scientific,
    Engineering,
    Compact(CompactDisplay),
}

/// Sign display rule.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SignDisplay {
    #[default]
    Auto,
    Always,
    ExceptZero,
    Never,
    Negative,
}

/// Grouping separator rule.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum UseGrouping {
    #[default]
    Auto,
    Always,
    Min2,
    False,
}

/// Structured configuration for [`NumberFormatter`] (mirrors ECMA-402
/// `Intl.NumberFormat` options).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NumberFormatOptions {
    pub style: NumberStyle,
    pub notation: Notation,
    pub sign_display: SignDisplay,
    pub use_grouping: UseGrouping,
    pub minimum_integer_digits: Option<u8>,
    pub minimum_fraction_digits: Option<u8>,
    pub maximum_fraction_digits: Option<u8>,
    pub minimum_significant_digits: Option<u8>,
    pub maximum_significant_digits: Option<u8>,
}

impl NumberFormatOptions {
    /// Compiles these options into an ICU number skeleton string.
    pub fn to_skeleton(&self) -> Result<String, IcuError> {
        let mut tokens: Vec<String> = Vec::new();
        let mut accounting = false;

        match &self.style {
            NumberStyle::Decimal => {}
            NumberStyle::Percent => {
                // ECMA-402 percent multiplies input by 100 (`0.5` -> `"50%"`).
                tokens.push("percent".to_string());
                tokens.push("scale/100".to_string());
            }
            NumberStyle::Currency {
                code,
                display,
                sign,
            } => {
                if code.len() != 3 || !code.bytes().all(|b| b.is_ascii_alphabetic()) {
                    return Err(IcuError::InvalidArgument);
                }
                tokens.push(format!("currency/{}", code.to_ascii_uppercase()));
                match display {
                    CurrencyDisplay::Symbol => {}
                    CurrencyDisplay::NarrowSymbol => tokens.push("unit-width-narrow".to_string()),
                    CurrencyDisplay::Code => tokens.push("unit-width-iso-code".to_string()),
                    CurrencyDisplay::Name => tokens.push("unit-width-full-name".to_string()),
                }
                accounting = *sign == CurrencySign::Accounting;
            }
            NumberStyle::Unit { unit, display } => {
                if unit.is_empty()
                    || unit.len() > 64
                    || !unit
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-')
                {
                    return Err(IcuError::InvalidArgument);
                }
                tokens.push(format!("measure-unit/{unit}"));
                match display {
                    UnitDisplay::Short => tokens.push("unit-width-short".to_string()),
                    UnitDisplay::Narrow => tokens.push("unit-width-narrow".to_string()),
                    UnitDisplay::Long => tokens.push("unit-width-full-name".to_string()),
                }
            }
        }

        match self.notation {
            Notation::Standard => {}
            Notation::Scientific => tokens.push("scientific".to_string()),
            Notation::Engineering => tokens.push("engineering".to_string()),
            Notation::Compact(CompactDisplay::Short) => tokens.push("compact-short".to_string()),
            Notation::Compact(CompactDisplay::Long) => tokens.push("compact-long".to_string()),
        }

        match (accounting, self.sign_display) {
            (false, SignDisplay::Auto) => {}
            (false, SignDisplay::Always) => tokens.push("sign-always".to_string()),
            (false, SignDisplay::ExceptZero) => tokens.push("sign-except-zero".to_string()),
            (false, SignDisplay::Never) => tokens.push("sign-never".to_string()),
            (false, SignDisplay::Negative) => tokens.push("sign-negative".to_string()),
            (true, SignDisplay::Auto) => tokens.push("sign-accounting".to_string()),
            (true, SignDisplay::Always) => tokens.push("sign-accounting-always".to_string()),
            (true, SignDisplay::ExceptZero) => {
                tokens.push("sign-accounting-except-zero".to_string());
            }
            (true, SignDisplay::Never) => tokens.push("sign-never".to_string()),
            (true, SignDisplay::Negative) => tokens.push("sign-accounting-negative".to_string()),
        }

        match self.use_grouping {
            UseGrouping::Auto => {}
            UseGrouping::Always => tokens.push("group-on-aligned".to_string()),
            UseGrouping::Min2 => tokens.push("group-min2".to_string()),
            UseGrouping::False => tokens.push("group-off".to_string()),
        }

        if let Some(min_int) = self.minimum_integer_digits {
            if min_int == 0 || min_int > 21 {
                return Err(IcuError::InvalidArgument);
            }
            let mut tok = String::from("integer-width/+");
            for _ in 0..min_int {
                tok.push('0');
            }
            tokens.push(tok);
        }

        if self.minimum_significant_digits.is_some() || self.maximum_significant_digits.is_some() {
            let min_sig = self.minimum_significant_digits.unwrap_or(1);
            let max_sig = self.maximum_significant_digits.unwrap_or(21);
            if min_sig == 0 || max_sig == 0 || min_sig > max_sig || max_sig > 21 {
                return Err(IcuError::InvalidArgument);
            }
            let mut tok = String::new();
            for _ in 0..min_sig {
                tok.push('@');
            }
            for _ in min_sig..max_sig {
                tok.push('#');
            }
            tokens.push(tok);
        } else if self.minimum_fraction_digits.is_some() || self.maximum_fraction_digits.is_some() {
            let min_f = self.minimum_fraction_digits.unwrap_or(0);
            let max_f = self.maximum_fraction_digits.unwrap_or_else(|| min_f.max(3));
            if min_f > max_f || max_f > 100 {
                return Err(IcuError::InvalidArgument);
            }
            if min_f == 0 && max_f == 0 {
                tokens.push("precision-integer".to_string());
            } else {
                let mut tok = String::from(".");
                for _ in 0..min_f {
                    tok.push('0');
                }
                for _ in min_f..max_f {
                    tok.push('#');
                }
                tokens.push(tok);
            }
        }

        Ok(tokens.join(" "))
    }
}

/// Part kind emitted by [`NumberFormatter::format_f64_to_parts`] (matches
/// ECMA-402 `Intl.NumberFormat.prototype.formatToParts` types).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NumberPartKind {
    Integer,
    Fraction,
    Decimal,
    Group,
    Currency,
    PercentSign,
    PlusSign,
    MinusSign,
    Compact,
    ExponentSeparator,
    ExponentMinusSign,
    ExponentPlusSign,
    ExponentInteger,
    Unit,
    Nan,
    Infinity,
    Literal,
}

impl NumberPartKind {
    /// ECMA-402 `formatToParts` type string.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Integer => "integer",
            Self::Fraction => "fraction",
            Self::Decimal => "decimal",
            Self::Group => "group",
            Self::Currency => "currency",
            Self::PercentSign => "percentSign",
            Self::PlusSign => "plusSign",
            Self::MinusSign => "minusSign",
            Self::Compact => "compact",
            Self::ExponentSeparator => "exponentSeparator",
            Self::ExponentMinusSign => "exponentMinusSign",
            Self::ExponentPlusSign => "exponentPlusSign",
            Self::ExponentInteger => "exponentInteger",
            Self::Unit => "unit",
            Self::Nan => "nan",
            Self::Infinity => "infinity",
            Self::Literal => "literal",
        }
    }
}

/// One typed part of a formatted number.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NumberPart {
    pub kind: NumberPartKind,
    pub value: String,
}

/// Formatted number text together with ECMA-402 `formatToParts` segments.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FormattedNumber {
    pub text: String,
    pub parts: Vec<NumberPart>,
}

/// Immutable, thread-safe ICU number formatter (`unumf_*`).
pub struct NumberFormatter {
    pub(crate) handle: *mut c_void,
}

// SAFETY: `UNumberFormatter` is explicitly immutable and thread-safe in ICU 60+;
// each format call allocates its own stack-scoped `UFormattedNumber`.
unsafe impl Send for NumberFormatter {}
unsafe impl Sync for NumberFormatter {}

impl fmt::Debug for NumberFormatter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NumberFormatter").finish_non_exhaustive()
    }
}

impl Drop for NumberFormatter {
    fn drop(&mut self) {
        // SAFETY: `self.handle` came from `feather_icu_numfmt_open` and is closed once.
        unsafe { ffi::feather_icu_numfmt_close(self.handle) };
    }
}

impl NumberFormatter {
    /// Opens a number formatter from structured [`NumberFormatOptions`].
    pub fn new(locale: &str, options: &NumberFormatOptions) -> Result<Self, IcuError> {
        let skeleton = options.to_skeleton()?;
        Self::from_skeleton(locale, &skeleton)
    }

    /// Opens a number formatter directly from an ICU number skeleton string
    /// (e.g. `"currency/USD .00"`, `"compact-short"`, `"percent scale/100"`).
    pub fn from_skeleton(locale: &str, skeleton: &str) -> Result<Self, IcuError> {
        if skeleton.contains('\0') {
            return Err(IcuError::InvalidArgument);
        }
        let skel_u16 = ffi::encode_utf16_bounded(skeleton, MAX_SKELETON_UNITS)?;
        let mut handle: *mut c_void = std::ptr::null_mut();
        // SAFETY: `locale`, `skel_u16`, and `&mut handle` live for the duration of the call.
        ffi::check_status(unsafe {
            ffi::feather_icu_numfmt_open(
                ffi::bytes_ptr(locale),
                locale.len(),
                ffi::u16_ptr(&skel_u16),
                skel_u16.len(),
                &mut handle,
            )
        })?;
        if handle.is_null() {
            return Err(IcuError::Internal);
        }
        Ok(Self { handle })
    }

    /// Formats an `f64` value.
    pub fn format_f64(&self, value: f64) -> Result<String, IcuError> {
        let mut text = U16BufGuard::new();
        // SAFETY: `self.handle` is live; `text.0` is a valid output struct.
        ffi::check_status(unsafe {
            ffi::feather_icu_numfmt_format_double(
                self.handle,
                value,
                &mut text.0,
                std::ptr::null_mut(),
            )
        })?;
        Ok(text.to_string_lossy())
    }

    /// Formats an `f64` value and extracts ECMA-402 `formatToParts` segments.
    pub fn format_f64_to_parts(&self, value: f64) -> Result<FormattedNumber, IcuError> {
        let mut text = U16BufGuard::new();
        let mut parts = PartsBufGuard::new();
        // SAFETY: `self.handle` is live; output structs are valid.
        ffi::check_status(unsafe {
            ffi::feather_icu_numfmt_format_double(self.handle, value, &mut text.0, &mut parts.0)
        })?;
        let units = text.as_slice();
        let resolved = build_number_parts(
            units,
            parts.as_slice(),
            value.is_sign_negative(),
            value.is_nan(),
            value.is_infinite(),
        )?;
        Ok(FormattedNumber {
            text: String::from_utf16_lossy(units),
            parts: resolved,
        })
    }

    /// Formats a 64-bit signed integer.
    pub fn format_i64(&self, value: i64) -> Result<String, IcuError> {
        let mut text = U16BufGuard::new();
        // SAFETY: `self.handle` is live; `text.0` is a valid output struct.
        ffi::check_status(unsafe {
            ffi::feather_icu_numfmt_format_i64(
                self.handle,
                value,
                &mut text.0,
                std::ptr::null_mut(),
            )
        })?;
        Ok(text.to_string_lossy())
    }

    /// Formats an exact decimal string (e.g. `"12345678901234567890.50"` or `"9.87E-3"`),
    /// useful for JavaScript `BigInt` and arbitrary-precision decimal strings.
    pub fn format_decimal(&self, decimal: &str) -> Result<String, IcuError> {
        let mut text = U16BufGuard::new();
        // SAFETY: `self.handle` is live; `decimal` and `text.0` are valid for the call.
        ffi::check_status(unsafe {
            ffi::feather_icu_numfmt_format_decimal(
                self.handle,
                ffi::bytes_ptr(decimal),
                decimal.len(),
                &mut text.0,
                std::ptr::null_mut(),
            )
        })?;
        Ok(text.to_string_lossy())
    }

    /// Formats an exact decimal string and returns its parts.
    pub fn format_decimal_to_parts(&self, decimal: &str) -> Result<FormattedNumber, IcuError> {
        let mut text = U16BufGuard::new();
        let mut parts = PartsBufGuard::new();
        // SAFETY: `self.handle` is live; input and output buffers are valid.
        ffi::check_status(unsafe {
            ffi::feather_icu_numfmt_format_decimal(
                self.handle,
                ffi::bytes_ptr(decimal),
                decimal.len(),
                &mut text.0,
                &mut parts.0,
            )
        })?;
        let units = text.as_slice();
        let trimmed = decimal.trim();
        let is_neg = trimmed.starts_with('-');
        let resolved = build_number_parts(units, parts.as_slice(), is_neg, false, false)?;
        Ok(FormattedNumber {
            text: String::from_utf16_lossy(units),
            parts: resolved,
        })
    }
}

// ===========================================================================
// PluralRules (Intl.PluralRules)
// ===========================================================================

/// Cardinal (`1 item`, `2 items`) vs ordinal (`1st`, `2nd`, `3rd`, `4th`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PluralType {
    #[default]
    Cardinal,
    Ordinal,
}

/// CLDR plural category returned by [`PluralRules::select`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PluralCategory {
    Zero,
    One,
    Two,
    Few,
    Many,
    Other,
}

impl PluralCategory {
    /// Lowercase CLDR / ECMA-402 keyword string (`"zero"`, `"one"`, `"two"`,
    /// `"few"`, `"many"`, `"other"`).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Zero => "zero",
            Self::One => "one",
            Self::Two => "two",
            Self::Few => "few",
            Self::Many => "many",
            Self::Other => "other",
        }
    }
}

impl fmt::Display for PluralCategory {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Locale-aware plural rule selector (`uplrules_*`).
pub struct PluralRules {
    handle: *mut c_void,
}

// SAFETY: `UPluralRules` is immutable after construction; `uplrules_select` is thread-safe.
unsafe impl Send for PluralRules {}
unsafe impl Sync for PluralRules {}

impl fmt::Debug for PluralRules {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PluralRules").finish_non_exhaustive()
    }
}

impl Drop for PluralRules {
    fn drop(&mut self) {
        // SAFETY: `self.handle` came from `feather_icu_plural_open` and is closed once.
        unsafe { ffi::feather_icu_plural_close(self.handle) };
    }
}

impl PluralRules {
    /// Opens plural rules for `locale` and `kind` (cardinal or ordinal).
    pub fn new(locale: &str, kind: PluralType) -> Result<Self, IcuError> {
        let raw_kind = match kind {
            PluralType::Cardinal => ffi::PLURAL_CARDINAL,
            PluralType::Ordinal => ffi::PLURAL_ORDINAL,
        };
        let mut handle: *mut c_void = std::ptr::null_mut();
        // SAFETY: `locale` and `&mut handle` are valid for the call.
        ffi::check_status(unsafe {
            ffi::feather_icu_plural_open(ffi::bytes_ptr(locale), locale.len(), raw_kind, &mut handle)
        })?;
        if handle.is_null() {
            return Err(IcuError::Internal);
        }
        Ok(Self { handle })
    }

    /// Selects the CLDR plural category for `value`.
    ///
    /// Non-finite values (`NaN`, `±Infinity`) yield [`PluralCategory::Other`].
    #[must_use]
    pub fn select(&self, value: f64) -> PluralCategory {
        if !value.is_finite() {
            return PluralCategory::Other;
        }
        let mut out = U16BufGuard::new();
        // SAFETY: `self.handle` is live; `out.0` is a valid destination struct.
        let status = unsafe { ffi::feather_icu_plural_select(self.handle, value, &mut out.0) };
        if status != ffi::FEATHER_ICU_OK {
            return PluralCategory::Other;
        }
        match out.to_string_lossy().as_str() {
            "zero" => PluralCategory::Zero,
            "one" => PluralCategory::One,
            "two" => PluralCategory::Two,
            "few" => PluralCategory::Few,
            "many" => PluralCategory::Many,
            _ => PluralCategory::Other,
        }
    }
}

// ===========================================================================
// ListFormatter (Intl.ListFormat)
// ===========================================================================

/// Conjunction (`and`), disjunction (`or`), or unit list.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ListType {
    #[default]
    Conjunction,
    Disjunction,
    Unit,
}

/// Width of list formatting (`long`, `short`, `narrow`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ListStyle {
    #[default]
    Long,
    Short,
    Narrow,
}

/// Part kind emitted by [`ListFormatter::format_to_parts`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ListPartKind {
    Element,
    Literal,
}

impl ListPartKind {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Element => "element",
            Self::Literal => "literal",
        }
    }
}

/// One typed part of a formatted list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ListPart {
    pub kind: ListPartKind,
    pub value: String,
}

/// Formatted list text together with element/literal parts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FormattedList {
    pub text: String,
    pub parts: Vec<ListPart>,
}

/// Locale-sensitive list formatter (`ulistfmt_*`).
pub struct ListFormatter {
    handle: *mut c_void,
}

// SAFETY: `UListFormatter` is immutable and thread-safe after construction.
unsafe impl Send for ListFormatter {}
unsafe impl Sync for ListFormatter {}

impl fmt::Debug for ListFormatter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ListFormatter").finish_non_exhaustive()
    }
}

impl Drop for ListFormatter {
    fn drop(&mut self) {
        // SAFETY: `self.handle` came from `feather_icu_listfmt_open` and is closed once.
        unsafe { ffi::feather_icu_listfmt_close(self.handle) };
    }
}

impl ListFormatter {
    /// Opens a list formatter for `locale`, `kind`, and `style`.
    pub fn new(locale: &str, kind: ListType, style: ListStyle) -> Result<Self, IcuError> {
        let raw_kind = match kind {
            ListType::Conjunction => ffi::LIST_CONJUNCTION,
            ListType::Disjunction => ffi::LIST_DISJUNCTION,
            ListType::Unit => ffi::LIST_UNIT,
        };
        let raw_width = match style {
            ListStyle::Long => ffi::LIST_WIDTH_LONG,
            ListStyle::Short => ffi::LIST_WIDTH_SHORT,
            ListStyle::Narrow => ffi::LIST_WIDTH_NARROW,
        };
        let mut handle: *mut c_void = std::ptr::null_mut();
        // SAFETY: `locale` and `&mut handle` are valid for the call.
        ffi::check_status(unsafe {
            ffi::feather_icu_listfmt_open(
                ffi::bytes_ptr(locale),
                locale.len(),
                raw_kind,
                raw_width,
                &mut handle,
            )
        })?;
        if handle.is_null() {
            return Err(IcuError::Internal);
        }
        Ok(Self { handle })
    }

    /// Formats a slice of string items into a localized list.
    pub fn format<S: AsRef<str>>(&self, items: &[S]) -> Result<String, IcuError> {
        if items.is_empty() {
            return Ok(String::new());
        }
        let (encoded, ptrs, lens) = encode_list_items(items)?;
        let mut text = U16BufGuard::new();
        // SAFETY: `encoded` keeps all UTF-16 buffers alive for the synchronous call.
        ffi::check_status(unsafe {
            ffi::feather_icu_listfmt_format(
                self.handle,
                ptrs.as_ptr(),
                lens.as_ptr(),
                encoded.len(),
                &mut text.0,
                std::ptr::null_mut(),
            )
        })?;
        Ok(text.to_string_lossy())
    }

    /// Formats a slice of string items and returns element/literal parts.
    pub fn format_to_parts<S: AsRef<str>>(&self, items: &[S]) -> Result<FormattedList, IcuError> {
        if items.is_empty() {
            return Ok(FormattedList {
                text: String::new(),
                parts: Vec::new(),
            });
        }
        let (encoded, ptrs, lens) = encode_list_items(items)?;
        let mut text = U16BufGuard::new();
        let mut raw_parts = PartsBufGuard::new();
        // SAFETY: `encoded` keeps all UTF-16 buffers alive for the synchronous call.
        ffi::check_status(unsafe {
            ffi::feather_icu_listfmt_format(
                self.handle,
                ptrs.as_ptr(),
                lens.as_ptr(),
                encoded.len(),
                &mut text.0,
                &mut raw_parts.0,
            )
        })?;
        let units = text.as_slice();
        let parts = build_list_parts(units, raw_parts.as_slice())?;
        Ok(FormattedList {
            text: String::from_utf16_lossy(units),
            parts,
        })
    }
}

type EncodedListItems = (Vec<Vec<u16>>, Vec<*const u16>, Vec<usize>);

fn encode_list_items<S: AsRef<str>>(items: &[S]) -> Result<EncodedListItems, IcuError> {
    if items.len() > MAX_LIST_ITEMS {
        return Err(IcuError::InputTooLarge);
    }
    let mut encoded: Vec<Vec<u16>> = Vec::new();
    encoded
        .try_reserve(items.len())
        .map_err(|_| IcuError::OutOfMemory)?;
    let mut total_units: usize = 0;
    for item in items {
        let s = item.as_ref();
        let remaining = ffi::MAX_INPUT_U16_UNITS.saturating_sub(total_units);
        let u16s = ffi::encode_utf16_bounded(s, remaining)?;
        total_units = total_units.saturating_add(u16s.len());
        encoded.push(u16s);
    }
    let mut ptrs: Vec<*const u16> = Vec::new();
    let mut lens: Vec<usize> = Vec::new();
    ptrs.try_reserve(encoded.len())
        .map_err(|_| IcuError::OutOfMemory)?;
    lens.try_reserve(encoded.len())
        .map_err(|_| IcuError::OutOfMemory)?;
    for buf in &encoded {
        ptrs.push(ffi::u16_ptr(buf));
        lens.push(buf.len());
    }
    Ok((encoded, ptrs, lens))
}

// ===========================================================================
// DateTimeFormatter (Intl.DateTimeFormat)
// ===========================================================================

/// Preset date or time style for [`DateTimeFormatter::from_styles`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DateTimeStyle {
    #[default]
    None,
    Full,
    Long,
    Medium,
    Short,
}

impl DateTimeStyle {
    fn to_raw(self) -> i32 {
        match self {
            Self::None => ffi::DT_STYLE_NONE,
            Self::Full => ffi::DT_STYLE_FULL,
            Self::Long => ffi::DT_STYLE_LONG,
            Self::Medium => ffi::DT_STYLE_MEDIUM,
            Self::Short => ffi::DT_STYLE_SHORT,
        }
    }
}

/// Part kind emitted by [`DateTimeFormatter::format_to_parts`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DateTimePartKind {
    Era,
    Year,
    YearName,
    Quarter,
    Month,
    Day,
    Weekday,
    DayPeriod,
    Hour,
    Minute,
    Second,
    FractionalSecond,
    TimeZoneName,
    Literal,
    Unknown,
}

impl DateTimePartKind {
    /// ECMA-402 `Intl.DateTimeFormat.prototype.formatToParts` type string.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Era => "era",
            Self::Year => "year",
            Self::YearName => "yearName",
            Self::Quarter => "quarter",
            Self::Month => "month",
            Self::Day => "day",
            Self::Weekday => "weekday",
            Self::DayPeriod => "dayPeriod",
            Self::Hour => "hour",
            Self::Minute => "minute",
            Self::Second => "second",
            Self::FractionalSecond => "fractionalSecond",
            Self::TimeZoneName => "timeZoneName",
            Self::Literal => "literal",
            Self::Unknown => "unknown",
        }
    }
}

/// One typed part of a formatted date/time string.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DateTimePart {
    pub kind: DateTimePartKind,
    pub value: String,
}

/// Formatted date/time string together with typed parts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FormattedDateTime {
    pub text: String,
    pub parts: Vec<DateTimePart>,
}

/// Locale- and timezone-aware date/time formatter (`udatpg_*` + `udat_*`).
///
/// Internal `UDateFormat` calls are serialized via a per-handle mutex in C++,
/// so [`DateTimeFormatter`] is safely `Send + Sync`.
pub struct DateTimeFormatter {
    handle: *mut c_void,
}

// SAFETY: `DateTimeFmtHandle` in `icu_bridge.cpp` guards `UDateFormat*` with `std::mutex`.
unsafe impl Send for DateTimeFormatter {}
unsafe impl Sync for DateTimeFormatter {}

impl fmt::Debug for DateTimeFormatter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DateTimeFormatter").finish_non_exhaustive()
    }
}

impl Drop for DateTimeFormatter {
    fn drop(&mut self) {
        // SAFETY: `self.handle` came from `feather_icu_dtfmt_open_*` and is closed once.
        unsafe { ffi::feather_icu_dtfmt_close(self.handle) };
    }
}

impl DateTimeFormatter {
    /// Opens a date/time formatter for `locale` and IANA `timezone_id` using a
    /// CLDR skeleton (e.g. `"yMMMd"`, `"yMdjm"`, `"yMMMMdEEEEHmszzzz"`).
    ///
    /// Resolves the locale's best pattern via `udatpg_getBestPattern` before
    /// opening `udat_open`.
    pub fn from_skeleton(
        locale: &str,
        timezone_id: &str,
        skeleton: &str,
    ) -> Result<Self, IcuError> {
        if timezone_id.is_empty() || timezone_id.contains('\0') {
            return Err(IcuError::InvalidTimeZone);
        }
        if skeleton.is_empty() || skeleton.contains('\0') {
            return Err(IcuError::InvalidArgument);
        }
        let tz_u16 = ffi::encode_utf16_bounded(timezone_id, MAX_TZ_ID_UNITS)
            .map_err(|_| IcuError::InvalidTimeZone)?;
        let skel_u16 = ffi::encode_utf16_bounded(skeleton, MAX_SKELETON_UNITS)?;
        let mut handle: *mut c_void = std::ptr::null_mut();
        // SAFETY: all slices and `&mut handle` live for the call.
        ffi::check_status(unsafe {
            ffi::feather_icu_dtfmt_open_skeleton(
                ffi::bytes_ptr(locale),
                locale.len(),
                ffi::u16_ptr(&tz_u16),
                tz_u16.len(),
                ffi::u16_ptr(&skel_u16),
                skel_u16.len(),
                &mut handle,
            )
        })?;
        if handle.is_null() {
            return Err(IcuError::Internal);
        }
        Ok(Self { handle })
    }

    /// Opens a date/time formatter using preset date and time styles (at least
    /// one must be non-[`DateTimeStyle::None`]).
    pub fn from_styles(
        locale: &str,
        timezone_id: &str,
        date_style: DateTimeStyle,
        time_style: DateTimeStyle,
    ) -> Result<Self, IcuError> {
        if timezone_id.is_empty() || timezone_id.contains('\0') {
            return Err(IcuError::InvalidTimeZone);
        }
        let tz_u16 = ffi::encode_utf16_bounded(timezone_id, MAX_TZ_ID_UNITS)
            .map_err(|_| IcuError::InvalidTimeZone)?;
        let mut handle: *mut c_void = std::ptr::null_mut();
        // SAFETY: all slices and `&mut handle` live for the call.
        ffi::check_status(unsafe {
            ffi::feather_icu_dtfmt_open_styles(
                ffi::bytes_ptr(locale),
                locale.len(),
                ffi::u16_ptr(&tz_u16),
                tz_u16.len(),
                date_style.to_raw(),
                time_style.to_raw(),
                &mut handle,
            )
        })?;
        if handle.is_null() {
            return Err(IcuError::Internal);
        }
        Ok(Self { handle })
    }

    /// Opens a date/time formatter directly from an ICU LDML pattern string
    /// (e.g. `"yyyy-MM-dd HH:mm:ss z"`).
    pub fn from_pattern(
        locale: &str,
        timezone_id: &str,
        pattern: &str,
    ) -> Result<Self, IcuError> {
        if timezone_id.is_empty() || timezone_id.contains('\0') {
            return Err(IcuError::InvalidTimeZone);
        }
        if pattern.is_empty() || pattern.contains('\0') {
            return Err(IcuError::InvalidArgument);
        }
        let tz_u16 = ffi::encode_utf16_bounded(timezone_id, MAX_TZ_ID_UNITS)
            .map_err(|_| IcuError::InvalidTimeZone)?;
        let pat_u16 = ffi::encode_utf16_bounded(pattern, MAX_SKELETON_UNITS)?;
        let mut handle: *mut c_void = std::ptr::null_mut();
        // SAFETY: all slices and `&mut handle` live for the call.
        ffi::check_status(unsafe {
            ffi::feather_icu_dtfmt_open_pattern(
                ffi::bytes_ptr(locale),
                locale.len(),
                ffi::u16_ptr(&tz_u16),
                tz_u16.len(),
                ffi::u16_ptr(&pat_u16),
                pat_u16.len(),
                &mut handle,
            )
        })?;
        if handle.is_null() {
            return Err(IcuError::Internal);
        }
        Ok(Self { handle })
    }

    /// Formats a UTC timestamp in milliseconds since the Unix epoch.
    pub fn format(&self, utc_ms: f64) -> Result<String, IcuError> {
        if !utc_ms.is_finite() {
            return Err(IcuError::InvalidArgument);
        }
        let mut text = U16BufGuard::new();
        // SAFETY: `self.handle` is live and mutex-protected; `text.0` is valid.
        ffi::check_status(unsafe {
            ffi::feather_icu_dtfmt_format(self.handle, utc_ms, &mut text.0, std::ptr::null_mut())
        })?;
        Ok(text.to_string_lossy())
    }

    /// Formats a UTC timestamp and returns typed ECMA-402 parts.
    pub fn format_to_parts(&self, utc_ms: f64) -> Result<FormattedDateTime, IcuError> {
        if !utc_ms.is_finite() {
            return Err(IcuError::InvalidArgument);
        }
        let mut text = U16BufGuard::new();
        let mut raw_parts = PartsBufGuard::new();
        // SAFETY: `self.handle` is live and mutex-protected; output buffers are valid.
        ffi::check_status(unsafe {
            ffi::feather_icu_dtfmt_format(self.handle, utc_ms, &mut text.0, &mut raw_parts.0)
        })?;
        let units = text.as_slice();
        let parts = build_datetime_parts(units, raw_parts.as_slice())?;
        Ok(FormattedDateTime {
            text: String::from_utf16_lossy(units),
            parts,
        })
    }
}

// ===========================================================================
// RelativeTimeFormatter (Intl.RelativeTimeFormat)
// ===========================================================================

/// Length style for [`RelativeTimeFormatter`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RelativeTimeStyle {
    #[default]
    Long,
    Short,
    Narrow,
}

/// Whether to always use numeric phrasing (`"1 day ago"`) or allow idiomatic
/// phrasing (`"yesterday"`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RelativeTimeNumeric {
    #[default]
    Always,
    Auto,
}

/// Time unit for [`RelativeTimeFormatter`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RelativeTimeUnit {
    Year,
    Quarter,
    Month,
    Week,
    Day,
    Hour,
    Minute,
    Second,
}

impl RelativeTimeUnit {
    fn to_raw(self) -> i32 {
        match self {
            Self::Year => ffi::REL_UNIT_YEAR,
            Self::Quarter => ffi::REL_UNIT_QUARTER,
            Self::Month => ffi::REL_UNIT_MONTH,
            Self::Week => ffi::REL_UNIT_WEEK,
            Self::Day => ffi::REL_UNIT_DAY,
            Self::Hour => ffi::REL_UNIT_HOUR,
            Self::Minute => ffi::REL_UNIT_MINUTE,
            Self::Second => ffi::REL_UNIT_SECOND,
        }
    }

    /// Singular ECMA-402 unit name (`"year"`, `"day"`, etc.).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Year => "year",
            Self::Quarter => "quarter",
            Self::Month => "month",
            Self::Week => "week",
            Self::Day => "day",
            Self::Hour => "hour",
            Self::Minute => "minute",
            Self::Second => "second",
        }
    }
}

/// One typed part of a formatted relative time.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RelativeTimePart {
    pub kind: NumberPartKind,
    pub value: String,
    /// `Some(unit)` for numeric sub-parts, `None` for surrounding literals.
    pub unit: Option<RelativeTimeUnit>,
}

/// Formatted relative time string together with typed parts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FormattedRelativeTime {
    pub text: String,
    pub parts: Vec<RelativeTimePart>,
}

/// Locale-sensitive relative time formatter (`ureldatefmt_*`).
pub struct RelativeTimeFormatter {
    handle: *mut c_void,
    numeric: RelativeTimeNumeric,
}

// SAFETY: `URelativeDateTimeFormatter` is immutable and thread-safe after construction.
unsafe impl Send for RelativeTimeFormatter {}
unsafe impl Sync for RelativeTimeFormatter {}

impl fmt::Debug for RelativeTimeFormatter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RelativeTimeFormatter")
            .field("numeric", &self.numeric)
            .finish_non_exhaustive()
    }
}

impl Drop for RelativeTimeFormatter {
    fn drop(&mut self) {
        // SAFETY: `self.handle` came from `feather_icu_reltime_open` and is closed once.
        unsafe { ffi::feather_icu_reltime_close(self.handle) };
    }
}

impl RelativeTimeFormatter {
    /// Opens a relative time formatter for `locale`, `style`, and `numeric` mode.
    pub fn new(
        locale: &str,
        style: RelativeTimeStyle,
        numeric: RelativeTimeNumeric,
    ) -> Result<Self, IcuError> {
        let raw_style = match style {
            RelativeTimeStyle::Long => ffi::REL_STYLE_LONG,
            RelativeTimeStyle::Short => ffi::REL_STYLE_SHORT,
            RelativeTimeStyle::Narrow => ffi::REL_STYLE_NARROW,
        };
        let mut handle: *mut c_void = std::ptr::null_mut();
        // SAFETY: `locale` and `&mut handle` are valid for the call.
        ffi::check_status(unsafe {
            ffi::feather_icu_reltime_open(
                ffi::bytes_ptr(locale),
                locale.len(),
                raw_style,
                &mut handle,
            )
        })?;
        if handle.is_null() {
            return Err(IcuError::Internal);
        }
        Ok(Self { handle, numeric })
    }

    /// Formats a relative offset (negative = past, positive = future) in `unit`.
    pub fn format(&self, value: f64, unit: RelativeTimeUnit) -> Result<String, IcuError> {
        if !value.is_finite() {
            return Err(IcuError::InvalidArgument);
        }
        let mut text = U16BufGuard::new();
        // SAFETY: `self.handle` is live; `text.0` is valid.
        ffi::check_status(unsafe {
            ffi::feather_icu_reltime_format(
                self.handle,
                value,
                unit.to_raw(),
                i32::from(self.numeric == RelativeTimeNumeric::Always),
                &mut text.0,
                std::ptr::null_mut(),
            )
        })?;
        Ok(text.to_string_lossy())
    }

    /// Formats a relative offset and returns ECMA-402 `formatToParts` segments.
    pub fn format_to_parts(
        &self,
        value: f64,
        unit: RelativeTimeUnit,
    ) -> Result<FormattedRelativeTime, IcuError> {
        if !value.is_finite() {
            return Err(IcuError::InvalidArgument);
        }
        let mut text = U16BufGuard::new();
        let mut raw_parts = PartsBufGuard::new();
        // SAFETY: `self.handle` is live; output structs are valid.
        ffi::check_status(unsafe {
            ffi::feather_icu_reltime_format(
                self.handle,
                value,
                unit.to_raw(),
                i32::from(self.numeric == RelativeTimeNumeric::Always),
                &mut text.0,
                &mut raw_parts.0,
            )
        })?;
        let units = text.as_slice();
        let parts = build_relative_time_parts(units, raw_parts.as_slice(), value, unit)?;
        Ok(FormattedRelativeTime {
            text: String::from_utf16_lossy(units),
            parts,
        })
    }
}

// ===========================================================================
// Segmenter (Intl.Segmenter)
// ===========================================================================

/// Text segmentation granularity (`UBreakIteratorType`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Granularity {
    /// Extended grapheme clusters (UAX #29).
    Grapheme,
    /// Word boundaries (UAX #29).
    Word,
    /// Sentence boundaries (UAX #29).
    Sentence,
    /// Line break opportunities (UAX #14).
    Line,
}

/// One segment produced by [`Segmenter::segment`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Segment {
    /// Segment text slice.
    pub text: String,
    /// Inclusive UTF-8 byte index in the original `&str`.
    pub byte_start: usize,
    /// Exclusive UTF-8 byte index in the original `&str`.
    pub byte_end: usize,
    /// Inclusive UTF-16 code-unit offset (matches ECMA-402 `index`).
    pub utf16_start: usize,
    /// Exclusive UTF-16 code-unit offset.
    pub utf16_end: usize,
    /// For [`Granularity::Word`], whether the segment is word-like
    /// (`UBRK_WORD_NONE_LIMIT` = 100 or higher per UAX #29 / ECMA-402).
    /// Always `None` for other granularities.
    pub is_word_like: Option<bool>,
}

/// Locale-sensitive grapheme, word, sentence, and line segmenter (`ubrk_*`).
///
/// Internal `UBreakIterator` access is mutex-guarded in C++, so [`Segmenter`]
/// is safely `Send + Sync`.
pub struct Segmenter {
    pub(crate) handle: *mut c_void,
    granularity: Granularity,
}

// SAFETY: `SegmenterHandle` in `icu_bridge.cpp` serializes `UBreakIterator*` with `std::mutex`.
unsafe impl Send for Segmenter {}
unsafe impl Sync for Segmenter {}

impl fmt::Debug for Segmenter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Segmenter")
            .field("granularity", &self.granularity)
            .finish_non_exhaustive()
    }
}

impl Drop for Segmenter {
    fn drop(&mut self) {
        // SAFETY: `self.handle` came from `feather_icu_segmenter_open` and is closed once.
        unsafe { ffi::feather_icu_segmenter_close(self.handle) };
    }
}

impl Segmenter {
    /// Opens a text segmenter for `locale` and `granularity`.
    pub fn new(locale: &str, granularity: Granularity) -> Result<Self, IcuError> {
        let raw_gran = match granularity {
            Granularity::Grapheme => ffi::GRAN_GRAPHEME,
            Granularity::Word => ffi::GRAN_WORD,
            Granularity::Line => ffi::GRAN_LINE,
            Granularity::Sentence => ffi::GRAN_SENTENCE,
        };
        let mut handle: *mut c_void = std::ptr::null_mut();
        // SAFETY: `locale` and `&mut handle` are valid for the call.
        ffi::check_status(unsafe {
            ffi::feather_icu_segmenter_open(
                ffi::bytes_ptr(locale),
                locale.len(),
                raw_gran,
                &mut handle,
            )
        })?;
        if handle.is_null() {
            return Err(IcuError::Internal);
        }
        Ok(Self {
            handle,
            granularity,
        })
    }

    /// Configured granularity.
    #[inline]
    #[must_use]
    pub fn granularity(&self) -> Granularity {
        self.granularity
    }

    /// Segments `text` into ordered non-overlapping [`Segment`] records.
    pub fn segment(&self, text: &str) -> Result<Vec<Segment>, IcuError> {
        if text.is_empty() {
            return Ok(Vec::new());
        }
        let u16_text = ffi::encode_utf16_bounded(text, ffi::MAX_INPUT_U16_UNITS)?;
        let mut raw_segs = SegmentBufGuard::new();
        // SAFETY: `self.handle` is live and mutex-protected; `u16_text` outlives the call.
        ffi::check_status(unsafe {
            ffi::feather_icu_segmenter_segment(
                self.handle,
                ffi::u16_ptr(&u16_text),
                u16_text.len(),
                &mut raw_segs.0,
            )
        })?;

        let raw = raw_segs.as_slice();
        let mut out = Vec::new();
        out.try_reserve(raw.len())
            .map_err(|_| IcuError::OutOfMemory)?;

        // Monotonic cursor mapping UTF-16 code unit indices -> UTF-8 byte indices in O(n).
        let mut chars = text.char_indices().peekable();
        let mut cur_u16: usize = 0;
        let mut cur_byte: usize = 0;
        let mut advance_to = |target_u16: usize| -> usize {
            while cur_u16 < target_u16 {
                match chars.next() {
                    Some((idx, ch)) => {
                        cur_u16 += ch.len_utf16();
                        cur_byte = idx + ch.len_utf8();
                    }
                    None => {
                        cur_byte = text.len();
                        break;
                    }
                }
            }
            cur_byte
        };

        let total_u16 = u16_text.len();
        for seg in raw {
            let u16_start = usize::try_from(seg.start).unwrap_or(0).min(total_u16);
            let u16_end = usize::try_from(seg.end)
                .unwrap_or(u16_start)
                .clamp(u16_start, total_u16);
            if u16_end <= u16_start {
                continue;
            }
            let byte_start = advance_to(u16_start);
            let byte_end = advance_to(u16_end);
            let slice_text = if byte_start <= byte_end
                && byte_end <= text.len()
                && text.is_char_boundary(byte_start)
                && text.is_char_boundary(byte_end)
            {
                text[byte_start..byte_end].to_string()
            } else {
                String::from_utf16_lossy(u16_text.get(u16_start..u16_end).unwrap_or(&[]))
            };
            let is_word_like = match self.granularity {
                Granularity::Word => Some(seg.rule_status >= 100),
                _ => None,
            };
            out.push(Segment {
                text: slice_text,
                byte_start,
                byte_end,
                utf16_start: u16_start,
                utf16_end: u16_end,
                is_word_like,
            });
        }

        Ok(out)
    }
}

// ===========================================================================
// Span-partitioning helpers for formatToParts
// ===========================================================================

fn collect_boundaries(text_len: usize, spans: &[RawFieldPart]) -> Result<Vec<usize>, IcuError> {
    let mut bounds = Vec::new();
    bounds
        .try_reserve(spans.len().saturating_mul(2).saturating_add(2))
        .map_err(|_| IcuError::OutOfMemory)?;
    bounds.push(0);
    bounds.push(text_len);
    for sp in spans {
        let s = usize::try_from(sp.start).unwrap_or(0).min(text_len);
        let e = usize::try_from(sp.end).unwrap_or(s).clamp(s, text_len);
        if s < e {
            bounds.push(s);
            bounds.push(e);
        }
    }
    bounds.sort_unstable();
    bounds.dedup();
    Ok(bounds)
}

fn map_number_field(
    field: i32,
    substr: &str,
    is_neg: bool,
    is_nan: bool,
    is_inf: bool,
) -> NumberPartKind {
    // ICU UNumberFormatFields enum values:
    // 0: INTEGER, 1: FRACTION, 2: DECIMAL_SEPARATOR, 3: EXPONENT_SYMBOL,
    // 4: EXPONENT_SIGN, 5: EXPONENT, 6: GROUPING_SEPARATOR, 7: CURRENCY,
    // 8: PERCENT, 9: PERMILL, 10: SIGN, 11: MEASURE_UNIT, 12: COMPACT
    match field {
        0 => {
            if is_nan {
                NumberPartKind::Nan
            } else if is_inf {
                NumberPartKind::Infinity
            } else {
                NumberPartKind::Integer
            }
        }
        1 => NumberPartKind::Fraction,
        2 => NumberPartKind::Decimal,
        3 => NumberPartKind::ExponentSeparator,
        4 => {
            if substr.contains('+') {
                NumberPartKind::ExponentPlusSign
            } else {
                NumberPartKind::ExponentMinusSign
            }
        }
        5 => NumberPartKind::ExponentInteger,
        6 => NumberPartKind::Group,
        7 => NumberPartKind::Currency,
        8 | 9 => NumberPartKind::PercentSign,
        10 => {
            if is_neg {
                NumberPartKind::MinusSign
            } else {
                NumberPartKind::PlusSign
            }
        }
        11 => NumberPartKind::Unit,
        12 => NumberPartKind::Compact,
        _ => NumberPartKind::Literal,
    }
}

fn build_number_parts(
    units: &[u16],
    raw: &[RawFieldPart],
    is_neg: bool,
    is_nan: bool,
    is_inf: bool,
) -> Result<Vec<NumberPart>, IcuError> {
    if units.is_empty() {
        return Ok(Vec::new());
    }
    let bounds = collect_boundaries(units.len(), raw)?;
    let mut parts: Vec<NumberPart> = Vec::new();
    parts
        .try_reserve(bounds.len())
        .map_err(|_| IcuError::OutOfMemory)?;

    for win in bounds.windows(2) {
        let s = win[0];
        let e = win[1];
        if s >= e {
            continue;
        }
        // Pick the narrowest ICU span covering [s, e); ties favor non-integer fields
        // (such as GROUPING_SEPARATOR inside INTEGER).
        let mut best: Option<(usize, i32)> = None;
        for sp in raw {
            if sp.category != ffi::UFIELD_CATEGORY_NUMBER {
                continue;
            }
            let sp_s = usize::try_from(sp.start).unwrap_or(0).min(units.len());
            let sp_e = usize::try_from(sp.end).unwrap_or(sp_s).clamp(sp_s, units.len());
            if sp_s <= s && e <= sp_e {
                let width = sp_e - sp_s;
                let replace = match best {
                    None => true,
                    Some((best_w, best_f)) => {
                        width < best_w || (width == best_w && best_f == 0 && sp.field != 0)
                    }
                };
                if replace {
                    best = Some((width, sp.field));
                }
            }
        }
        let value = String::from_utf16_lossy(units.get(s..e).unwrap_or(&[]));
        let kind = match best {
            Some((_, field)) => map_number_field(field, &value, is_neg, is_nan, is_inf),
            None => {
                if is_nan && !value.trim().is_empty() {
                    NumberPartKind::Nan
                } else if is_inf && value.contains('∞') {
                    NumberPartKind::Infinity
                } else {
                    NumberPartKind::Literal
                }
            }
        };
        if kind == NumberPartKind::Literal
            && let Some(last) = parts.last_mut()
            && last.kind == NumberPartKind::Literal
        {
            last.value.push_str(&value);
            continue;
        }
        parts.push(NumberPart { kind, value });
    }
    Ok(parts)
}

fn build_list_parts(units: &[u16], raw: &[RawFieldPart]) -> Result<Vec<ListPart>, IcuError> {
    if units.is_empty() {
        return Ok(Vec::new());
    }
    let bounds = collect_boundaries(units.len(), raw)?;
    let mut parts: Vec<ListPart> = Vec::new();
    parts
        .try_reserve(bounds.len())
        .map_err(|_| IcuError::OutOfMemory)?;

    for win in bounds.windows(2) {
        let s = win[0];
        let e = win[1];
        if s >= e {
            continue;
        }
        // ULISTFMT_ELEMENT_FIELD == 1, ULISTFMT_LITERAL_FIELD == 0.
        let mut is_element = false;
        for sp in raw {
            if sp.category != ffi::UFIELD_CATEGORY_LIST {
                continue;
            }
            let sp_s = usize::try_from(sp.start).unwrap_or(0).min(units.len());
            let sp_e = usize::try_from(sp.end).unwrap_or(sp_s).clamp(sp_s, units.len());
            if sp_s <= s && e <= sp_e && sp.field == 1 {
                is_element = true;
                break;
            }
        }
        let kind = if is_element {
            ListPartKind::Element
        } else {
            ListPartKind::Literal
        };
        let value = String::from_utf16_lossy(units.get(s..e).unwrap_or(&[]));
        if kind == ListPartKind::Literal
            && let Some(last) = parts.last_mut()
            && last.kind == ListPartKind::Literal
        {
            last.value.push_str(&value);
            continue;
        }
        parts.push(ListPart { kind, value });
    }
    Ok(parts)
}

fn map_datetime_field(field: i32) -> DateTimePartKind {
    match field {
        0 => DateTimePartKind::Era,
        1 | 18 | 20 => DateTimePartKind::Year,
        2 | 26 => DateTimePartKind::Month,
        3 => DateTimePartKind::Day,
        4 | 5 | 15 | 16 => DateTimePartKind::Hour,
        6 => DateTimePartKind::Minute,
        7 => DateTimePartKind::Second,
        8 => DateTimePartKind::FractionalSecond,
        9 | 19 | 25 => DateTimePartKind::Weekday,
        14 | 35 | 36 => DateTimePartKind::DayPeriod,
        17 | 23 | 24 | 29 | 31 | 32 | 33 => DateTimePartKind::TimeZoneName,
        27 | 28 => DateTimePartKind::Quarter,
        30 => DateTimePartKind::YearName,
        _ => DateTimePartKind::Unknown,
    }
}

fn build_datetime_parts(units: &[u16], raw: &[RawFieldPart]) -> Result<Vec<DateTimePart>, IcuError> {
    if units.is_empty() {
        return Ok(Vec::new());
    }
    let bounds = collect_boundaries(units.len(), raw)?;
    let mut parts: Vec<DateTimePart> = Vec::new();
    parts
        .try_reserve(bounds.len())
        .map_err(|_| IcuError::OutOfMemory)?;

    for win in bounds.windows(2) {
        let s = win[0];
        let e = win[1];
        if s >= e {
            continue;
        }
        let mut best: Option<(usize, i32)> = None;
        for sp in raw {
            if sp.category != ffi::UFIELD_CATEGORY_DATE {
                continue;
            }
            let sp_s = usize::try_from(sp.start).unwrap_or(0).min(units.len());
            let sp_e = usize::try_from(sp.end).unwrap_or(sp_s).clamp(sp_s, units.len());
            if sp_s <= s && e <= sp_e {
                let width = sp_e - sp_s;
                if best.is_none_or(|(best_w, _)| width < best_w) {
                    best = Some((width, sp.field));
                }
            }
        }
        let kind = match best {
            Some((_, field)) => map_datetime_field(field),
            None => DateTimePartKind::Literal,
        };
        let value = String::from_utf16_lossy(units.get(s..e).unwrap_or(&[]));
        if kind == DateTimePartKind::Literal
            && let Some(last) = parts.last_mut()
            && last.kind == DateTimePartKind::Literal
        {
            last.value.push_str(&value);
            continue;
        }
        parts.push(DateTimePart { kind, value });
    }
    Ok(parts)
}

fn build_relative_time_parts(
    units: &[u16],
    raw: &[RawFieldPart],
    value_num: f64,
    unit: RelativeTimeUnit,
) -> Result<Vec<RelativeTimePart>, IcuError> {
    if units.is_empty() {
        return Ok(Vec::new());
    }
    let bounds = collect_boundaries(units.len(), raw)?;
    let mut parts: Vec<RelativeTimePart> = Vec::new();
    parts
        .try_reserve(bounds.len())
        .map_err(|_| IcuError::OutOfMemory)?;

    for win in bounds.windows(2) {
        let s = win[0];
        let e = win[1];
        if s >= e {
            continue;
        }
        let mut in_numeric_span = false;
        let mut best_num: Option<(usize, i32)> = None;
        for sp in raw {
            let sp_s = usize::try_from(sp.start).unwrap_or(0).min(units.len());
            let sp_e = usize::try_from(sp.end).unwrap_or(sp_s).clamp(sp_s, units.len());
            if sp_s <= s && e <= sp_e {
                if sp.category == ffi::UFIELD_CATEGORY_RELATIVE_DATETIME && sp.field == 1 {
                    in_numeric_span = true;
                } else if sp.category == ffi::UFIELD_CATEGORY_NUMBER {
                    let width = sp_e - sp_s;
                    let replace = match best_num {
                        None => true,
                        Some((best_w, best_f)) => {
                            width < best_w || (width == best_w && best_f == 0 && sp.field != 0)
                        }
                    };
                    if replace {
                        best_num = Some((width, sp.field));
                    }
                }
            }
        }
        let val_str = String::from_utf16_lossy(units.get(s..e).unwrap_or(&[]));
        let (kind, part_unit) = match best_num {
            Some((_, field)) => (
                map_number_field(field, &val_str, value_num.is_sign_negative(), false, false),
                Some(unit),
            ),
            None => (
                NumberPartKind::Literal,
                if in_numeric_span { Some(unit) } else { None },
            ),
        };
        if kind == NumberPartKind::Literal
            && part_unit.is_none()
            && let Some(last) = parts.last_mut()
            && last.kind == NumberPartKind::Literal
            && last.unit.is_none()
        {
            last.value.push_str(&val_str);
            continue;
        }
        parts.push(RelativeTimePart {
            kind,
            value: val_str,
            unit: part_unit,
        });
    }
    Ok(parts)
}
