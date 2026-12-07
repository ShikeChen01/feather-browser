//! ECMA-402 extensions over `native/intl_ext.cpp`: CLDR resource data read
//! from ICU (alias tables, supplemental data), available locales and
//! keyword values, pattern generation and hour cycles, date-time
//! formatting from a pattern with a proleptic Gregorian calendar, date and
//! number ranges, plural rules over formatted numbers, locale case
//! mapping, week data.
//!
//! Text comes back as UTF-16 with the ICU field positions (UTF-16 indices),
//! which is what a JavaScript engine needs.

use std::ffi::c_void;

use crate::IcuError;
use crate::ffi::{
    PartsBufGuard, RawPartsBuf, RawStringList, RawU8Buf, RawU16Buf, StringListGuard, U8BufGuard,
    U16BufGuard, bytes_ptr, check_status, encode_utf16_bounded, u16_ptr,
};

unsafe extern "C" {
    fn feather_icu_res_pairs(
        bundle: *const u8,
        bundle_len: usize,
        path: *const u8,
        path_len: usize,
        out: *mut RawStringList,
    ) -> i32;
    fn feather_icu_locale_available(out: *mut RawStringList) -> i32;
    fn feather_icu_keyword_values(
        kind: i32,
        locale: *const u8,
        locale_len: usize,
        commonly_used: i32,
        out: *mut RawStringList,
    ) -> i32;
    fn feather_icu_numsys_default(
        locale: *const u8,
        locale_len: usize,
        out_name: *mut RawU8Buf,
        out_algorithmic: *mut i32,
    ) -> i32;
    fn feather_icu_dtpg_best_pattern(
        locale: *const u8,
        locale_len: usize,
        skeleton: *const u16,
        skeleton_len: usize,
        options: i32,
        out: *mut RawU16Buf,
    ) -> i32;
    fn feather_icu_dtpg_default_hour_cycle(
        locale: *const u8,
        locale_len: usize,
        out: *mut i32,
    ) -> i32;
    fn feather_icu_dtpg_field_display_name(
        locale: *const u8,
        locale_len: usize,
        field: i32,
        width: i32,
        out: *mut RawU16Buf,
    ) -> i32;
    fn feather_icu_styles_pattern(
        locale: *const u8,
        locale_len: usize,
        date_style: i32,
        time_style: i32,
        out: *mut RawU16Buf,
    ) -> i32;
    fn feather_icu_dtfmt2_open(
        locale: *const u8,
        locale_len: usize,
        tz: *const u16,
        tz_len: usize,
        pattern: *const u16,
        pattern_len: usize,
        out_handle: *mut *mut c_void,
    ) -> i32;
    fn feather_icu_dtfmt2_close(handle: *mut c_void);
    fn feather_icu_dtfmt2_calendar(handle: *mut c_void, out: *mut RawU8Buf) -> i32;
    fn feather_icu_dtfmt2_format(
        handle: *mut c_void,
        utc_ms: f64,
        out_text: *mut RawU16Buf,
        out_parts: *mut RawPartsBuf,
    ) -> i32;
    fn feather_icu_dtitv_open(
        locale: *const u8,
        locale_len: usize,
        tz: *const u16,
        tz_len: usize,
        skeleton: *const u16,
        skeleton_len: usize,
        out_handle: *mut *mut c_void,
    ) -> i32;
    fn feather_icu_dtitv_close(handle: *mut c_void);
    fn feather_icu_dtitv_format(
        handle: *mut c_void,
        from_ms: f64,
        to_ms: f64,
        out_text: *mut RawU16Buf,
        out_parts: *mut RawPartsBuf,
    ) -> i32;
    fn feather_icu_numrange_open(
        locale: *const u8,
        locale_len: usize,
        skeleton: *const u16,
        skeleton_len: usize,
        out_handle: *mut *mut c_void,
    ) -> i32;
    fn feather_icu_numrange_close(handle: *mut c_void);
    fn feather_icu_numrange_format(
        handle: *mut c_void,
        first: *const u8,
        first_len: usize,
        second: *const u8,
        second_len: usize,
        out_text: *mut RawU16Buf,
        out_parts: *mut RawPartsBuf,
    ) -> i32;
    fn feather_icu_plural2_open(
        locale: *const u8,
        locale_len: usize,
        kind: i32,
        skeleton: *const u16,
        skeleton_len: usize,
        out_handle: *mut *mut c_void,
    ) -> i32;
    fn feather_icu_plural2_close(handle: *mut c_void);
    fn feather_icu_plural2_select(
        handle: *mut c_void,
        decimal: *const u8,
        decimal_len: usize,
        out: *mut RawU16Buf,
    ) -> i32;
    fn feather_icu_plural2_select_formatted(
        handle: *mut c_void,
        decimal: *const u8,
        decimal_len: usize,
        out_keyword: *mut RawU16Buf,
        out_formatted: *mut RawU16Buf,
    ) -> i32;
    fn feather_icu_plural2_keywords(handle: *mut c_void, out: *mut RawStringList) -> i32;
    fn feather_icu_case_map(
        locale: *const u8,
        locale_len: usize,
        text: *const u16,
        text_len: usize,
        upper: i32,
        out: *mut RawU16Buf,
    ) -> i32;
    fn feather_icu_currency_digits(code: *const u16, code_len: usize, out: *mut i32) -> i32;
    fn feather_icu_week_info(
        locale: *const u8,
        locale_len: usize,
        out_first_day: *mut i32,
        out_minimal_days: *mut i32,
        out_weekend_mask: *mut i32,
    ) -> i32;
    fn feather_icu_character_orientation(
        locale: *const u8,
        locale_len: usize,
        out: *mut i32,
    ) -> i32;
    fn feather_icu_cal_year_info(
        kind: i32,
        year: i32,
        out_start_day: *mut i64,
        out_month_count: *mut u8,
        out_leap_month: *mut u8,
        out_lengths_mask: *mut u16,
    ) -> i32;
}

const MAX_SKELETON_UNITS: usize = 4096;

/// One ICU field position in formatted UTF-16 text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Field {
    /// `UFieldCategory` (1 date, 2 number, 0x1005 date-interval span,
    /// 0x1002 number-range span, ...).
    pub category: i32,
    /// The field of that category (`UDateFormatField`, `UNumberFormatFields`,
    /// or the span index 0 / 1).
    pub field: i32,
    /// UTF-16 start index.
    pub start: usize,
    /// UTF-16 end index (exclusive).
    pub end: usize,
}

/// Formatted UTF-16 text and its field positions.
#[derive(Clone, Debug, Default)]
pub struct Formatted {
    pub text: Vec<u16>,
    pub fields: Vec<Field>,
}

fn take_formatted(text: &U16BufGuard, parts: &PartsBufGuard) -> Formatted {
    let text: Vec<u16> = text.as_slice().to_vec();
    let len = text.len();
    let fields = parts
        .as_slice()
        .iter()
        .map(|p| {
            let start = usize::try_from(p.start).unwrap_or(0).min(len);
            let end = usize::try_from(p.end).unwrap_or(start).clamp(start, len);
            Field {
                category: p.category,
                field: p.field,
                start,
                end,
            }
        })
        .collect();
    Formatted { text, fields }
}

fn locale_ok(locale: &str) -> Result<(), IcuError> {
    if locale.len() > 1024 || !locale.is_ascii() || locale.contains('\0') {
        return Err(IcuError::InvalidLocale);
    }
    Ok(())
}

/// The items of the ICU resource `path` (keys separated by `/`) of the
/// bundle `bundle` of ICU's own data (`"metadata"`, `"supplementalData"`,
/// `"likelySubtags"`, `"keyTypeData"`, ...), as `[key, value, key, value,
/// ...]`: a string item is its value, an integer its decimal digits, an
/// alias table its `replacement`, an array of strings the strings joined
/// with spaces. A path naming a single string gives `[value]`.
pub fn resource_pairs(bundle: &str, path: &str) -> Result<Vec<String>, IcuError> {
    if bundle.len() > 64 || path.len() > 256 || !bundle.is_ascii() || !path.is_ascii() {
        return Err(IcuError::InvalidArgument);
    }
    let mut list = StringListGuard::new();
    // SAFETY: the strings live for the call; `list.0` is a valid destination.
    check_status(unsafe {
        feather_icu_res_pairs(
            bytes_ptr(bundle),
            bundle.len(),
            bytes_ptr(path),
            path.len(),
            &mut list.0,
        )
    })?;
    list.into_vec()
}

/// The locales ICU has data for, as BCP 47 tags.
pub fn available_locales() -> Result<Vec<String>, IcuError> {
    let mut list = StringListGuard::new();
    // SAFETY: `list.0` is a valid destination.
    check_status(unsafe { feather_icu_locale_available(&mut list.0) })?;
    list.into_vec()
}

/// What [`keyword_values`] lists.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeywordKind {
    /// Calendars for a locale (ICU names: `gregorian`, `japanese`, ...).
    Calendar,
    /// Collations for a locale (`standard`, `phonebk`, ...).
    Collation,
    /// Currencies for a locale.
    Currency,
    /// Every numbering system ICU knows (locale ignored).
    AllNumberingSystems,
    /// Every current ISO 4217 currency (locale ignored).
    AllCurrencies,
    /// Every collation type (locale ignored).
    AllCollations,
    /// The time zones of the region given as `locale`.
    CountryTimeZones,
}

/// The values of a locale keyword, in ICU's (legacy) spelling; with
/// `commonly_used`, only the preferred ones, the default first.
pub fn keyword_values(
    kind: KeywordKind,
    locale: &str,
    commonly_used: bool,
) -> Result<Vec<String>, IcuError> {
    locale_ok(locale)?;
    let code = match kind {
        KeywordKind::Calendar => 0,
        KeywordKind::Collation => 1,
        KeywordKind::Currency => 2,
        KeywordKind::AllNumberingSystems => 3,
        KeywordKind::AllCurrencies => 4,
        KeywordKind::AllCollations => 5,
        KeywordKind::CountryTimeZones => 6,
    };
    let mut list = StringListGuard::new();
    // SAFETY: `locale` lives for the call; `list.0` is a valid destination.
    check_status(unsafe {
        feather_icu_keyword_values(
            code,
            bytes_ptr(locale),
            locale.len(),
            i32::from(commonly_used),
            &mut list.0,
        )
    })?;
    list.into_vec()
}

/// The default numbering system of `locale` and whether it is algorithmic.
pub fn default_numbering_system(locale: &str) -> Result<(String, bool), IcuError> {
    locale_ok(locale)?;
    let mut name = U8BufGuard::new();
    let mut algorithmic = 0i32;
    // SAFETY: valid inputs and destinations for the call.
    check_status(unsafe {
        feather_icu_numsys_default(
            bytes_ptr(locale),
            locale.len(),
            &mut name.0,
            &mut algorithmic,
        )
    })?;
    Ok((name.to_string_lossy(), algorithmic != 0))
}

/// `UDATPG_MATCH_HOUR_FIELD_LENGTH`.
pub const MATCH_HOUR_FIELD_LENGTH: i32 = 1 << 11;
/// `UDATPG_MATCH_ALL_FIELDS_LENGTH`.
pub const MATCH_ALL_FIELDS_LENGTH: i32 = (1 << 16) - 1;

/// The best pattern of `locale` for the skeleton (`udatpg_getBestPatternWithOptions`).
pub fn best_pattern(locale: &str, skeleton: &str, options: i32) -> Result<String, IcuError> {
    locale_ok(locale)?;
    let skel = encode_utf16_bounded(skeleton, MAX_SKELETON_UNITS)?;
    if skel.is_empty() {
        return Err(IcuError::InvalidArgument);
    }
    let mut out = U16BufGuard::new();
    // SAFETY: valid inputs and destination for the call.
    check_status(unsafe {
        feather_icu_dtpg_best_pattern(
            bytes_ptr(locale),
            locale.len(),
            u16_ptr(&skel),
            skel.len(),
            options,
            &mut out.0,
        )
    })?;
    Ok(out.to_string_lossy())
}

/// The default hour cycle of `locale`: 0 `h11`, 1 `h12`, 2 `h23`, 3 `h24`.
pub fn default_hour_cycle(locale: &str) -> Result<i32, IcuError> {
    locale_ok(locale)?;
    let mut out = -1i32;
    // SAFETY: valid inputs and destination for the call.
    check_status(unsafe {
        feather_icu_dtpg_default_hour_cycle(bytes_ptr(locale), locale.len(), &mut out)
    })?;
    Ok(out)
}

/// The display name of a date-time field (`UDateTimePatternField` 0..=15)
/// in width 0 wide, 1 abbreviated, 2 narrow.
pub fn field_display_name(locale: &str, field: i32, width: i32) -> Result<String, IcuError> {
    locale_ok(locale)?;
    let mut out = U16BufGuard::new();
    // SAFETY: valid inputs and destination for the call.
    check_status(unsafe {
        feather_icu_dtpg_field_display_name(
            bytes_ptr(locale),
            locale.len(),
            field,
            width,
            &mut out.0,
        )
    })?;
    Ok(out.to_string_lossy())
}

/// The pattern of the date and time styles (0 full .. 3 short, -1 none).
pub fn styles_pattern(locale: &str, date_style: i32, time_style: i32) -> Result<String, IcuError> {
    locale_ok(locale)?;
    let mut out = U16BufGuard::new();
    // SAFETY: valid inputs and destination for the call.
    check_status(unsafe {
        feather_icu_styles_pattern(
            bytes_ptr(locale),
            locale.len(),
            date_style,
            time_style,
            &mut out.0,
        )
    })?;
    Ok(out.to_string_lossy())
}

/// A date-time formatter made from a pattern, in a time zone (an IANA name
/// or a custom `GMT+hh:mm`), with a proleptic Gregorian calendar.
pub struct PatternFormatter {
    handle: *mut c_void,
}

// SAFETY: the native handle serializes its `UDateFormat` with a mutex.
unsafe impl Send for PatternFormatter {}
// SAFETY: as above.
unsafe impl Sync for PatternFormatter {}

impl Drop for PatternFormatter {
    fn drop(&mut self) {
        // SAFETY: made by `feather_icu_dtfmt2_open`, closed once.
        unsafe { feather_icu_dtfmt2_close(self.handle) };
    }
}

impl std::fmt::Debug for PatternFormatter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PatternFormatter")
    }
}

impl PatternFormatter {
    /// Opens a formatter for `locale` (BCP 47, keywords such as `-u-ca-`
    /// and `-u-nu-` included), `time_zone` and `pattern`.
    pub fn new(locale: &str, time_zone: &str, pattern: &str) -> Result<Self, IcuError> {
        locale_ok(locale)?;
        let tz = encode_utf16_bounded(time_zone, 256)?;
        let pat = encode_utf16_bounded(pattern, MAX_SKELETON_UNITS)?;
        if tz.is_empty() || pat.is_empty() {
            return Err(IcuError::InvalidArgument);
        }
        let mut handle: *mut c_void = std::ptr::null_mut();
        // SAFETY: inputs live for the call; `handle` is a valid destination.
        check_status(unsafe {
            feather_icu_dtfmt2_open(
                bytes_ptr(locale),
                locale.len(),
                u16_ptr(&tz),
                tz.len(),
                u16_ptr(&pat),
                pat.len(),
                &mut handle,
            )
        })?;
        if handle.is_null() {
            return Err(IcuError::Internal);
        }
        Ok(Self { handle })
    }

    /// The ICU type of the calendar in use (`gregorian`, `japanese`, ...).
    pub fn calendar(&self) -> Result<String, IcuError> {
        let mut out = U8BufGuard::new();
        // SAFETY: the handle is live; `out.0` is a valid destination.
        check_status(unsafe { feather_icu_dtfmt2_calendar(self.handle, &mut out.0) })?;
        Ok(out.to_string_lossy())
    }

    /// Formats the instant `utc_ms` (finite).
    pub fn format(&self, utc_ms: f64) -> Result<Formatted, IcuError> {
        if !utc_ms.is_finite() {
            return Err(IcuError::InvalidArgument);
        }
        let mut text = U16BufGuard::new();
        let mut parts = PartsBufGuard::new();
        // SAFETY: the handle is live; destinations are valid.
        check_status(unsafe {
            feather_icu_dtfmt2_format(self.handle, utc_ms, &mut text.0, &mut parts.0)
        })?;
        Ok(take_formatted(&text, &parts))
    }
}

/// A date interval formatter (`udtitvfmt`) for a skeleton.
pub struct IntervalFormatter {
    handle: *mut c_void,
}

// SAFETY: the native handle serializes its formatter with a mutex.
unsafe impl Send for IntervalFormatter {}
// SAFETY: as above.
unsafe impl Sync for IntervalFormatter {}

impl Drop for IntervalFormatter {
    fn drop(&mut self) {
        // SAFETY: made by `feather_icu_dtitv_open`, closed once.
        unsafe { feather_icu_dtitv_close(self.handle) };
    }
}

impl std::fmt::Debug for IntervalFormatter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("IntervalFormatter")
    }
}

impl IntervalFormatter {
    /// Opens an interval formatter for `locale`, `time_zone` and `skeleton`.
    pub fn new(locale: &str, time_zone: &str, skeleton: &str) -> Result<Self, IcuError> {
        locale_ok(locale)?;
        let tz = encode_utf16_bounded(time_zone, 256)?;
        let skel = encode_utf16_bounded(skeleton, MAX_SKELETON_UNITS)?;
        if tz.is_empty() || skel.is_empty() {
            return Err(IcuError::InvalidArgument);
        }
        let mut handle: *mut c_void = std::ptr::null_mut();
        // SAFETY: inputs live for the call; `handle` is a valid destination.
        check_status(unsafe {
            feather_icu_dtitv_open(
                bytes_ptr(locale),
                locale.len(),
                u16_ptr(&tz),
                tz.len(),
                u16_ptr(&skel),
                skel.len(),
                &mut handle,
            )
        })?;
        if handle.is_null() {
            return Err(IcuError::Internal);
        }
        Ok(Self { handle })
    }

    /// Formats the range `[from_ms, to_ms]`. Span fields (category 0x1001)
    /// say which part comes from which end.
    pub fn format(&self, from_ms: f64, to_ms: f64) -> Result<Formatted, IcuError> {
        if !from_ms.is_finite() || !to_ms.is_finite() {
            return Err(IcuError::InvalidArgument);
        }
        let mut text = U16BufGuard::new();
        let mut parts = PartsBufGuard::new();
        // SAFETY: the handle is live; destinations are valid.
        check_status(unsafe {
            feather_icu_dtitv_format(self.handle, from_ms, to_ms, &mut text.0, &mut parts.0)
        })?;
        Ok(take_formatted(&text, &parts))
    }
}

/// A number range formatter (`unumrf`) for a skeleton.
pub struct NumberRangeFormatter {
    handle: *mut c_void,
}

// SAFETY: ICU's number range formatters are immutable and thread-safe.
unsafe impl Send for NumberRangeFormatter {}
// SAFETY: as above.
unsafe impl Sync for NumberRangeFormatter {}

impl Drop for NumberRangeFormatter {
    fn drop(&mut self) {
        // SAFETY: made by `feather_icu_numrange_open`, closed once.
        unsafe { feather_icu_numrange_close(self.handle) };
    }
}

impl std::fmt::Debug for NumberRangeFormatter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("NumberRangeFormatter")
    }
}

impl NumberRangeFormatter {
    /// Opens a range formatter for `locale` and a number skeleton.
    pub fn new(locale: &str, skeleton: &str) -> Result<Self, IcuError> {
        locale_ok(locale)?;
        let skel = encode_utf16_bounded(skeleton, MAX_SKELETON_UNITS)?;
        let mut handle: *mut c_void = std::ptr::null_mut();
        // SAFETY: inputs live for the call; `handle` is a valid destination.
        check_status(unsafe {
            feather_icu_numrange_open(
                bytes_ptr(locale),
                locale.len(),
                u16_ptr(&skel),
                skel.len(),
                &mut handle,
            )
        })?;
        if handle.is_null() {
            return Err(IcuError::Internal);
        }
        Ok(Self { handle })
    }

    /// Formats the range between two decimal numbers (ICU decimal syntax).
    /// Span fields (category 0x1002) mark the two ends.
    pub fn format(&self, first: &str, second: &str) -> Result<Formatted, IcuError> {
        if first.is_empty() || second.is_empty() || first.len() > 4096 || second.len() > 4096 {
            return Err(IcuError::InvalidArgument);
        }
        let mut text = U16BufGuard::new();
        let mut parts = PartsBufGuard::new();
        // SAFETY: the handle is live; inputs and destinations are valid.
        check_status(unsafe {
            feather_icu_numrange_format(
                self.handle,
                bytes_ptr(first),
                first.len(),
                bytes_ptr(second),
                second.len(),
                &mut text.0,
                &mut parts.0,
            )
        })?;
        Ok(take_formatted(&text, &parts))
    }
}

/// Plural rules that select on a number as a number skeleton formats it
/// (so that `minimumFractionDigits` and the like are taken into account).
pub struct PluralSelector {
    handle: *mut c_void,
}

// SAFETY: plural rules and number formatters are immutable in ICU.
unsafe impl Send for PluralSelector {}
// SAFETY: as above.
unsafe impl Sync for PluralSelector {}

impl Drop for PluralSelector {
    fn drop(&mut self) {
        // SAFETY: made by `feather_icu_plural2_open`, closed once.
        unsafe { feather_icu_plural2_close(self.handle) };
    }
}

impl std::fmt::Debug for PluralSelector {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PluralSelector")
    }
}

impl PluralSelector {
    /// Opens cardinal (or `ordinal`) rules for `locale` and a skeleton.
    pub fn new(locale: &str, ordinal: bool, skeleton: &str) -> Result<Self, IcuError> {
        locale_ok(locale)?;
        let skel = encode_utf16_bounded(skeleton, MAX_SKELETON_UNITS)?;
        let mut handle: *mut c_void = std::ptr::null_mut();
        // SAFETY: inputs live for the call; `handle` is a valid destination.
        check_status(unsafe {
            feather_icu_plural2_open(
                bytes_ptr(locale),
                locale.len(),
                i32::from(ordinal),
                u16_ptr(&skel),
                skel.len(),
                &mut handle,
            )
        })?;
        if handle.is_null() {
            return Err(IcuError::Internal);
        }
        Ok(Self { handle })
    }

    /// The plural category of the decimal number `decimal`.
    pub fn select(&self, decimal: &str) -> Result<String, IcuError> {
        if decimal.is_empty() || decimal.len() > 4096 {
            return Err(IcuError::InvalidArgument);
        }
        let mut out = U16BufGuard::new();
        // SAFETY: the handle is live; inputs and destination are valid.
        check_status(unsafe {
            feather_icu_plural2_select(self.handle, bytes_ptr(decimal), decimal.len(), &mut out.0)
        })?;
        Ok(out.to_string_lossy())
    }

    /// The plural category and formatted UTF-16 text of `decimal`.
    pub fn select_with_formatted(&self, decimal: &str) -> Result<(String, Vec<u16>), IcuError> {
        if decimal.is_empty() || decimal.len() > 4096 {
            return Err(IcuError::InvalidArgument);
        }
        let mut keyword = U16BufGuard::new();
        let mut formatted = U16BufGuard::new();
        // SAFETY: the handle is live; inputs and destinations are valid.
        check_status(unsafe {
            feather_icu_plural2_select_formatted(
                self.handle,
                bytes_ptr(decimal),
                decimal.len(),
                &mut keyword.0,
                &mut formatted.0,
            )
        })?;
        Ok((keyword.to_string_lossy(), formatted.as_slice().to_vec()))
    }

    /// The categories the rules use.
    pub fn keywords(&self) -> Result<Vec<String>, IcuError> {
        let mut list = StringListGuard::new();
        // SAFETY: the handle is live; `list.0` is a valid destination.
        check_status(unsafe { feather_icu_plural2_keywords(self.handle, &mut list.0) })?;
        list.into_vec()
    }
}

/// Upper- or lower-cases UTF-16 text by the rules of `locale`.
pub fn case_map(locale: &str, text: &[u16], upper: bool) -> Result<Vec<u16>, IcuError> {
    locale_ok(locale)?;
    if text.is_empty() {
        return Ok(Vec::new());
    }
    let mut out = U16BufGuard::new();
    // SAFETY: inputs live for the call; `out.0` is a valid destination.
    check_status(unsafe {
        feather_icu_case_map(
            bytes_ptr(locale),
            locale.len(),
            u16_ptr(text),
            text.len(),
            i32::from(upper),
            &mut out.0,
        )
    })?;
    Ok(out.as_slice().to_vec())
}

/// The default number of fraction digits of an ISO 4217 currency.
pub fn currency_digits(code: &str) -> Result<i32, IcuError> {
    let units = encode_utf16_bounded(code, 3)?;
    if units.len() != 3 {
        return Err(IcuError::InvalidArgument);
    }
    let mut out = 2i32;
    // SAFETY: `units` is 3 code units; `out` is a valid destination.
    check_status(unsafe { feather_icu_currency_digits(units.as_ptr(), 3, &mut out) })?;
    Ok(out)
}

/// Week data of `locale`: first day (1 Sunday .. 7 Saturday), minimal days
/// in the first week, and the weekend as a bit mask (bit `d` for day `d`).
pub fn week_info(locale: &str) -> Result<(i32, i32, i32), IcuError> {
    locale_ok(locale)?;
    let (mut first, mut minimal, mut weekend) = (1i32, 1i32, 0i32);
    // SAFETY: valid inputs and destinations for the call.
    check_status(unsafe {
        feather_icu_week_info(
            bytes_ptr(locale),
            locale.len(),
            &mut first,
            &mut minimal,
            &mut weekend,
        )
    })?;
    Ok((first, minimal, weekend))
}

/// The character orientation of `locale`: 0 left-to-right, 1 right-to-left.
pub fn character_orientation(locale: &str) -> Result<i32, IcuError> {
    locale_ok(locale)?;
    let mut out = 0i32;
    // SAFETY: valid inputs and destination for the call.
    check_status(unsafe {
        feather_icu_character_orientation(bytes_ptr(locale), locale.len(), &mut out)
    })?;
    Ok(out)
}

/// Non-ISO observational / astronomical calendars queried from ICU.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CalendarKind {
    Chinese,
    Dangi,
    IslamicUmalqura,
}

/// Month layout of a single arithmetic year in an ICU lunar/lunisolar calendar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CalendarYearInfo {
    /// Epoch days since 1970-01-01 of ordinal month 1, day 1.
    pub start_day: i64,
    /// Number of months in the year (12 or 13).
    pub month_count: u8,
    /// 0 if no leap month, or `1..=12` for `M<n>L` placed right after `M<n>`.
    pub leap_month: u8,
    /// Bit `i` (0-based ordinal month) is `1` for 30 days, `0` for 29 days.
    pub lengths_mask: u16,
}

/// Queries ICU for the month layout of one arithmetic year in `kind`.
pub fn calendar_year_info(kind: CalendarKind, year: i32) -> Result<CalendarYearInfo, IcuError> {
    if !(-300_000..=300_000).contains(&year) {
        return Err(IcuError::InvalidArgument);
    }
    let code = match kind {
        CalendarKind::Chinese => 0,
        CalendarKind::Dangi => 1,
        CalendarKind::IslamicUmalqura => 2,
    };
    let mut start_day = 0i64;
    let mut month_count = 0u8;
    let mut leap_month = 0u8;
    let mut lengths_mask = 0u16;
    // SAFETY: valid output pointers.
    check_status(unsafe {
        feather_icu_cal_year_info(
            code,
            year,
            &mut start_day,
            &mut month_count,
            &mut leap_month,
            &mut lengths_mask,
        )
    })?;
    Ok(CalendarYearInfo {
        start_day,
        month_count,
        leap_month,
        lengths_mask,
    })
}

impl crate::NumberFormatter {
    /// Formats a double (ICU's shortest decimal of it), as UTF-16 with
    /// the field positions.
    pub fn format_f64_raw(&self, value: f64) -> Result<Formatted, IcuError> {
        let mut text = U16BufGuard::new();
        let mut parts = PartsBufGuard::new();
        // SAFETY: the handle is live; destinations are valid.
        check_status(unsafe {
            crate::ffi::feather_icu_numfmt_format_double(
                self.handle,
                value,
                &mut text.0,
                &mut parts.0,
            )
        })?;
        Ok(take_formatted(&text, &parts))
    }

    /// Formats a decimal number (`-12.5e3`, `Infinity`, `NaN`), as UTF-16
    /// with the field positions.
    pub fn format_decimal_raw(&self, decimal: &str) -> Result<Formatted, IcuError> {
        if decimal.is_empty() || decimal.len() > 4096 {
            return Err(IcuError::InvalidArgument);
        }
        let mut text = U16BufGuard::new();
        let mut parts = PartsBufGuard::new();
        // SAFETY: the handle is live; input and destinations are valid.
        check_status(unsafe {
            crate::ffi::feather_icu_numfmt_format_decimal(
                self.handle,
                bytes_ptr(decimal),
                decimal.len(),
                &mut text.0,
                &mut parts.0,
            )
        })?;
        Ok(take_formatted(&text, &parts))
    }
}

impl crate::Segmenter {
    /// Segments UTF-16 text (lone surrogates included): the boundaries as
    /// `(start, end, rule_status)` in code units, in order.
    pub fn segment_utf16(&self, text: &[u16]) -> Result<Vec<(usize, usize, i32)>, IcuError> {
        if text.is_empty() {
            return Ok(Vec::new());
        }
        if text.len() > crate::ffi::MAX_INPUT_U16_UNITS {
            return Err(IcuError::InputTooLarge);
        }
        let mut raw = crate::ffi::SegmentBufGuard::new();
        // SAFETY: the handle is live (mutex-guarded in C++); `text` outlives the call.
        check_status(unsafe {
            crate::ffi::feather_icu_segmenter_segment(self.handle, u16_ptr(text), text.len(), &mut raw.0)
        })?;
        let total = text.len();
        let mut out = Vec::new();
        out.try_reserve(raw.as_slice().len())
            .map_err(|_| IcuError::OutOfMemory)?;
        for seg in raw.as_slice() {
            let start = usize::try_from(seg.start).unwrap_or(0).min(total);
            let end = usize::try_from(seg.end).unwrap_or(start).clamp(start, total);
            if end > start {
                out.push((start, end, seg.rule_status));
            }
        }
        Ok(out)
    }
}
