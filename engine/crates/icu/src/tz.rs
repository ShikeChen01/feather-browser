//! Sandbox-safe IANA time zone lookups backed by Windows `System32\icu.dll`
//! and in-process Win32 dynamic timezone queries.
//!
//! Zero child processes are ever spawned. Every [`TimeZone`] instance is
//! thread-safe (`Send + Sync`), cheap to clone (`Arc`-backed), and uses the
//! exact `local_ms - utc_ms` sign convention expected by `feather-date` and
//! ECMA-262 `Date`.

use std::ffi::c_void;
use std::fmt;
use std::sync::Arc;

use crate::IcuError;
use crate::ffi::{self, StringListGuard, U16BufGuard};

const MAX_TZ_ID_UNITS: usize = 256;
const MS_PER_HOUR: f64 = 3_600_000.0;

struct TimeZoneInner {
    handle: *mut c_void,
    canonical_id: String,
}

// SAFETY: `TimeZoneHandle` in `icu_bridge.cpp` protects its internal `UCalendar*`
// with a per-handle `std::mutex`, so sharing across threads is race-free.
unsafe impl Send for TimeZoneInner {}
unsafe impl Sync for TimeZoneInner {}

impl Drop for TimeZoneInner {
    fn drop(&mut self) {
        // SAFETY: `self.handle` was created by `feather_icu_tz_open` and is closed once.
        unsafe { ffi::feather_icu_tz_close(self.handle) };
    }
}

/// An IANA time zone backed by Windows ICU's TZDB (`zoneinfo64.res`).
///
/// Offsets follow the ECMA-262 / `feather-date` convention:
/// `offset_ms = local_ms - utc_ms` (positive east of UTC, negative west of UTC).
#[derive(Clone)]
pub struct TimeZone {
    inner: Arc<TimeZoneInner>,
}

impl fmt::Debug for TimeZone {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TimeZone")
            .field("id", &self.inner.canonical_id)
            .finish()
    }
}

impl PartialEq for TimeZone {
    fn eq(&self, other: &Self) -> bool {
        self.inner.canonical_id == other.inner.canonical_id
    }
}

impl Eq for TimeZone {}

impl TimeZone {
    /// Detects the host's local time zone in-process (never spawns `reg.exe` or
    /// any child process) and opens its IANA TZDB calendar handle.
    pub fn local() -> Result<Self, IcuError> {
        let mut id_buf = U16BufGuard::new();
        // SAFETY: `id_buf.0` is a valid output buffer.
        ffi::check_status(unsafe { ffi::feather_icu_tz_local_id(&mut id_buf.0) })?;
        let local_id = id_buf.to_string_lossy();
        Self::from_iana(&local_id)
    }

    /// Validates `id` against ICU's IANA TZDB (supporting canonical IDs and
    /// standard IANA links such as `"UTC"`, `"US/Eastern"`, `"Asia/Calcutta"`,
    /// `"America/New_York"`, `"Asia/Kolkata"`, `"Australia/Lord_Howe"`,
    /// `"Europe/London"`) and returns a [`TimeZone`].
    pub fn from_iana(id: &str) -> Result<Self, IcuError> {
        if id.is_empty() || id.contains('\0') {
            return Err(IcuError::InvalidTimeZone);
        }
        let u16_id = ffi::encode_utf16_bounded(id, MAX_TZ_ID_UNITS)
            .map_err(|_| IcuError::InvalidTimeZone)?;
        let mut handle: *mut c_void = std::ptr::null_mut();
        let mut canon_buf = U16BufGuard::new();
        // SAFETY: `u16_id` lives for the duration of the call; output pointers are valid.
        ffi::check_status(unsafe {
            ffi::feather_icu_tz_open(
                ffi::u16_ptr(&u16_id),
                u16_id.len(),
                &mut handle,
                &mut canon_buf.0,
            )
        })?;
        if handle.is_null() {
            return Err(IcuError::Internal);
        }
        Ok(Self {
            inner: Arc::new(TimeZoneInner {
                handle,
                canonical_id: canon_buf.to_string_lossy(),
            }),
        })
    }

    /// The canonical IANA identifier for this time zone (e.g. `"America/New_York"`,
    /// `"Asia/Kolkata"`, `"Etc/UTC"`).
    #[inline]
    #[must_use]
    pub fn id(&self) -> &str {
        &self.inner.canonical_id
    }

    /// Signed offset from UTC in milliseconds (`local_ms - utc_ms`) at UTC
    /// instant `utc_ms`, including full historical DST transitions.
    ///
    /// Returns `f64::NAN` if `utc_ms` is non-finite or out of calendar range.
    #[must_use]
    pub fn offset_for_utc_ms(&self, utc_ms: f64) -> f64 {
        if !utc_ms.is_finite() {
            return f64::NAN;
        }
        let mut raw: i32 = 0;
        let mut dst: i32 = 0;
        // SAFETY: `self.inner.handle` is live and synchronized by internal mutex.
        let status = unsafe {
            ffi::feather_icu_tz_offset_for_utc(self.inner.handle, utc_ms, &mut raw, &mut dst)
        };
        if status != ffi::FEATHER_ICU_OK {
            return f64::NAN;
        }
        f64::from(raw) + f64::from(dst)
    }

    /// Alias matching `feather_date::TimeZone::offset_for_utc`.
    #[inline]
    #[must_use]
    pub fn offset_for_utc(&self, utc_ms: f64) -> f64 {
        self.offset_for_utc_ms(utc_ms)
    }

    /// Signed offset from UTC in milliseconds (`local_ms - utc_ms`) for a local
    /// wall-clock timestamp `local_ms`, using ECMA-262 `"compatible"`
    /// disambiguation (pre-transition offset for both spring-forward gaps and
    /// fall-back repeats).
    ///
    /// Uses `ucal_getTimeZoneOffsetFromLocal` directly, falling back to
    /// window probing if `ucal_getTimeZoneOffsetFromLocal` is unavailable on
    /// an older Windows build.
    #[must_use]
    pub fn offset_for_local_ms(&self, local_ms: f64) -> f64 {
        if !local_ms.is_finite() {
            return f64::NAN;
        }
        let mut raw: i32 = 0;
        let mut dst: i32 = 0;
        // SAFETY: `self.inner.handle` is live and mutex-protected.
        let status = unsafe {
            ffi::feather_icu_tz_offset_for_local(self.inner.handle, local_ms, &mut raw, &mut dst)
        };
        if status == ffi::FEATHER_ICU_OK {
            return f64::from(raw) + f64::from(dst);
        }
        derive_offset_for_local_fallback(local_ms, |u| self.offset_for_utc_ms(u))
    }

    /// Alias matching `feather_date::TimeZone::offset_for_local`.
    #[inline]
    #[must_use]
    pub fn offset_for_local(&self, local_ms: f64) -> f64 {
        self.offset_for_local_ms(local_ms)
    }

    /// Returns whether daylight saving time is active at `utc_ms`.
    #[must_use]
    pub fn is_daylight_time(&self, utc_ms: f64) -> Option<bool> {
        if !utc_ms.is_finite() {
            return None;
        }
        let mut in_dst: i32 = 0;
        // SAFETY: `self.inner.handle` is live and mutex-protected.
        let status =
            unsafe { ffi::feather_icu_tz_in_daylight(self.inner.handle, utc_ms, &mut in_dst) };
        (status == ffi::FEATHER_ICU_OK).then_some(in_dst != 0)
    }

    /// Long localized standard or daylight display name at `utc_ms`
    /// (e.g. `"Eastern Standard Time"` / `"Eastern Daylight Time"`).
    #[must_use]
    pub fn display_name(&self, utc_ms: f64, locale: &str) -> Option<String> {
        self.display_name_with_style(utc_ms, locale, false)
    }

    /// Localized display name at `utc_ms`, either long (`short = false`) or
    /// short (`short = true`, e.g. `"EST"` / `"EDT"`).
    #[must_use]
    pub fn display_name_with_style(
        &self,
        utc_ms: f64,
        locale: &str,
        short: bool,
    ) -> Option<String> {
        if !utc_ms.is_finite() || locale.is_empty() || locale.contains('\0') {
            return None;
        }
        let mut out = U16BufGuard::new();
        // SAFETY: `self.inner.handle` is live; `locale` and `out.0` are valid for the call.
        let status = unsafe {
            ffi::feather_icu_tz_display_name(
                self.inner.handle,
                utc_ms,
                ffi::bytes_ptr(locale),
                locale.len(),
                i32::from(short),
                &mut out.0,
            )
        };
        if status != ffi::FEATHER_ICU_OK {
            return None;
        }
        let name = out.to_string_lossy();
        (!name.is_empty()).then_some(name)
    }

    /// The first instant after (`next`) or before (`!next`) `utc_ms`,
    /// exclusive, at which the zone's UTC offset changes; `None` if there
    /// is none (or ICU cannot say). Transitions that change only the
    /// zone's names or its split between standard and daylight time are
    /// skipped.
    #[must_use]
    pub fn offset_transition_ms(&self, utc_ms: f64, next: bool) -> Option<f64> {
        if !utc_ms.is_finite() {
            return None;
        }
        let mut from = utc_ms;
        for _ in 0..64 {
            let mut found: i32 = 0;
            let mut when: f64 = 0.0;
            // SAFETY: `self.inner.handle` is live and mutex-protected; the
            // out-pointers are valid for the call.
            let status = unsafe {
                ffi::feather_icu_tz_transition(
                    self.inner.handle,
                    from,
                    i32::from(!next),
                    &mut found,
                    &mut when,
                )
            };
            if status != ffi::FEATHER_ICU_OK || found == 0 || !when.is_finite() || when == from {
                return None;
            }
            let before = self.offset_for_utc_ms(when - 1.0);
            let after = self.offset_for_utc_ms(when);
            if before != after {
                return Some(when);
            }
            from = when;
        }
        None
    }

    /// English long display name matching `feather_date::TimeZone::name_for_utc`.
    #[inline]
    #[must_use]
    pub fn name_for_utc(&self, utc_ms: f64) -> Option<String> {
        self.display_name(utc_ms, "en-US")
    }
}

/// Returns the canonical IANA timezone ID for `id` if it is a known system
/// timezone in ICU's TZDB (e.g. `"Asia/Calcutta"` -> `Some("Asia/Kolkata")`,
/// `"US/Eastern"` -> `Some("America/New_York")`), or `None` if unknown or
/// ICU is unavailable.
#[must_use]
pub fn canonical_timezone_id(id: &str) -> Option<String> {
    if id.is_empty() || id.contains('\0') {
        return None;
    }
    let u16_id = ffi::encode_utf16_bounded(id, MAX_TZ_ID_UNITS).ok()?;
    let mut is_system: i32 = 0;
    let mut out = U16BufGuard::new();
    // SAFETY: input slice and output pointers are valid for the call.
    let status = unsafe {
        ffi::feather_icu_tz_canonical_id(
            ffi::u16_ptr(&u16_id),
            u16_id.len(),
            &mut is_system,
            &mut out.0,
        )
    };
    if status != ffi::FEATHER_ICU_OK || is_system == 0 {
        return None;
    }
    let s = out.to_string_lossy();
    (!s.is_empty()).then_some(s)
}

/// Lists all canonical IANA time zones shipped in Windows' ICU TZDB.
///
/// Returns an empty `Vec` if `icu.dll` is unavailable.
#[must_use]
pub fn available_timezones() -> Vec<String> {
    try_available_timezones(true).unwrap_or_default()
}

/// Fallible enumeration of IANA time zones shipped in Windows' ICU TZDB.
///
/// When `canonical_only` is `true`, only canonical system zones are returned;
/// when `false`, legacy IANA links are also included.
pub fn try_available_timezones(canonical_only: bool) -> Result<Vec<String>, IcuError> {
    let mut list = StringListGuard::new();
    // SAFETY: `list.0` is a valid destination struct.
    ffi::check_status(unsafe {
        ffi::feather_icu_tz_available(i32::from(canonical_only), &mut list.0)
    })?;
    list.into_vec()
}

/// ECMA-262 `"compatible"` local-to-UTC fallback matching `feather_date::derive_offset_for_local`.
fn derive_offset_for_local_fallback<F: Fn(f64) -> f64>(local_ms: f64, offset_for_utc: F) -> f64 {
    if !local_ms.is_finite() {
        return f64::NAN;
    }
    let est_off = offset_for_utc(local_ms);
    if !est_off.is_finite() {
        return f64::NAN;
    }
    let u_est = local_ms - est_off;
    for &half_window in &[3.0 * MS_PER_HOUR, 24.0 * MS_PER_HOUR] {
        let off_before = offset_for_utc(u_est - half_window);
        let off_after = offset_for_utc(u_est + half_window);
        if off_before == off_after {
            let off_mid = offset_for_utc(local_ms - off_before);
            if off_mid == off_before {
                return off_before;
            }
            let u_mid = local_ms - off_mid;
            if offset_for_utc(u_mid) == off_mid {
                return off_mid;
            }
            continue;
        }
        let u1 = local_ms - off_before;
        let u2 = local_ms - off_after;
        let match_before = offset_for_utc(u1) == off_before;
        let match_after = offset_for_utc(u2) == off_after;
        match (match_before, match_after) {
            (true, _) | (false, false) => return off_before,
            (false, true) => return off_after,
        }
    }
    offset_for_utc(u_est)
}
