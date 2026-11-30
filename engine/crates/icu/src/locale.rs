//! Locale canonicalization, likely subtags, and localized display names
//! (`Intl.Locale` / `Intl.DisplayNames` primitives).

use crate::IcuError;
use crate::ffi::{self, U8BufGuard, U16BufGuard};

/// Returns the loaded Windows ICU runtime version string (e.g. `"72.1.0.4"`),
/// or an empty string if `icu.dll` is unavailable.
#[must_use]
pub fn icu_version() -> String {
    try_icu_version().unwrap_or_default()
}

/// Fallible version of [`icu_version`].
pub fn try_icu_version() -> Result<String, IcuError> {
    ffi::version()
}

/// Returns the IANA TZDB version embedded in Windows' ICU (e.g. `"2022g"`).
pub fn tzdata_version() -> Result<String, IcuError> {
    ffi::tzdata_version()
}

/// Returns the system's default locale as a canonical BCP-47 language tag.
pub fn default_locale() -> Result<String, IcuError> {
    let mut out = U8BufGuard::new();
    // SAFETY: `out.0` is a valid destination buffer.
    ffi::check_status(unsafe { ffi::feather_icu_locale_default(&mut out.0) })?;
    Ok(out.to_string_lossy())
}

/// Validates and canonicalizes a BCP-47 language tag (e.g. `"en-us"` -> `"en-US"`,
/// `"zh-hant-tw"` -> `"zh-Hant-TW"`).
pub fn canonicalize_locale(tag: &str) -> Result<String, IcuError> {
    let mut out = U8BufGuard::new();
    // SAFETY: `tag` and `out.0` are valid for the duration of the call.
    ffi::check_status(unsafe {
        ffi::feather_icu_locale_canonicalize(ffi::bytes_ptr(tag), tag.len(), &mut out.0)
    })?;
    Ok(out.to_string_lossy())
}

/// Adds likely subtags to a BCP-47 language tag (`uloc_addLikelySubtags`),
/// e.g. `"en"` -> `"en-Latn-US"`, `"zh"` -> `"zh-Hans-CN"`.
pub fn maximize_locale(tag: &str) -> Result<String, IcuError> {
    let mut out = U8BufGuard::new();
    // SAFETY: `tag` and `out.0` are valid for the duration of the call.
    ffi::check_status(unsafe {
        ffi::feather_icu_locale_maximize(ffi::bytes_ptr(tag), tag.len(), &mut out.0)
    })?;
    Ok(out.to_string_lossy())
}

/// Removes likely/redundant subtags from a BCP-47 language tag
/// (`uloc_minimizeSubtags`), e.g. `"en-Latn-US"` -> `"en"`.
pub fn minimize_locale(tag: &str) -> Result<String, IcuError> {
    let mut out = U8BufGuard::new();
    // SAFETY: `tag` and `out.0` are valid for the duration of the call.
    ffi::check_status(unsafe {
        ffi::feather_icu_locale_minimize(ffi::bytes_ptr(tag), tag.len(), &mut out.0)
    })?;
    Ok(out.to_string_lossy())
}

/// Category of code passed to [`display_name`] / [`DisplayNames`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DisplayNameKind {
    /// Language tag or language subtag (e.g. `"fr"`, `"en-GB"`, `"zh-Hant"`).
    Language,
    /// ISO 3166-1 / UN M.49 region code (e.g. `"US"`, `"FR"`, `"419"`).
    Region,
    /// ISO 15924 script code (e.g. `"Latn"`, `"Cyrl"`, `"Hans"`).
    Script,
    /// ISO 4217 3-letter currency code (e.g. `"USD"`, `"EUR"`, `"JPY"`).
    Currency,
    /// BCP-47 calendar identifier (e.g. `"gregory"`, `"hebrew"`, `"japanese"`).
    Calendar,
    /// Full BCP-47 locale tag (e.g. `"en-US"`, `"fr-CA"`).
    Locale,
}

/// Display length for [`DisplayNames`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DisplayNameStyle {
    #[default]
    Long,
    Short,
    Narrow,
}

/// Fallback behavior when no localized name is available.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DisplayNameFallback {
    /// Return the input code itself when no localized display name exists.
    Code,
    /// Return `Ok(None)` when no localized display name exists.
    #[default]
    None,
}

/// How dialectal language tags like `"en-US"` or `"zh-Hant"` are rendered.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LanguageDisplay {
    /// Dialect name (e.g. `"American English"`, `"Traditional Chinese"`).
    #[default]
    Dialect,
    /// Standard name (e.g. `"English (United States)"`, `"Chinese (Traditional)"`).
    Standard,
}

/// Options configuring [`DisplayNames`] (mirrors ECMA-402 `Intl.DisplayNames`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DisplayNameOptions {
    pub style: DisplayNameStyle,
    pub fallback: DisplayNameFallback,
    pub language_display: LanguageDisplay,
}

/// Looks up the localized display name of `code` (of category `kind`) in
/// `locale`, using default long style and `Fallback::None` (so unknown codes
/// yield `Ok(None)`).
pub fn display_name(
    locale: &str,
    kind: DisplayNameKind,
    code: &str,
) -> Result<Option<String>, IcuError> {
    display_name_with_options(locale, kind, code, &DisplayNameOptions::default())
}

/// Looks up the localized display name of `code` with explicit [`DisplayNameOptions`].
pub fn display_name_with_options(
    locale: &str,
    kind: DisplayNameKind,
    code: &str,
    options: &DisplayNameOptions,
) -> Result<Option<String>, IcuError> {
    let raw_kind = match kind {
        DisplayNameKind::Language => ffi::DISPLAY_LANGUAGE,
        DisplayNameKind::Region => ffi::DISPLAY_REGION,
        DisplayNameKind::Script => ffi::DISPLAY_SCRIPT,
        DisplayNameKind::Currency => ffi::DISPLAY_CURRENCY,
        DisplayNameKind::Calendar => ffi::DISPLAY_CALENDAR,
        DisplayNameKind::Locale => ffi::DISPLAY_LOCALE,
    };
    query_display_name(locale, raw_kind, options, None, code)
}

/// Looks up the localized display name for an ICU locale keyword/value pair
/// (`uldn_keyValueDisplayName`, e.g. `key = "calendar"`, `value = "gregorian"`
/// or `key = "numbers"`, `value = "arab"`).
pub fn display_key_value_name(
    locale: &str,
    key: &str,
    value: &str,
    options: &DisplayNameOptions,
) -> Result<Option<String>, IcuError> {
    query_display_name(locale, ffi::DISPLAY_KEY_VALUE, options, Some(key), value)
}

fn query_display_name(
    locale: &str,
    raw_kind: i32,
    options: &DisplayNameOptions,
    key: Option<&str>,
    code: &str,
) -> Result<Option<String>, IcuError> {
    let raw_style = match options.style {
        DisplayNameStyle::Long => ffi::DISPLAY_STYLE_LONG,
        DisplayNameStyle::Short => ffi::DISPLAY_STYLE_SHORT,
        DisplayNameStyle::Narrow => ffi::DISPLAY_STYLE_NARROW,
    };
    let raw_fallback = match options.fallback {
        DisplayNameFallback::Code => ffi::DISPLAY_FALLBACK_CODE,
        DisplayNameFallback::None => ffi::DISPLAY_FALLBACK_NONE,
    };
    let raw_lang_disp = match options.language_display {
        LanguageDisplay::Dialect => ffi::LANG_DISPLAY_DIALECT,
        LanguageDisplay::Standard => ffi::LANG_DISPLAY_STANDARD,
    };
    let (key_ptr, key_len) = match key {
        Some(k) => (ffi::bytes_ptr(k), k.len()),
        None => (std::ptr::null(), 0),
    };

    let mut out = U16BufGuard::new();
    // SAFETY: all input slices and `out.0` are valid for the synchronous FFI call.
    let status = unsafe {
        ffi::feather_icu_display_name(
            ffi::bytes_ptr(locale),
            locale.len(),
            raw_kind,
            raw_style,
            raw_fallback,
            raw_lang_disp,
            key_ptr,
            key_len,
            ffi::bytes_ptr(code),
            code.len(),
            &mut out.0,
        )
    };
    if status == ffi::FEATHER_ICU_NOT_FOUND {
        return Ok(None);
    }
    ffi::check_status(status)?;
    let s = out.to_string_lossy();
    Ok((!s.is_empty()).then_some(s))
}

/// Reusable `Intl.DisplayNames` helper bound to a validated canonical locale,
/// kind, and options.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DisplayNames {
    locale: String,
    kind: DisplayNameKind,
    options: DisplayNameOptions,
}

impl DisplayNames {
    /// Creates a new [`DisplayNames`] after validating and canonicalizing `locale`.
    pub fn new(
        locale: &str,
        kind: DisplayNameKind,
        options: DisplayNameOptions,
    ) -> Result<Self, IcuError> {
        let canonical = canonicalize_locale(locale)?;
        Ok(Self {
            locale: canonical,
            kind,
            options,
        })
    }

    /// Canonicalized BCP-47 locale tag.
    #[inline]
    #[must_use]
    pub fn locale(&self) -> &str {
        &self.locale
    }

    /// Resolves the localized display name for `code`.
    pub fn of(&self, code: &str) -> Result<Option<String>, IcuError> {
        display_name_with_options(&self.locale, self.kind, code, &self.options)
    }
}
