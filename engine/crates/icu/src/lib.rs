//! Feather engine: Windows `System32\icu.dll` platform binding.
//!
//! Dynamically resolves Windows' preinstalled ICU library (`icu.dll` via
//! `LoadLibraryExW(..., LOAD_LIBRARY_SEARCH_SYSTEM32)`) and Win32 dynamic
//! time-zone APIs to provide:
//! - Sandbox-safe IANA and host time zones with full historical DST rules
//!   (zero child processes ever spawned)
//! - BCP-47 locale canonicalization, likely subtags, and localized display names
//! - ECMA-402 `Intl` primitives: [`Collator`], [`NumberFormatter`],
//!   [`PluralRules`], [`ListFormatter`], [`DateTimeFormatter`],
//!   [`RelativeTimeFormatter`], and [`Segmenter`]
//!
//! All native output buffers are capped at 16 MiB and wrapped in RAII guards.
//! Every public handle is `Send + Sync` and never panics on untrusted input.

mod ffi;
pub mod format;
pub mod intl;
pub mod locale;
pub mod tz;

use std::fmt;

pub use format::{
    CaseFirst, Collator, CollatorOptions, CollatorUsage, CompactDisplay, CurrencyDisplay,
    CurrencySign, DateTimeFormatter, DateTimePart, DateTimePartKind, DateTimeStyle,
    FormattedDateTime, FormattedList, FormattedNumber, FormattedRelativeTime, Granularity,
    ListFormatter, ListPart, ListPartKind, ListStyle, ListType, Notation, NumberFormatOptions,
    NumberFormatter, NumberPart, NumberPartKind, NumberStyle, PluralCategory, PluralRules,
    PluralType, RelativeTimeFormatter, RelativeTimeNumeric, RelativeTimePart, RelativeTimeStyle,
    RelativeTimeUnit, Segment, Segmenter, Sensitivity, SignDisplay, UnitDisplay, UseGrouping,
};
pub use locale::{
    DisplayNameFallback, DisplayNameKind, DisplayNameOptions, DisplayNameStyle, DisplayNames,
    LanguageDisplay, canonicalize_locale, default_locale, display_key_value_name, display_name,
    display_name_with_options, icu_version, maximize_locale, minimize_locale, try_icu_version,
    tzdata_version,
};
pub use tz::{TimeZone, available_timezones, canonical_timezone_id, try_available_timezones};

/// Errors returned by `feather-icu` operations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IcuError {
    /// Windows' `System32\icu.dll` (or a required ICU export) is unavailable.
    Unavailable,
    /// An argument was invalid (e.g. non-finite timestamp, empty skeleton, invalid currency code).
    InvalidArgument,
    /// The BCP-47 locale tag was empty, oversized, contained NULs, or failed strict parsing.
    InvalidLocale,
    /// The time zone identifier is not a known IANA zone in ICU's TZDB.
    InvalidTimeZone,
    /// An input exceeded the crate's safety cap (16 MiB).
    InputTooLarge,
    /// An ICU output exceeded the crate's safety cap (16 MiB).
    OutputTooLarge,
    /// Memory allocation failed.
    OutOfMemory,
    /// A requested resource or display name was not found.
    NotFound,
    /// An unexpected ICU error occurred.
    Internal,
}

impl fmt::Display for IcuError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unavailable => f.write_str("Windows System32 icu.dll is unavailable"),
            Self::InvalidArgument => f.write_str("invalid ICU argument"),
            Self::InvalidLocale => f.write_str("invalid BCP-47 locale tag"),
            Self::InvalidTimeZone => f.write_str("invalid or unknown IANA time zone"),
            Self::InputTooLarge => f.write_str("input exceeds maximum allowed size"),
            Self::OutputTooLarge => f.write_str("ICU output exceeds maximum allowed size"),
            Self::OutOfMemory => f.write_str("out of memory"),
            Self::NotFound => f.write_str("ICU resource not found"),
            Self::Internal => f.write_str("internal ICU error"),
        }
    }
}

impl std::error::Error for IcuError {}

/// Returns `true` if Windows' `System32\icu.dll` was loaded successfully.
#[inline]
#[must_use]
pub fn is_available() -> bool {
    ffi::is_available()
}
