//! Low-level FFI declarations, status mapping, and RAII buffer guards for
//! `native/icu_bridge.cpp`.

use std::ffi::c_void;

use crate::IcuError;

// Status codes mirrored from `native/feather_icu.h`.
pub const FEATHER_ICU_OK: i32 = 0;
pub const FEATHER_ICU_UNAVAILABLE: i32 = 1;
pub const FEATHER_ICU_INVALID_ARGUMENT: i32 = 2;
pub const FEATHER_ICU_INVALID_LOCALE: i32 = 3;
pub const FEATHER_ICU_INVALID_TIMEZONE: i32 = 4;
pub const FEATHER_ICU_INPUT_TOO_LARGE: i32 = 5;
pub const FEATHER_ICU_OUTPUT_TOO_LARGE: i32 = 6;
pub const FEATHER_ICU_OUT_OF_MEMORY: i32 = 7;
pub const FEATHER_ICU_INTERNAL_ERROR: i32 = 8;
pub const FEATHER_ICU_NOT_FOUND: i32 = 9;

// Display name enum codes.
pub const DISPLAY_LANGUAGE: i32 = 0;
pub const DISPLAY_REGION: i32 = 1;
pub const DISPLAY_SCRIPT: i32 = 2;
pub const DISPLAY_CURRENCY: i32 = 3;
pub const DISPLAY_CALENDAR: i32 = 4;
pub const DISPLAY_LOCALE: i32 = 5;
pub const DISPLAY_KEY_VALUE: i32 = 6;

pub const DISPLAY_STYLE_LONG: i32 = 0;
pub const DISPLAY_STYLE_SHORT: i32 = 1;
pub const DISPLAY_STYLE_NARROW: i32 = 2;

pub const DISPLAY_FALLBACK_CODE: i32 = 0;
pub const DISPLAY_FALLBACK_NONE: i32 = 1;

pub const LANG_DISPLAY_DIALECT: i32 = 0;
pub const LANG_DISPLAY_STANDARD: i32 = 1;

// Collator codes.
pub const COLL_USAGE_SORT: i32 = 0;
pub const COLL_USAGE_SEARCH: i32 = 1;

pub const COLL_SENS_BASE: i32 = 0;
pub const COLL_SENS_ACCENT: i32 = 1;
pub const COLL_SENS_CASE: i32 = 2;
pub const COLL_SENS_VARIANT: i32 = 3;

pub const COLL_CASE_FALSE: i32 = 0;
pub const COLL_CASE_UPPER: i32 = 1;
pub const COLL_CASE_LOWER: i32 = 2;

// Plural codes.
pub const PLURAL_CARDINAL: i32 = 0;
pub const PLURAL_ORDINAL: i32 = 1;

// List format codes.
pub const LIST_CONJUNCTION: i32 = 0;
pub const LIST_DISJUNCTION: i32 = 1;
pub const LIST_UNIT: i32 = 2;

pub const LIST_WIDTH_LONG: i32 = 0;
pub const LIST_WIDTH_SHORT: i32 = 1;
pub const LIST_WIDTH_NARROW: i32 = 2;

// DateTime style codes.
pub const DT_STYLE_NONE: i32 = -1;
pub const DT_STYLE_FULL: i32 = 0;
pub const DT_STYLE_LONG: i32 = 1;
pub const DT_STYLE_MEDIUM: i32 = 2;
pub const DT_STYLE_SHORT: i32 = 3;

// Relative time codes.
pub const REL_STYLE_LONG: i32 = 0;
pub const REL_STYLE_SHORT: i32 = 1;
pub const REL_STYLE_NARROW: i32 = 2;

pub const REL_UNIT_YEAR: i32 = 0;
pub const REL_UNIT_QUARTER: i32 = 1;
pub const REL_UNIT_MONTH: i32 = 2;
pub const REL_UNIT_WEEK: i32 = 3;
pub const REL_UNIT_DAY: i32 = 4;
pub const REL_UNIT_HOUR: i32 = 5;
pub const REL_UNIT_MINUTE: i32 = 6;
pub const REL_UNIT_SECOND: i32 = 7;

// Segmenter granularity codes.
pub const GRAN_GRAPHEME: i32 = 0;
pub const GRAN_WORD: i32 = 1;
pub const GRAN_LINE: i32 = 2;
pub const GRAN_SENTENCE: i32 = 3;

// Field categories from ICU.
pub const UFIELD_CATEGORY_DATE: i32 = 1;
pub const UFIELD_CATEGORY_NUMBER: i32 = 2;
pub const UFIELD_CATEGORY_LIST: i32 = 3;
pub const UFIELD_CATEGORY_RELATIVE_DATETIME: i32 = 4;

/// Maximum UTF-16 code units we will allocate when encoding Rust inputs (16 MiB).
pub const MAX_INPUT_U16_UNITS: usize = 8 * 1024 * 1024;

#[repr(C)]
pub struct RawU16Buf {
    pub data: *mut u16,
    pub len: usize,
}

#[repr(C)]
pub struct RawU8Buf {
    pub data: *mut u8,
    pub len: usize,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct RawFieldPart {
    pub category: i32,
    pub field: i32,
    pub start: i32,
    pub end: i32,
}

#[repr(C)]
pub struct RawPartsBuf {
    pub data: *mut RawFieldPart,
    pub len: usize,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct RawSegment {
    pub start: i32,
    pub end: i32,
    pub rule_status: i32,
}

#[repr(C)]
pub struct RawSegmentBuf {
    pub data: *mut RawSegment,
    pub len: usize,
}

#[repr(C)]
pub struct RawStringList {
    pub items: *mut RawU16Buf,
    pub len: usize,
}

unsafe extern "C" {
    pub fn feather_icu_u16_free(buf: *mut RawU16Buf);
    pub fn feather_icu_u8_free(buf: *mut RawU8Buf);
    pub fn feather_icu_parts_free(buf: *mut RawPartsBuf);
    pub fn feather_icu_segments_free(buf: *mut RawSegmentBuf);
    pub fn feather_icu_string_list_free(list: *mut RawStringList);

    pub fn feather_icu_is_available() -> i32;
    pub fn feather_icu_version(out: *mut RawU8Buf) -> i32;
    pub fn feather_icu_tzdata_version(out: *mut RawU8Buf) -> i32;

    pub fn feather_icu_tz_local_id(out: *mut RawU16Buf) -> i32;
    pub fn feather_icu_tz_canonical_id(
        id: *const u16,
        len: usize,
        out_is_system: *mut i32,
        out: *mut RawU16Buf,
    ) -> i32;
    pub fn feather_icu_tz_available(canonical_only: i32, out: *mut RawStringList) -> i32;
    pub fn feather_icu_tz_open(
        id: *const u16,
        len: usize,
        out_handle: *mut *mut c_void,
        out_canonical_id: *mut RawU16Buf,
    ) -> i32;
    pub fn feather_icu_tz_close(handle: *mut c_void);
    pub fn feather_icu_tz_offset_for_utc(
        handle: *mut c_void,
        utc_ms: f64,
        out_raw_ms: *mut i32,
        out_dst_ms: *mut i32,
    ) -> i32;
    pub fn feather_icu_tz_offset_for_local(
        handle: *mut c_void,
        local_ms: f64,
        out_raw_ms: *mut i32,
        out_dst_ms: *mut i32,
    ) -> i32;
    pub fn feather_icu_tz_in_daylight(
        handle: *mut c_void,
        utc_ms: f64,
        out_in_dst: *mut i32,
    ) -> i32;
    pub fn feather_icu_tz_display_name(
        handle: *mut c_void,
        utc_ms: f64,
        locale: *const u8,
        locale_len: usize,
        short_style: i32,
        out: *mut RawU16Buf,
    ) -> i32;

    pub fn feather_icu_locale_default(out: *mut RawU8Buf) -> i32;
    pub fn feather_icu_locale_canonicalize(tag: *const u8, len: usize, out: *mut RawU8Buf) -> i32;
    pub fn feather_icu_locale_maximize(tag: *const u8, len: usize, out: *mut RawU8Buf) -> i32;
    pub fn feather_icu_locale_minimize(tag: *const u8, len: usize, out: *mut RawU8Buf) -> i32;
    pub fn feather_icu_display_name(
        locale: *const u8,
        locale_len: usize,
        kind: i32,
        style: i32,
        fallback: i32,
        lang_display: i32,
        key: *const u8,
        key_len: usize,
        code: *const u8,
        code_len: usize,
        out: *mut RawU16Buf,
    ) -> i32;

    pub fn feather_icu_collator_open(
        locale: *const u8,
        locale_len: usize,
        usage: i32,
        sensitivity: i32,
        ignore_punctuation: i32,
        numeric: i32,
        case_first: i32,
        out_handle: *mut *mut c_void,
    ) -> i32;
    pub fn feather_icu_collator_close(handle: *mut c_void);
    pub fn feather_icu_collator_compare_utf8(
        handle: *mut c_void,
        a: *const u8,
        a_len: usize,
        b: *const u8,
        b_len: usize,
        out_cmp: *mut i32,
    ) -> i32;
    pub fn feather_icu_collator_compare_utf16(
        handle: *mut c_void,
        a: *const u16,
        a_len: usize,
        b: *const u16,
        b_len: usize,
        out_cmp: *mut i32,
    ) -> i32;

    pub fn feather_icu_numfmt_open(
        locale: *const u8,
        locale_len: usize,
        skeleton: *const u16,
        skeleton_len: usize,
        out_handle: *mut *mut c_void,
    ) -> i32;
    pub fn feather_icu_numfmt_close(handle: *mut c_void);
    pub fn feather_icu_numfmt_format_double(
        handle: *mut c_void,
        value: f64,
        out_text: *mut RawU16Buf,
        out_parts: *mut RawPartsBuf,
    ) -> i32;
    pub fn feather_icu_numfmt_format_i64(
        handle: *mut c_void,
        value: i64,
        out_text: *mut RawU16Buf,
        out_parts: *mut RawPartsBuf,
    ) -> i32;
    pub fn feather_icu_numfmt_format_decimal(
        handle: *mut c_void,
        decimal_str: *const u8,
        decimal_len: usize,
        out_text: *mut RawU16Buf,
        out_parts: *mut RawPartsBuf,
    ) -> i32;

    pub fn feather_icu_plural_open(
        locale: *const u8,
        locale_len: usize,
        plural_type: i32,
        out_handle: *mut *mut c_void,
    ) -> i32;
    pub fn feather_icu_plural_close(handle: *mut c_void);
    pub fn feather_icu_plural_select(
        handle: *mut c_void,
        value: f64,
        out_keyword: *mut RawU16Buf,
    ) -> i32;

    pub fn feather_icu_listfmt_open(
        locale: *const u8,
        locale_len: usize,
        list_type: i32,
        width: i32,
        out_handle: *mut *mut c_void,
    ) -> i32;
    pub fn feather_icu_listfmt_close(handle: *mut c_void);
    pub fn feather_icu_listfmt_format(
        handle: *mut c_void,
        items: *const *const u16,
        item_lens: *const usize,
        count: usize,
        out_text: *mut RawU16Buf,
        out_parts: *mut RawPartsBuf,
    ) -> i32;

    pub fn feather_icu_dtfmt_open_skeleton(
        locale: *const u8,
        locale_len: usize,
        tz_id: *const u16,
        tz_id_len: usize,
        skeleton: *const u16,
        skeleton_len: usize,
        out_handle: *mut *mut c_void,
    ) -> i32;
    pub fn feather_icu_dtfmt_open_styles(
        locale: *const u8,
        locale_len: usize,
        tz_id: *const u16,
        tz_id_len: usize,
        date_style: i32,
        time_style: i32,
        out_handle: *mut *mut c_void,
    ) -> i32;
    pub fn feather_icu_dtfmt_open_pattern(
        locale: *const u8,
        locale_len: usize,
        tz_id: *const u16,
        tz_id_len: usize,
        pattern: *const u16,
        pattern_len: usize,
        out_handle: *mut *mut c_void,
    ) -> i32;
    pub fn feather_icu_dtfmt_close(handle: *mut c_void);
    pub fn feather_icu_dtfmt_format(
        handle: *mut c_void,
        utc_ms: f64,
        out_text: *mut RawU16Buf,
        out_parts: *mut RawPartsBuf,
    ) -> i32;

    pub fn feather_icu_reltime_open(
        locale: *const u8,
        locale_len: usize,
        style: i32,
        out_handle: *mut *mut c_void,
    ) -> i32;
    pub fn feather_icu_reltime_close(handle: *mut c_void);
    pub fn feather_icu_reltime_format(
        handle: *mut c_void,
        value: f64,
        unit: i32,
        numeric_always: i32,
        out_text: *mut RawU16Buf,
        out_parts: *mut RawPartsBuf,
    ) -> i32;

    pub fn feather_icu_segmenter_open(
        locale: *const u8,
        locale_len: usize,
        granularity: i32,
        out_handle: *mut *mut c_void,
    ) -> i32;
    pub fn feather_icu_segmenter_close(handle: *mut c_void);
    pub fn feather_icu_segmenter_segment(
        handle: *mut c_void,
        text: *const u16,
        text_len: usize,
        out_segments: *mut RawSegmentBuf,
    ) -> i32;
}

/// Maps a native status code to `Result<(), IcuError>`.
pub fn check_status(code: i32) -> Result<(), IcuError> {
    match code {
        FEATHER_ICU_OK => Ok(()),
        FEATHER_ICU_UNAVAILABLE => Err(IcuError::Unavailable),
        FEATHER_ICU_INVALID_ARGUMENT => Err(IcuError::InvalidArgument),
        FEATHER_ICU_INVALID_LOCALE => Err(IcuError::InvalidLocale),
        FEATHER_ICU_INVALID_TIMEZONE => Err(IcuError::InvalidTimeZone),
        FEATHER_ICU_INPUT_TOO_LARGE => Err(IcuError::InputTooLarge),
        FEATHER_ICU_OUTPUT_TOO_LARGE => Err(IcuError::OutputTooLarge),
        FEATHER_ICU_OUT_OF_MEMORY => Err(IcuError::OutOfMemory),
        FEATHER_ICU_NOT_FOUND => Err(IcuError::NotFound),
        FEATHER_ICU_INTERNAL_ERROR => Err(IcuError::Internal),
        _ => Err(IcuError::Internal),
    }
}

/// RAII guard for a `malloc`-owned UTF-16 buffer returned from C++.
pub struct U16BufGuard(pub RawU16Buf);

impl U16BufGuard {
    pub fn new() -> Self {
        Self(RawU16Buf {
            data: std::ptr::null_mut(),
            len: 0,
        })
    }

    pub fn as_slice(&self) -> &[u16] {
        if self.0.data.is_null() || self.0.len == 0 {
            return &[];
        }
        // SAFETY: native bridge guarantees `data` is non-null, aligned, and valid for `len` u16s.
        unsafe { std::slice::from_raw_parts(self.0.data, self.0.len) }
    }

    pub fn to_string_lossy(&self) -> String {
        String::from_utf16_lossy(self.as_slice())
    }
}

impl Drop for U16BufGuard {
    fn drop(&mut self) {
        // SAFETY: `self.0` was zero-initialized or populated by our C++ bridge.
        unsafe { feather_icu_u16_free(&mut self.0) };
    }
}

/// RAII guard for a `malloc`-owned UTF-8 buffer returned from C++.
pub struct U8BufGuard(pub RawU8Buf);

impl U8BufGuard {
    pub fn new() -> Self {
        Self(RawU8Buf {
            data: std::ptr::null_mut(),
            len: 0,
        })
    }

    pub fn as_slice(&self) -> &[u8] {
        if self.0.data.is_null() || self.0.len == 0 {
            return &[];
        }
        // SAFETY: native bridge guarantees `data` is non-null and valid for `len` bytes.
        unsafe { std::slice::from_raw_parts(self.0.data, self.0.len) }
    }

    pub fn to_string_lossy(&self) -> String {
        String::from_utf8_lossy(self.as_slice()).into_owned()
    }
}

impl Drop for U8BufGuard {
    fn drop(&mut self) {
        // SAFETY: `self.0` was zero-initialized or populated by our C++ bridge.
        unsafe { feather_icu_u8_free(&mut self.0) };
    }
}

/// RAII guard for a `malloc`-owned field-parts array returned from C++.
pub struct PartsBufGuard(pub RawPartsBuf);

impl PartsBufGuard {
    pub fn new() -> Self {
        Self(RawPartsBuf {
            data: std::ptr::null_mut(),
            len: 0,
        })
    }

    pub fn as_slice(&self) -> &[RawFieldPart] {
        if self.0.data.is_null() || self.0.len == 0 {
            return &[];
        }
        // SAFETY: native bridge guarantees `data` is non-null, aligned, and valid for `len` items.
        unsafe { std::slice::from_raw_parts(self.0.data, self.0.len) }
    }
}

impl Drop for PartsBufGuard {
    fn drop(&mut self) {
        // SAFETY: `self.0` was zero-initialized or populated by our C++ bridge.
        unsafe { feather_icu_parts_free(&mut self.0) };
    }
}

/// RAII guard for a `malloc`-owned segments array returned from C++.
pub struct SegmentBufGuard(pub RawSegmentBuf);

impl SegmentBufGuard {
    pub fn new() -> Self {
        Self(RawSegmentBuf {
            data: std::ptr::null_mut(),
            len: 0,
        })
    }

    pub fn as_slice(&self) -> &[RawSegment] {
        if self.0.data.is_null() || self.0.len == 0 {
            return &[];
        }
        // SAFETY: native bridge guarantees `data` is non-null, aligned, and valid for `len` items.
        unsafe { std::slice::from_raw_parts(self.0.data, self.0.len) }
    }
}

impl Drop for SegmentBufGuard {
    fn drop(&mut self) {
        // SAFETY: `self.0` was zero-initialized or populated by our C++ bridge.
        unsafe { feather_icu_segments_free(&mut self.0) };
    }
}

/// RAII guard for a `malloc`-owned list of UTF-16 strings returned from C++.
pub struct StringListGuard(pub RawStringList);

impl StringListGuard {
    pub fn new() -> Self {
        Self(RawStringList {
            items: std::ptr::null_mut(),
            len: 0,
        })
    }

    pub fn into_vec(self) -> Result<Vec<String>, IcuError> {
        if self.0.items.is_null() || self.0.len == 0 {
            return Ok(Vec::new());
        }
        let mut out = Vec::new();
        out.try_reserve(self.0.len)
            .map_err(|_| IcuError::OutOfMemory)?;
        // SAFETY: native bridge guarantees `items` is valid for `len` `RawU16Buf` entries.
        let slice = unsafe { std::slice::from_raw_parts(self.0.items, self.0.len) };
        for item in slice {
            if item.data.is_null() || item.len == 0 {
                out.push(String::new());
            } else {
                // SAFETY: each non-null item is valid for `item.len` u16 code units.
                let units = unsafe { std::slice::from_raw_parts(item.data, item.len) };
                out.push(String::from_utf16_lossy(units));
            }
        }
        Ok(out)
    }
}

impl Drop for StringListGuard {
    fn drop(&mut self) {
        // SAFETY: `self.0` was zero-initialized or populated by our C++ bridge.
        unsafe { feather_icu_string_list_free(&mut self.0) };
    }
}

/// Safe UTF-8 -> UTF-16 encoder with explicit size cap and fallible allocation.
pub fn encode_utf16_bounded(text: &str, max_units: usize) -> Result<Vec<u16>, IcuError> {
    let mut out = Vec::new();
    // Upper bound on UTF-16 code units is `text.len()` (every UTF-8 byte produces <= 1 UTF-16 unit).
    let cap_hint = text.len().min(max_units);
    out.try_reserve(cap_hint)
        .map_err(|_| IcuError::OutOfMemory)?;
    for unit in text.encode_utf16() {
        if out.len() >= max_units {
            return Err(IcuError::InputTooLarge);
        }
        out.push(unit);
    }
    Ok(out)
}

/// Helper to return a safe pointer for an empty or non-empty byte slice.
#[inline]
pub fn bytes_ptr(s: &str) -> *const u8 {
    if s.is_empty() {
        std::ptr::null()
    } else {
        s.as_ptr()
    }
}

/// Helper to return a safe pointer for an empty or non-empty u16 slice.
#[inline]
pub fn u16_ptr(s: &[u16]) -> *const u16 {
    if s.is_empty() {
        std::ptr::null()
    } else {
        s.as_ptr()
    }
}

/// Returns `true` if Windows' `System32\icu.dll` was loaded successfully.
pub fn is_available() -> bool {
    // SAFETY: pure read-only query with no pointer arguments.
    unsafe { feather_icu_is_available() != 0 }
}

/// Returns the ICU runtime version string (e.g. `"72.1.0.4"`).
pub fn version() -> Result<String, IcuError> {
    let mut buf = U8BufGuard::new();
    // SAFETY: `buf.0` is a valid destination struct.
    check_status(unsafe { feather_icu_version(&mut buf.0) })?;
    Ok(buf.to_string_lossy())
}

/// Returns the IANA TZDB data version embedded in ICU (e.g. `"2022g"`).
pub fn tzdata_version() -> Result<String, IcuError> {
    let mut buf = U8BufGuard::new();
    // SAFETY: `buf.0` is a valid destination struct.
    check_status(unsafe { feather_icu_tzdata_version(&mut buf.0) })?;
    Ok(buf.to_string_lossy())
}

// ---- Temporal / time-zone transitions ----
unsafe extern "C" {
    pub fn feather_icu_tz_transition(
        handle: *mut c_void,
        utc_ms: f64,
        direction: i32,
        out_found: *mut i32,
        out_ms: *mut f64,
    ) -> i32;
}
