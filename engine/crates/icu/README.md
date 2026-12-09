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
- `intl` (`native/intl_ext.cpp`, `native/feather_icu_intl.h`): the lower-level
  primitives feather-js builds ECMA-402 on. All formatters return UTF-16 text
  with ICU's field positions (`Formatted`, `Field`), which feather-js turns
  into `formatToParts` parts.
  - Locale data: `available_locales`, `keyword_values` (calendars,
    collations, currencies with `UCURR_ALL`, numbering systems, a region's
    zones), `default_numbering_system`, `default_hour_cycle`, `week_info`,
    `character_orientation`, `currency_digits`, `field_display_name`,
    `resource_pairs` (ICU's own `metadata`/`likelySubtags`/`keyTypeData`
    tables, for UTS 35 canonicalization).
  - Dates: `best_pattern` (`udatpg`), `styles_pattern`, `PatternFormatter`
    (`udat` with a pattern, a zone and a `-u-ca`), `IntervalFormatter`
    (`udtitvfmt`, for `formatRange`).
  - Numbers: `NumberFormatter::format_f64_raw` / `format_decimal_raw`
    (any skeleton, decimal strings of any length), `NumberRangeFormatter`
    (`unumrf`), `PluralSelector` (`uplrules` with a number skeleton).
  - Text: `case_map` (`ucasemap`, for tr/az/lt), `Segmenter::segment_utf16`
    (boundaries with rule status, lone surrogates kept).
- `tz` also has `TimeZone::offset_transition_ms` (`ucal_getTimeZoneTransitionDate`)
  for Temporal's `getTimeZoneTransition`.

Handles are freed when their Rust owner drops; feather-js keeps them in the
`Intl` object's state, which the collector frees with the object.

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
  `tests/icu_suite.rs` 15 passed, 0 failed (`intl_module_primitives` covers
  `intl`, `timezone_offset_transitions` the transitions).
- On this machine (short of memory) run them through the build-slot lock:
  `bash target/cargo-locked.sh test -p feather-icu --target-dir target/js -j 2 -- --test-threads=2`.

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
  - ICU 72's data is older than test262's expectations in a few places:
    `und-150` maximizes to `ru-Cyrl-RU` (CLDR 44: `en-Latn-150`),
    `hy-arevmda` to `hyw-Armn-AM`, en-IN compact gives `1T`, there is no
    `gara` numbering system and no `LSM` currency name, `islamic-civil` has
    one era, `pl` relative times group `1 000`. The Windows build lacks
    `Asia/Urumqi` and `Asia/Kashgar`, and its skeleton patterns use U+202F
    before the day period where its style patterns use a space.
- **Not done:**
  - Non-Windows platform backends (this crate currently targets Windows
    `System32\icu.dll`).
