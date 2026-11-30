# `feather-icu`

Windows `System32\icu.dll` platform binding for the Feather browser engine.
Provides sandbox-safe IANA/local time zone lookups and ECMA-402 `Intl`
primitives with zero third-party runtime dependencies and zero child processes.

## Architecture

- **Dynamic OS binding (`native/icu_bridge.cpp`, `native/feather_icu.h`):**
  Loads `icu.dll` once via `LoadLibraryExW(L"icu.dll", nullptr, LOAD_LIBRARY_SEARCH_SYSTEM32)`
  under `std::call_once` and resolves all C entry points dynamically. This
  avoids coupling to a specific Windows SDK `icu.h`/`icu.lib` version, protects
  against DLL search-order hijacking, and returns `IcuError::Unavailable`
  cleanly if `icu.dll` is absent on older Windows builds.
- **Zero child processes:** `TimeZone::local()` resolves the host IANA time
  zone fully in-process using Win32 `GetDynamicTimeZoneInformation` +
  `GetUserDefaultGeoName` + ICU `ucal_getTimeZoneIDForWindowsID`, falling back
  to `ucal_getHostTimeZone` and `ucal_getDefaultTimeZone` under a mutex.
- **Memory safety & bounds:**
  - All native output buffers are capped at 16 MiB (`8 * 1024 * 1024` UTF-16
    code units), sized via two-pass stack/heap calls, and owned by RAII drop
    guards on both the C++ and Rust sides.
  - All C++ exceptions are caught at `extern "C"` boundaries.
  - Non-thread-safe ICU handles (`UCalendar`, `UDateFormat`, `UBreakIterator`)
    are serialized by per-handle `std::mutex`, making every public Rust handle
    `Send + Sync`.
  - Zero `.unwrap()`, `.expect()`, or `panic!()` in library Rust code.

## Modules

- `tz`: `TimeZone` (`local`, `from_iana`, `id`, `offset_for_utc_ms`/`offset_for_utc`,
  `offset_for_local_ms`/`offset_for_local`, `is_daylight_time`, `display_name`,
  `display_name_with_style`, `name_for_utc`), `canonical_timezone_id`,
  `available_timezones`, `try_available_timezones`.
- `locale`: `icu_version`, `try_icu_version`, `tzdata_version`,
  `default_locale`, `canonicalize_locale`, `maximize_locale`,
  `minimize_locale`, `DisplayNames`, `display_name`,
  `display_name_with_options`, `display_key_value_name`.
- `format`:
  - `Collator` (`ucol_*`: `Base`/`Accent`/`Case`/`Variant`, numeric, ignorePunctuation, caseFirst, sort/search, UTF-8 & UTF-16)
  - `NumberFormatter` (`unumf_*`: structured `NumberFormatOptions` & raw skeletons, decimal/percent/currency/unit, scientific/engineering/compact, `format_f64`/`format_i64`/`format_decimal` + `format_to_parts`)
  - `PluralRules` (`uplrules_*`: cardinal & ordinal)
  - `ListFormatter` (`ulistfmt_*`: conjunction/disjunction/unit, long/short/narrow + `format_to_parts`)
  - `DateTimeFormatter` (`udatpg_*` + `udat_*`: skeletons, preset styles, custom patterns, IANA time zones + `format_to_parts`)
  - `RelativeTimeFormatter` (`ureldatefmt_*`: long/short/narrow, always/auto + `format_to_parts`)
  - `Segmenter` (`ubrk_*`: grapheme/word/sentence/line with UTF-8 + UTF-16 offsets and `is_word_like`)

## Verified Environment & Test Results

Verified on Windows 11 with preinstalled `C:\Windows\System32\icu.dll`:

- **Detected ICU version:** `72.1.0.4` (TZDB `2022g`)
- **Detected local time zone:** `America/Halifax` (`Atlantic Standard Time`)
- **Commands:**
  ```powershell
  $env:CARGO_INCREMENTAL = "0"
  $env:CARGO_PROFILE_DEV_DEBUG = "0"
  $env:CARGO_PROFILE_TEST_DEBUG = "0"
  cargo clippy -p feather-icu --all-targets --target-dir target/icu -j 1 -- -D warnings
  cargo test -p feather-icu --target-dir target/icu -j 1 -- --test-threads=2 --nocapture
  ```
- **Results:** `cargo clippy` 0 warnings (including MSVC `/W4` on `icu_bridge.cpp`),
  `tests/icu_suite.rs` 13 passed, 0 failed.

## Notes on Windows `icudtl.dat` & Not Done

- **Windows CLDR data quirks (ICU 72.1 / CLDR 42):**
  - Windows' `icudtl.dat` omits compound dialect language overrides (e.g.
    `zh-Hant` and `en-GB` render as `"Chinese (Traditional)"` and
    `"English (United Kingdom)"` under both `Dialect` and `Standard`) and omits
    `Countries%short` (e.g. `US` renders as `"United States"` under `Short`).
    The `UDISPCTX_DIALECT_NAMES` and `UDISPCTX_LENGTH_SHORT` flags are still
    wired through so builds with full CLDR data honor them automatically.
  - `ucal_getCanonicalTimeZoneID` returns CLDR's frozen canonical IDs (e.g.
    `Asia/Calcutta` for `Asia/Kolkata`, `Etc/UTC` for `UTC`). Higher layers
    implementing ECMA-402 / Temporal canonicalization should normalize those
    links according to the ECMAScript spec if needed.
- **Not done (left for higher ECMA-402 / `feather-js` layers):**
  - `Intl.DurationFormat`, `formatRange` / `formatRangeToParts` (not exposed in
    the ICU 72 C API subset used here), `Intl.DateTimeFormat` `hourCycle` /
    non-Gregorian calendar option negotiation, and `Intl.DisplayNames`
    `dateTimeField` kind.
  - Non-Windows platform backends (this crate currently targets Windows
    `System32\icu.dll`).
