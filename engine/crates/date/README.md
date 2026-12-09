# `feather-date`

Implements JavaScript `Date` calendar arithmetic, setters, ISO 8601 and legacy date parsing, and string formatting as pure functions parameterized by a caller-supplied `TimeZone` trait. In the engine architecture ([`docs/ARCHITECTURE.md`](../../docs/ARCHITECTURE.md)), it is one of the three zero-dependency helper crates underneath `crates/js`, which wires in the system clock and host timezone hooks to expose JavaScript `Date`.

Pure-function implementation of JavaScript `Date` time-value arithmetic,
calendar algorithms, setters, parsing, and formatting for the Feather browser
engine, written from scratch in safe Rust (`#![forbid(unsafe_code)]`) with zero
third-party dependencies, following ECMA-262 clause 21.4 and Annex B.2.3.

The crate never queries the operating system clock or system time zone: local
time offsets and display names are supplied by the caller through the
[`TimeZone`] trait.

## What it does

- **Abstract operations (ECMA-262 21.4.1):** `to_integer_or_infinity`, `day`,
  `time_within_day`, `days_in_year`, `day_from_year`, `time_from_year`,
  `year_from_time`, `in_leap_year`, `day_within_year`, `month_from_time`,
  `date_from_time`, `week_day`, `hour_from_time`, `min_from_time`,
  `sec_from_time`, `ms_from_time`, `make_time`, `make_day`, `make_date`,
  `make_full_year`, `time_clip`, `local_time`, and `utc`, using ECMA-262's exact
  IEEE 754 `f64` arithmetic across the full `±8.64e15` ms range (years
  `-271821` through `+275760`, including 5- and 6-digit years).
- **Local time interface (`TimeZone` trait):**
  - `offset_for_utc(utc_ms) -> f64`: caller supplies signed `local - utc` offset
    in milliseconds.
  - `offset_for_local(local_ms) -> f64`: caller may supply directly, or rely on
    the built-in ECMA-262 `"compatible"` derivation (`derive_offset_for_local`),
    which handles both skipped local times (spring-forward gaps, including
    30-minute transitions like `Australia/Lord_Howe`) and repeated local times
    (fall-back overlaps, choosing the earlier instant).
  - `name_for_utc(utc_ms) -> Option<String>`: optional zone name for
    `toString` / `toTimeString`.
  - Ready-made implementations: `UtcTimeZone`, `FixedOffsetTimeZone` (for tests
    and constant-offset zones), `UtcOnlyTimeZone`, and `FnTimeZone`.
- **Constructors & getters:** `date_utc` (`Date.UTC`), `date_local`
  (`new Date(y, m, ...)`), all 8 UTC getters, all 8 local getters,
  `get_timezone_offset`, and Annex B `get_year`.
- **Setters:** pure functions taking the old time value and new fields for every
  UTC and local setter (`set_time`, `set_[utc_]milliseconds`,
  `set_[utc_]seconds`, `set_[utc_]minutes`, `set_[utc_]hours`, `set_[utc_]date`,
  `set_[utc_]month`, `set_[utc_]full_year`, and Annex B `set_year`), including
  date rollover (e.g. Jan 31 + `setMonth(1)` -> Mar 2/3) and invalid-date
  resurrection for `setFullYear` / `setUTCFullYear` / `setYear`.
- **Formatting:** `to_iso_string` (returning `Err(DateError::InvalidTimeValue)`
  for invalid dates, 4-digit years for `0000..=9999`, signed 6-digit years for
  `< 0` and `>= 10000`), `to_json` (`None` on invalid date), `to_utc_string` /
  `to_gmt_string`, `to_date_string`, `to_time_string` / `to_time_string_with_name`,
  and `to_string` / `to_string_with_name`.
- **Parsing (`parse_date` / `Date.parse`):**
  - **Strict ECMA-262 ISO 8601 Date Time String Format (21.4.1.32):** `YYYY`,
    `YYYY-MM`, `YYYY-MM-DD`, expanded `[+-]YYYYYY` (rejecting `-000000`),
    optional `T`/`t` + `HH:mm[:ss[.s+]]` (allowing `24:00:00.000`, rejecting
    `24:00:00.001` and `60` seconds/minutes), optional `Z`/`z`/`[+-]HH:mm`/`[+-]HHmm`.
    Date-only forms without offset are UTC; date-time forms without offset are
    local time.
  - **Legacy web date formats accepted:**
    - `toString()` / `toDateString()` output of JS engines (e.g.
      `Tue Mar 01 2022 10:00:00 GMT+0100 (CET)`, `Tue Mar 01 2022`).
    - `toUTCString()` / RFC 2822 / RFC 1123 (e.g. `Tue, 01 Mar 2022 10:00:00 GMT`).
    - Named-month forms: `Mar 1, 2022`, `March 1, 2022`, `1 March 2022 10:00 UTC`,
      `01-Mar-2022`, `01-Mar-22`, `2022 Mar 1`, `March 2022`, `Sept 1, 2022`
      (3+ letter prefixes of English month and weekday names).
    - Numeric slash/dash forms: `2022/03/01 10:00`, `03/01/2022`, `3/1/2022`,
      `2022-03-01 10:00:00`, `2022-3-1`, `03-01-2022`, `2022/03`, `03/01`
      (defaulting year to `2001` as V8 does).
    - Two-digit years in legacy mode: `0..=49` -> `2000..=2049`, `50..=99` -> `1950..=1999`.
    - 12-hour `AM`/`PM` (case-insensitive, `0..=12` hours; `> 12` rejected).
    - Time-zone abbreviations (`UTC`, `GMT`, `UT`, `Z`, `EST`, `EDT`, `CST`, `CDT`,
      `MST`, `MDT`, `PST`, `PDT`), `GMT`/`UTC`/`UT` offsets (`GMT+0100`,
      `GMT-05:00`, `GMT+01`), and standalone post-time numeric offsets (`+0200`, `-0430`).
    - Arbitrarily nested parenthesized comments `(CET)`, `(nested (comment))`
      (parsed iteratively; unmatched `)` rejected).
  - **Legacy forms intentionally NOT accepted:**
    - Non-English month/weekday names and non-US legacy zone abbreviations
      outside `UTC`/`GMT`/`UT`/`Z`/`{E,C,M,P}{S,D}T` (such as bare `CET` or `IST`
      outside parentheses; V8 also rejects these).
    - Ordinal suffixes on days (`Mar 1st, 2022`; V8 also rejects these).
    - Out-of-range legacy fields that V8 permissively rewrites or accepts:
      seconds `>= 60` (`10:00:60`), timezone offsets with `hh >= 24` (`GMT+2500`)
      or `mm >= 60` (`GMT+0060`), duplicate month names (`Jan Feb 1 2022`),
      duplicate weekday names (`Mon Tue Jan 1 2022`), single 1-3 digit bare
      numbers, and ISO-rejected `-000000-01-01` (which V8 falls back to legacy on).

## Public interface

```rust
use feather_date::{
    DateError, FixedOffsetTimeZone, FnTimeZone, TimeZone, UtcOnlyTimeZone, UtcTimeZone,
    // Constants
    MAX_TIME_VALUE, MS_PER_DAY, MS_PER_HOUR, MS_PER_MINUTE, MS_PER_SECOND,
    // Abstract operations
    day, day_from_year, day_within_year, days_in_year, date_from_time, hour_from_time,
    in_leap_year, local_time, make_date, make_day, make_full_year, make_time,
    min_from_time, month_from_time, ms_from_time, sec_from_time, time_clip,
    time_from_year, time_within_day, to_integer_or_infinity, utc, week_day, year_from_time,
    // Constructors & getters
    date_local, date_utc,
    get_date, get_day, get_full_year, get_hours, get_milliseconds, get_minutes,
    get_month, get_seconds, get_timezone_offset, get_year,
    get_utc_date, get_utc_day, get_utc_full_year, get_utc_hours, get_utc_milliseconds,
    get_utc_minutes, get_utc_seconds, get_utc_month,
    // Setters
    set_date, set_full_year, set_hours, set_milliseconds, set_minutes, set_month,
    set_seconds, set_time, set_year,
    set_utc_date, set_utc_full_year, set_utc_hours, set_utc_milliseconds,
    set_utc_minutes, set_utc_month, set_utc_seconds,
    // Parsing & formatting
    parse_date,
    to_date_string, to_gmt_string, to_iso_string, to_json,
    to_string, to_string_with_name, to_time_string, to_time_string_with_name, to_utc_string,
};
```

## Agreement with V8

Run from `engine/` against Node v24.15.0 (V8 13.6.233.17-node.48) across four
process time zones (`TZ=UTC`, `TZ=America/New_York`, `TZ=Asia/Kolkata`,
`TZ=Australia/Lord_Howe`), feeding Node's exact UTC offset transition table
into `feather-date` (using `feather-date`'s own `derive_offset_for_local` DST
disambiguation):

```sh
node crates/date/tools/differential.mjs
```

Result: **45,942 / 46,028 agreeing (99.8132%)**, including **712 / 712 (100.00%)**
on cases harvested from `engine/conformance/test262/test/{built-ins,annexB}/Date`:

| Category | Agreeing | Notes |
| --- | ---: | --- |
| `construct_utc` | 2,628 / 2,628 (100.00%) | 0 disagreements |
| `construct_local` | 4,800 / 4,800 (100.00%) | 0 disagreements |
| `construct_local_dst` | 112 / 112 (100.00%) | NY 60-min & Lord Howe 30-min spring/fall transitions |
| `getters_utc` | 2,080 / 2,080 (100.00%) | All 8 UTC getters |
| `getters_local` | 2,080 / 2,080 (100.00%) | All 9 local getters (incl. Annex B `getYear`) |
| `get_tz_offset` | 2,014 / 2,080 (96.83%) | 66 pre-1906 LMT sub-minute V8 truncation diffs (below) |
| `setters_utc` | 5,504 / 5,504 (100.00%) | All UTC setters + `setTime` |
| `setters_local` | 5,504 / 5,504 (100.00%) | All local setters + Annex B `setYear` |
| `format` | 14,560 / 14,560 (100.00%) | `toISOString`, `toJSON`, `toUTCString`, `toGMTString`, `toDateString`, `toTimeString`, `toString` |
| `parse_iso` | 1,632 / 1,632 (100.00%) | Strict ISO 8601 (date-only UTC, datetime local, expanded years, errors) |
| `parse_roundtrip` | 2,400 / 2,400 (100.00%) | Round-trip of `toString`/`toUTCString`/`toDateString`/`toISOString` |
| `parse_legacy_rand` | 1,600 / 1,600 (100.00%) | Generated legacy formats across 12 months, AM/PM, TZ abbrevs, 2-digit years |
| `parse_legacy` | 316 / 336 (94.05%) | 20 deliberate strict rejections (5 malformed inputs × 4 zones, below) |
| `test262_*` (harvested) | 712 / 712 (100.00%) | `parse` (160), `UTC` (344), `TimeClip` (52), `getters` (52), `format` (104) |
| **Total (4 zones)** | **45,942 / 46,028 (99.8132%)** | **86 documented diffs (66 V8 LMT bug + 20 intentional rejections)** |

By time zone:
- `UTC`: 10,802 / 10,807 (99.95%) — only the 5 malformed legacy strings
- `America/New_York`: 12,142 / 12,157 (99.88%) — 5 malformed legacy + 10 pre-1883 LMT `getTimezoneOffset`
- `Australia/Lord_Howe`: 11,992 / 12,007 (99.88%) — 5 malformed legacy + 10 pre-1901 LMT `getTimezoneOffset`
- `Asia/Kolkata`: 11,006 / 11,057 (99.54%) — 5 malformed legacy + 46 pre-1906 LMT `getTimezoneOffset`

### Documented differences from V8 13.6

1. **`getTimezoneOffset` on pre-1906 sub-minute LMT offsets (66 cases):**
   ECMA-262 21.4.4.18 specifies `(t - LocalTime(t)) / msPerMinute` using IEEE 754
   division (e.g. `296.03333333333336` for `America/New_York` pre-1883 `-04:56:02`,
   `-353.46666666666664` for `Asia/Kolkata` pre-1906 `+05:53:28`,
   `-636.3333333333334` for `Australia/Lord_Howe` pre-1901 `+10:36:20`). V8
   truncates sub-minute offsets to integer minutes (`296`, `-353`, `-636`).
   `feather-date` follows ECMA-262 literally.
2. **Intentional strict rejections on 5 malformed legacy inputs (20 cases = 5 × 4 zones):**
   `Jan 1 2022 10:00:60` (invalid second 60, which V8 silently replaces with 0),
   `Jan 1 2022 10:00:00 GMT+2500` (offset hour `> 23`),
   `Jan 1 2022 10:00:00 GMT+0060` (offset minute `> 59`),
   `Jan Feb 1 2022` (duplicate month), and
   `Mon Tue Jan 1 2022` (duplicate weekday).

## Speed

Measured in release mode on this machine. Reproduce from `engine/`:

```sh
cargo run --release -p feather-date --target-dir target/date -j 4 --example bench
```

| Operation | Time / op |
| --- | ---: |
| `year_from_time(tv)` | 15.4 ns |
| `parse_date` (ISO UTC `2024-03-15T14:30:45.123Z`) | 37.1 ns |
| `date_utc(2024, 2, 15, 14, 30, 45, 123)` | 40.3 ns |
| `set_month(tv, 1, None, &tz)` | 78.1 ns |
| `to_utc_string(tv)` | 162.4 ns |
| `to_iso_string(tv)` | 173.2 ns |
| `to_string(tv, &tz)` | 250.5 ns |
| `parse_date` (legacy `Tue Mar 01 2022 10:00:00 GMT+0100 (CET)`) | 572.4 ns |

## Checks

Run from `engine/`:

```sh
cargo test -p feather-date --target-dir target/date -j 4
cargo clippy -p feather-date --all-targets --target-dir target/date -j 4 -- -D warnings
node crates/date/tools/differential.mjs
cargo run --release -p feather-date --target-dir target/date -j 4 --example bench
```

## Not done

- **No OS clock or TZDB integration:** by design, `Date.now()` and system
  IANA/OS time-zone lookups belong to the embedder. feather-js supplies the
  `TimeZone` implementation over `feather-icu` (`builtins/timezone.rs`: the
  host's zone, or `FEATHER_TZ`; `FEATHER_TZ=UTC` makes local time UTC, for
  reproducible runs).
- **No locale-aware formatting:** `toLocaleString`, `toLocaleDateString`, and
  `toLocaleTimeString` are `Intl.DateTimeFormat` in feather-js
  (`builtins/intl/date_time_format.rs`).
- **No JS `Date` object wrapper or `ToNumber` / `ToPrimitive` coercions:**
  argument coercion order, `Symbol.toPrimitive`, and `[[DateValue]]` slot checks
  belong to `crates/js` on top of these pure functions.
- **No `Temporal` code here:** `Date.prototype.toTemporalInstant` and
  Temporal are in feather-js (`builtins/temporal/`).
- **Legacy `Date.parse` non-standard edge cases:** does not emulate V8's
  permissive acceptance of invalid seconds (`:60` -> `:00`), out-of-range
  `GMT+9900` / `GMT+0099` offsets, duplicate month/weekday tokens, or fallback
  parsing of `-000000-01-01`.
