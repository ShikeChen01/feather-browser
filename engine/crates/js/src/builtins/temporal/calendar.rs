//! ECMA-402 / CLDR non-ISO calendars for `Temporal`.
//!
//! Supports all 16 canonical Temporal calendars: `iso8601`, `buddhist`,
//! `chinese`, `coptic`, `dangi`, `ethioaa`, `ethiopic`, `gregory`, `hebrew`,
//! `indian`, `islamic-civil`, `islamic-tbla`, `islamic-umalqura`, `japanese`,
//! `persian`, and `roc` (plus canonical aliases `islamicc` and
//! `ethiopic-amete-alem`).
//!
//! Thirteen calendars are pure-Rust O(1) arithmetic; `chinese`, `dangi`, and
//! `islamic-umalqura` lazily cache ICU year-layout tables from `feather_icu`
//! over their accurate historical/modern spans and stitch seamlessly to pure
//! mathematical calendars outside those spans.

use std::sync::OnceLock;

use feather_icu::intl::{CalendarKind, CalendarYearInfo, calendar_year_info};

use super::iso::{self, IsoDate, Unit};
use super::round::DateDur;

/// Canonical Temporal calendar identifier (stored in a `Kind::Temporal` slot).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
#[repr(u8)]
pub(crate) enum Calendar {
    Iso8601 = 0,
    Buddhist = 1,
    Chinese = 2,
    Coptic = 3,
    Dangi = 4,
    Ethioaa = 5,
    Ethiopic = 6,
    Gregory = 7,
    Hebrew = 8,
    Indian = 9,
    IslamicCivil = 10,
    IslamicTbla = 11,
    IslamicUmalqura = 12,
    Japanese = 13,
    Persian = 14,
    Roc = 15,
}

impl Calendar {
    /// CanonicalizeCalendar (ECMA-402 / Temporal).
    pub(crate) fn from_id(id: &str) -> Option<Calendar> {
        let lower = id.to_ascii_lowercase();
        Some(match lower.as_str() {
            "iso8601" => Calendar::Iso8601,
            "buddhist" => Calendar::Buddhist,
            "chinese" => Calendar::Chinese,
            "coptic" => Calendar::Coptic,
            "dangi" => Calendar::Dangi,
            "ethioaa" | "ethiopic-amete-alem" => Calendar::Ethioaa,
            "ethiopic" => Calendar::Ethiopic,
            "gregory" => Calendar::Gregory,
            "hebrew" => Calendar::Hebrew,
            "indian" => Calendar::Indian,
            "islamic-civil" | "islamicc" => Calendar::IslamicCivil,
            "islamic-tbla" => Calendar::IslamicTbla,
            "islamic-umalqura" => Calendar::IslamicUmalqura,
            "japanese" => Calendar::Japanese,
            "persian" => Calendar::Persian,
            "roc" => Calendar::Roc,
            _ => return None,
        })
    }

    pub(crate) fn id(self) -> &'static str {
        match self {
            Calendar::Iso8601 => "iso8601",
            Calendar::Buddhist => "buddhist",
            Calendar::Chinese => "chinese",
            Calendar::Coptic => "coptic",
            Calendar::Dangi => "dangi",
            Calendar::Ethioaa => "ethioaa",
            Calendar::Ethiopic => "ethiopic",
            Calendar::Gregory => "gregory",
            Calendar::Hebrew => "hebrew",
            Calendar::Indian => "indian",
            Calendar::IslamicCivil => "islamic-civil",
            Calendar::IslamicTbla => "islamic-tbla",
            Calendar::IslamicUmalqura => "islamic-umalqura",
            Calendar::Japanese => "japanese",
            Calendar::Persian => "persian",
            Calendar::Roc => "roc",
        }
    }

    pub(crate) fn from_slot(v: i32) -> Calendar {
        match v {
            1 => Calendar::Buddhist,
            2 => Calendar::Chinese,
            3 => Calendar::Coptic,
            4 => Calendar::Dangi,
            5 => Calendar::Ethioaa,
            6 => Calendar::Ethiopic,
            7 => Calendar::Gregory,
            8 => Calendar::Hebrew,
            9 => Calendar::Indian,
            10 => Calendar::IslamicCivil,
            11 => Calendar::IslamicTbla,
            12 => Calendar::IslamicUmalqura,
            13 => Calendar::Japanese,
            14 => Calendar::Persian,
            15 => Calendar::Roc,
            _ => Calendar::Iso8601,
        }
    }

    /// Whether `CalendarSupportsEra(calendar)` is true.
    pub(crate) fn has_eras(self) -> bool {
        !matches!(self, Calendar::Iso8601 | Calendar::Chinese | Calendar::Dangi)
    }

    /// Maps a calendar `(era, eraYear)` pair to its arithmetic calendar year.
    /// Era codes are case-sensitive lowercase canonical codes (plus `ad`/`bc`
    /// aliases for `gregory` and `japanese`).
    pub(crate) fn era_to_year(self, era: &str, era_year: i64) -> Option<i64> {
        match self {
            Calendar::Buddhist => (era == "be").then_some(era_year),
            Calendar::Coptic => (era == "am").then_some(era_year),
            Calendar::Ethioaa => (era == "aa").then_some(era_year),
            Calendar::Ethiopic => match era {
                "am" => Some(era_year),
                "aa" => era_year.checked_sub(5500),
                _ => None,
            },
            Calendar::Gregory => match era {
                "ce" | "ad" => Some(era_year),
                "bce" | "bc" => 1i64.checked_sub(era_year),
                _ => None,
            },
            Calendar::Hebrew => (era == "am").then_some(era_year),
            Calendar::Indian => (era == "shaka").then_some(era_year),
            Calendar::IslamicCivil | Calendar::IslamicTbla | Calendar::IslamicUmalqura => match era {
                "ah" => Some(era_year),
                "bh" => 1i64.checked_sub(era_year),
                _ => None,
            },
            Calendar::Japanese => match era {
                "ce" | "ad" => Some(era_year),
                "bce" | "bc" => 1i64.checked_sub(era_year),
                "meiji" => era_year.checked_add(1867),
                "taisho" => era_year.checked_add(1911),
                "showa" => era_year.checked_add(1925),
                "heisei" => era_year.checked_add(1988),
                "reiwa" => era_year.checked_add(2018),
                _ => None,
            },
            Calendar::Persian => (era == "ap").then_some(era_year),
            Calendar::Roc => match era {
                "roc" => Some(era_year),
                "broc" => 1i64.checked_sub(era_year),
                _ => None,
            },
            Calendar::Iso8601 | Calendar::Chinese | Calendar::Dangi => None,
        }
    }

    /// Whether a syntactically valid month code `(month_number, is_leap)` can
    /// ever exist in this calendar.
    pub(crate) fn valid_month_code(self, (n, leap): (u8, bool)) -> bool {
        match self {
            Calendar::Coptic | Calendar::Ethiopic | Calendar::Ethioaa => !leap && (1..=13).contains(&n),
            Calendar::Hebrew => (!leap && (1..=12).contains(&n)) || (leap && n == 5),
            Calendar::Chinese | Calendar::Dangi => (1..=12).contains(&n),
            _ => !leap && (1..=12).contains(&n),
        }
    }
}

/// Calendar date breakdown produced by `CalendarISOToDate`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CalDate {
    pub year: i64,
    pub month: u8,
    pub month_code: (u8, bool),
    pub day: u8,
    pub era: Option<&'static str>,
    pub era_year: Option<i64>,
    pub day_of_year: u16,
    pub days_in_month: u8,
    pub days_in_year: u16,
    pub months_in_year: u8,
    pub in_leap_year: bool,
}

pub(crate) fn format_month_code((n, leap): (u8, bool)) -> String {
    if leap {
        format!("M{n:02}L")
    } else {
        format!("M{n:02}")
    }
}

// ----- Era helpers -----

fn japanese_era(d: IsoDate) -> (&'static str, i64) {
    let key = (d.year, d.month, d.day);
    if key >= (2019, 5, 1) {
        ("reiwa", d.year - 2018)
    } else if key >= (1989, 1, 8) {
        ("heisei", d.year - 1988)
    } else if key >= (1926, 12, 25) {
        ("showa", d.year - 1925)
    } else if key >= (1912, 7, 30) {
        ("taisho", d.year - 1911)
    } else if key >= (1873, 1, 1) {
        ("meiji", d.year - 1867)
    } else if d.year >= 1 {
        ("ce", d.year)
    } else {
        ("bce", 1 - d.year)
    }
}

fn two_era_split(year: i64, pos: &'static str, neg: &'static str) -> (Option<&'static str>, Option<i64>) {
    if year >= 1 {
        (Some(pos), Some(year))
    } else {
        (Some(neg), Some(1 - year))
    }
}

// ----- Solar / arithmetic calendar math -----

// Coptic: epoch 284-08-29 (1-01-01 AM).
const COPTIC_EPOCH: i64 = -615_558;
// Ethiopic: epoch 0008-08-27 (1-01-01 AM).
const ETHIOPIC_EPOCH: i64 = -716_367;
// Ethioaa: epoch = Ethiopic year -5499 = 1-01-01 AA (5500 years before AM 1).
const ETHIOAA_EPOCH: i64 = ETHIOPIC_EPOCH - 5500 * 365 - 1375;
// Persian (33-year cycle matching ICU 72 & ECMA-402): epoch 622-03-21 (1-01-01 AP).
const PERSIAN_EPOCH: i64 = -492_268;
// Islamic civil (Friday epoch): 622-07-19 (1-01-01 AH).
const ISLAMIC_CIVIL_EPOCH: i64 = -492_148;
// Islamic astronomical / tabular Thursday epoch: 622-07-18 (1-01-01 AH).
const ISLAMIC_TBLA_EPOCH: i64 = -492_149;
// Hebrew: epoch -3760-09-07 (1-01-01 AM).
const HEBREW_EPOCH: i64 = -2_092_590;

fn coptic_like_year_start(epoch: i64, y: i64) -> i64 {
    epoch + (y - 1) * 365 + y.div_euclid(4)
}

fn coptic_like_is_leap(y: i64) -> bool {
    y.rem_euclid(4) == 3
}

fn coptic_like_days_in_month(y: i64, m: u8) -> u8 {
    if m <= 12 {
        30
    } else if coptic_like_is_leap(y) {
        6
    } else {
        5
    }
}

fn coptic_like_from_epoch(epoch: i64, ed: i64) -> (i64, u8, u8, u16) {
    let rel = ed - epoch;
    let mut y = (4 * rel + 1463).div_euclid(1461);
    while ed < coptic_like_year_start(epoch, y) {
        y -= 1;
    }
    while ed >= coptic_like_year_start(epoch, y + 1) {
        y += 1;
    }
    let doy0 = ed - coptic_like_year_start(epoch, y);
    let m = (doy0 / 30 + 1) as u8;
    let d = (doy0 % 30 + 1) as u8;
    (y, m, d, (doy0 + 1) as u16)
}

fn coptic_like_to_epoch(epoch: i64, y: i64, m: u8, d: u8) -> i64 {
    coptic_like_year_start(epoch, y) + i64::from(m - 1) * 30 + i64::from(d - 1)
}

// Indian (Shaka): Chaitra 1 is Mar 21 in Gregorian leap years (shaka + 78), else Mar 22.
fn indian_is_leap(y: i64) -> bool {
    iso::is_leap(y + 78)
}

fn indian_year_start(y: i64) -> i64 {
    let g = y + 78;
    iso::epoch_days(g, 3, if iso::is_leap(g) { 21 } else { 22 })
}

fn indian_days_in_month(y: i64, m: u8) -> u8 {
    match m {
        1 => {
            if indian_is_leap(y) {
                31
            } else {
                30
            }
        }
        2..=6 => 31,
        _ => 30,
    }
}

fn indian_from_epoch(ed: i64, iso_year: i64) -> (i64, u8, u8, u16) {
    let mut y = iso_year - 78;
    if ed < indian_year_start(y) {
        y -= 1;
    }
    let doy0 = ed - indian_year_start(y);
    let m1 = i64::from(indian_days_in_month(y, 1));
    let (m, d) = if doy0 < m1 {
        (1u8, (doy0 + 1) as u8)
    } else if doy0 < m1 + 5 * 31 {
        let rem = doy0 - m1;
        ((rem / 31 + 2) as u8, (rem % 31 + 1) as u8)
    } else {
        let rem = doy0 - m1 - 5 * 31;
        ((rem / 30 + 7) as u8, (rem % 30 + 1) as u8)
    };
    (y, m, d, (doy0 + 1) as u16)
}

fn indian_to_epoch(y: i64, m: u8, d: u8) -> i64 {
    let m1 = i64::from(indian_days_in_month(y, 1));
    let offset = if m == 1 {
        0
    } else if m <= 6 {
        m1 + i64::from(m - 2) * 31
    } else {
        m1 + 5 * 31 + i64::from(m - 7) * 30
    };
    indian_year_start(y) + offset + i64::from(d - 1)
}

// Persian (33-year arithmetic cycle matching ICU 72 & test262).
fn persian_year_start(y: i64) -> i64 {
    PERSIAN_EPOCH + 365 * (y - 1) + (8 * y + 21).div_euclid(33)
}

fn persian_is_leap(y: i64) -> bool {
    persian_year_start(y + 1) - persian_year_start(y) == 366
}

fn persian_days_in_month(y: i64, m: u8) -> u8 {
    match m {
        1..=6 => 31,
        7..=11 => 30,
        _ => {
            if persian_is_leap(y) {
                30
            } else {
                29
            }
        }
    }
}

fn persian_from_epoch(ed: i64) -> (i64, u8, u8, u16) {
    let rel = ed - PERSIAN_EPOCH;
    let mut y = (33 * rel + 12_060).div_euclid(12_053);
    while ed < persian_year_start(y) {
        y -= 1;
    }
    while ed >= persian_year_start(y + 1) {
        y += 1;
    }
    let doy0 = ed - persian_year_start(y);
    let (m, d) = if doy0 < 6 * 31 {
        ((doy0 / 31 + 1) as u8, (doy0 % 31 + 1) as u8)
    } else {
        let rem = doy0 - 6 * 31;
        ((rem / 30 + 7) as u8, (rem % 30 + 1) as u8)
    };
    (y, m, d, (doy0 + 1) as u16)
}

fn persian_to_epoch(y: i64, m: u8, d: u8) -> i64 {
    let offset = if m <= 6 {
        i64::from(m - 1) * 31
    } else {
        6 * 31 + i64::from(m - 7) * 30
    };
    persian_year_start(y) + offset + i64::from(d - 1)
}

// Islamic tabular (30-year cycle: islamic-civil & islamic-tbla).
fn islamic_tabular_year_start(epoch: i64, y: i64) -> i64 {
    epoch + (y - 1) * 354 + (3 + 11 * y).div_euclid(30)
}

fn islamic_tabular_is_leap(y: i64) -> bool {
    (11 * y + 14).rem_euclid(30) < 11
}

fn islamic_tabular_days_in_month(y: i64, m: u8) -> u8 {
    if m % 2 == 1 || (m == 12 && islamic_tabular_is_leap(y)) {
        30
    } else {
        29
    }
}

fn islamic_tabular_from_epoch(epoch: i64, ed: i64) -> (i64, u8, u8, u16) {
    let rel = ed - epoch;
    let mut y = (30 * rel + 10_646).div_euclid(10_631);
    while ed < islamic_tabular_year_start(epoch, y) {
        y -= 1;
    }
    while ed >= islamic_tabular_year_start(epoch, y + 1) {
        y += 1;
    }
    let doy0 = ed - islamic_tabular_year_start(epoch, y);
    let m = (doy0 * 2 / 59).min(11) as u8 + 1;
    let m_start = i64::from(m - 1) * 29 + i64::from(m / 2);
    let (m, m_start) = if doy0 < m_start {
        let pm = m - 1;
        (pm, i64::from(pm - 1) * 29 + i64::from(pm / 2))
    } else {
        let len = i64::from(islamic_tabular_days_in_month(y, m));
        if doy0 >= m_start + len {
            let nm = m + 1;
            (nm, m_start + len)
        } else {
            (m, m_start)
        }
    };
    let d = (doy0 - m_start + 1) as u8;
    (y, m, d, (doy0 + 1) as u16)
}

fn islamic_tabular_to_epoch(epoch: i64, y: i64, m: u8, d: u8) -> i64 {
    let m_start = i64::from(m - 1) * 29 + i64::from(m / 2);
    islamic_tabular_year_start(epoch, y) + m_start + i64::from(d - 1)
}

// ----- Hebrew (exact pure-Rust Gauss/molad rules; avoids ICU-22579) -----

fn hebrew_is_leap(y: i64) -> bool {
    (7 * y + 1).rem_euclid(19) < 7
}

fn hebrew_months_before(y: i64) -> i64 {
    (235 * y - 234).div_euclid(19)
}

fn hebrew_year_start(y: i64) -> i64 {
    let months = i128::from(hebrew_months_before(y));
    let total_parts = 5604i128 + 765_433i128 * months;
    let mut d = total_parts.div_euclid(25_920);
    let p = total_parts.rem_euclid(25_920);
    // 0 = Sun, 1 = Mon, 2 = Tue, 3 = Wed, 4 = Thu, 5 = Fri, 6 = Sat
    let mut dow = (d + 1).rem_euclid(7);
    if p >= 19_440 {
        // Molad Zaqen (+ Lo ADU if new day is Sun/Wed/Fri)
        d += 1;
        dow = (dow + 1) % 7;
        if dow == 0 || dow == 3 || dow == 5 {
            d += 1;
        }
    } else if !hebrew_is_leap(y) && dow == 2 && p >= 9924 {
        // GaTRaD (common year Tuesday >= 9h 204p -> postpone to Thursday)
        d += 2;
    } else if hebrew_is_leap(y - 1) && dow == 1 && p >= 16_789 {
        // BeTuTaKPaT (post-leap Monday >= 15h 589p -> postpone to Tuesday)
        d += 1;
    } else if dow == 0 || dow == 3 || dow == 5 {
        // Lo ADU
        d += 1;
    }
    HEBREW_EPOCH + d as i64
}

fn hebrew_days_in_year(y: i64) -> u16 {
    (hebrew_year_start(y + 1) - hebrew_year_start(y)) as u16
}

fn hebrew_days_in_month(y: i64, m: u8) -> u8 {
    let diy = hebrew_days_in_year(y);
    let leap = hebrew_is_leap(y);
    let mc = hebrew_ordinal_to_month_code(leap, m);
    match mc {
        (1, false) => 30,                                                  // Tishrei
        (2, false) => if diy == 355 || diy == 385 { 30 } else { 29 },      // Cheshvan
        (3, false) => if diy == 353 || diy == 383 { 29 } else { 30 },      // Kislev
        (4, false) => 29,                                                  // Tevet
        (5, false) => 30,                                                  // Shevat
        (5, true) => 30,                                                   // Adar I (M05L)
        (6, false) => 29,                                                  // Adar / Adar II
        (7, false) => 30,                                                  // Nisan
        (8, false) => 29,                                                  // Iyyar
        (9, false) => 30,                                                  // Sivan
        (10, false) => 29,                                                 // Tammuz
        (11, false) => 30,                                                 // Av
        _ => 29,                                                           // Elul
    }
}

fn hebrew_ordinal_to_month_code(leap: bool, m: u8) -> (u8, bool) {
    if !leap || m <= 5 {
        (m, false)
    } else if m == 6 {
        (5, true)
    } else {
        (m - 1, false)
    }
}

fn hebrew_from_epoch(ed: i64) -> (i64, u8, u8, u16) {
    let rel = i128::from(ed - HEBREW_EPOCH);
    let mut y = ((rel * 98_496) / 35_975_351 + 1) as i64;
    while ed < hebrew_year_start(y) {
        y -= 1;
    }
    while ed >= hebrew_year_start(y + 1) {
        y += 1;
    }
    let doy0 = ed - hebrew_year_start(y);
    let mut rem = doy0;
    let total_m = if hebrew_is_leap(y) { 13 } else { 12 };
    let mut m = 1u8;
    while m < total_m {
        let len = i64::from(hebrew_days_in_month(y, m));
        if rem < len {
            break;
        }
        rem -= len;
        m += 1;
    }
    (y, m, (rem + 1) as u8, (doy0 + 1) as u16)
}

fn hebrew_to_epoch(y: i64, m: u8, d: u8) -> i64 {
    let mut ed = hebrew_year_start(y);
    for k in 1..m {
        ed += i64::from(hebrew_days_in_month(y, k));
    }
    ed + i64::from(d - 1)
}

// ----- Cached ICU-backed lunar/lunisolar tables -----

#[derive(Clone, Copy, Debug)]
struct CachedYear {
    start_day: i64,
    month_count: u8,
    leap_month: u8,
    lengths_mask: u16,
    cum_months: i32,
}

impl CachedYear {
    fn days_in_month(self, m: u8) -> u8 {
        if (self.lengths_mask >> (m - 1)) & 1 != 0 {
            30
        } else {
            29
        }
    }

    fn days_in_year(self) -> u16 {
        let thirty = (self.lengths_mask & ((1u16 << self.month_count) - 1)).count_ones() as u16;
        u16::from(self.month_count) * 29 + thirty
    }

    fn end_day(self) -> i64 {
        self.start_day + i64::from(self.days_in_year())
    }
}

// Islamic Umm al-Qura: cache Hijri 1299..=1601 (covers ICU's full 1300..=1600
// table plus boundary stitching) and fall back to islamic-civil outside.
const UMAL_MIN: i64 = 1299;
const UMAL_MAX: i64 = 1601;

fn umalqura_table() -> &'static [CachedYear] {
    static TABLE: OnceLock<Vec<CachedYear>> = OnceLock::new();
    TABLE.get_or_init(|| {
        let count = (UMAL_MAX - UMAL_MIN + 1) as usize;
        let mut out = Vec::with_capacity(count);
        let mut cum = 0i32;
        for y in UMAL_MIN..=UMAL_MAX {
            let entry = match calendar_year_info(CalendarKind::IslamicUmalqura, y as i32) {
                Ok(CalendarYearInfo {
                    start_day,
                    month_count,
                    leap_month,
                    lengths_mask,
                }) => CachedYear {
                    start_day,
                    month_count,
                    leap_month,
                    lengths_mask,
                    cum_months: cum,
                },
                Err(_) => islamic_civil_cached_year(y, cum),
            };
            cum += i32::from(entry.month_count);
            out.push(entry);
        }
        out
    })
}

fn islamic_civil_cached_year(y: i64, cum_months: i32) -> CachedYear {
    let mut mask = 0u16;
    for m in 1..=12u8 {
        if islamic_tabular_days_in_month(y, m) == 30 {
            mask |= 1u16 << (m - 1);
        }
    }
    CachedYear {
        start_day: islamic_tabular_year_start(ISLAMIC_CIVIL_EPOCH, y),
        month_count: 12,
        leap_month: 0,
        lengths_mask: mask,
        cum_months,
    }
}

fn umalqura_year_info(y: i64) -> CachedYear {
    if (UMAL_MIN..=UMAL_MAX).contains(&y) {
        umalqura_table()[(y - UMAL_MIN) as usize]
    } else {
        islamic_civil_cached_year(y, 0)
    }
}

fn umalqura_from_epoch(ed: i64) -> (i64, u8, u8, u16, CachedYear) {
    let (mut y, _, _, _) = islamic_tabular_from_epoch(ISLAMIC_CIVIL_EPOCH, ed);
    let mut info = umalqura_year_info(y);
    while ed < info.start_day {
        y -= 1;
        info = umalqura_year_info(y);
    }
    while ed >= info.end_day() {
        y += 1;
        info = umalqura_year_info(y);
    }
    let doy0 = ed - info.start_day;
    let mut rem = doy0;
    let mut m = 1u8;
    while m < info.month_count {
        let len = i64::from(info.days_in_month(m));
        if rem < len {
            break;
        }
        rem -= len;
        m += 1;
    }
    (y, m, (rem + 1) as u8, (doy0 + 1) as u16, info)
}

fn umalqura_to_epoch(y: i64, m: u8, d: u8) -> i64 {
    let info = umalqura_year_info(y);
    let mut ed = info.start_day;
    for k in 1..m {
        ed += i64::from(info.days_in_month(k));
    }
    ed + i64::from(d - 1)
}

// Chinese & Dangi: cache exact ICU year layouts for 1600..=2401 (802 years)
// and stitch to a monotonic Metonic approximation outside 1600..=2400 so
// extreme dates (±250,000) work with zero gaps, overlaps, or ICU bugs.
const LUNI_MIN: i64 = 1600;
const LUNI_MAX: i64 = 2400; // table holds 1600..=2401 so entry[2401] is the upper stitch anchor.

fn metonic_total_months(k: i64) -> i64 {
    (k * 12_368_267).div_euclid(1_000_000)
}

fn metonic_month_days(m: i64) -> i64 {
    (m * 29_530_588).div_euclid(1_000_000)
}

fn metonic_year(anchor_day: i64, anchor_cum: i64, k: i64) -> CachedYear {
    let m0 = metonic_total_months(k);
    let m1 = metonic_total_months(k + 1);
    let mc = (m1 - m0) as u8;
    let d0 = metonic_month_days(m0);
    let mut mask = 0u16;
    for i in 0..mc {
        let len = metonic_month_days(m0 + i64::from(i) + 1) - metonic_month_days(m0 + i64::from(i));
        if len >= 30 {
            mask |= 1u16 << i;
        }
    }
    CachedYear {
        start_day: anchor_day + d0,
        month_count: mc,
        leap_month: if mc == 13 { 6 } else { 0 },
        lengths_mask: mask,
        cum_months: (anchor_cum + m0).clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32,
    }
}

fn build_lunisolar_table(kind: CalendarKind) -> Vec<CachedYear> {
    let count = (LUNI_MAX + 1 - LUNI_MIN + 1) as usize;
    let mut out = Vec::with_capacity(count);
    let mut cum = 0i32;
    let fallback_anchor = iso::epoch_days(1600, 2, 15);
    for y in LUNI_MIN..=(LUNI_MAX + 1) {
        let entry = match calendar_year_info(kind, y as i32) {
            Ok(CalendarYearInfo {
                start_day,
                month_count,
                leap_month,
                lengths_mask,
            }) => CachedYear {
                start_day,
                month_count,
                leap_month,
                lengths_mask,
                cum_months: cum,
            },
            Err(_) => metonic_year(fallback_anchor, 0, y - LUNI_MIN),
        };
        cum += i32::from(entry.month_count);
        out.push(entry);
    }
    // Patch known ICU 72 ChineseCalendar bugs (fixed in ICU 74+, guarded so newer
    // Windows ICU builds are untouched):
    // - ICU-22460: 1987 applied Asia/Shanghai DST and mislabeled M06L as M07L.
    // - ICU-22382: Meeus ΔT shifted Chinese New Year 2027 (Feb 6 vs Feb 7) and 2030 (Feb 3 vs Feb 2).
    if kind == CalendarKind::Chinese {
        let idx = |y: i64| (y - LUNI_MIN) as usize;
        if out[idx(1987)].leap_month == 7 {
            out[idx(1987)].leap_month = 6;
        }
        if out[idx(2027)].start_day == iso::epoch_days(2027, 2, 7) {
            out[idx(2026)].lengths_mask &= !(1u16 << 11);
            out[idx(2027)].start_day -= 1;
            out[idx(2027)].lengths_mask |= 1u16;
        }
        if out[idx(2030)].start_day == iso::epoch_days(2030, 2, 2) {
            out[idx(2029)].lengths_mask |= 1u16 << 11;
            out[idx(2030)].start_day += 1;
            out[idx(2030)].lengths_mask &= !1u16;
        }
    }
    out
}

fn lunisolar_table(cal: Calendar) -> &'static [CachedYear] {
    static CHINESE: OnceLock<Vec<CachedYear>> = OnceLock::new();
    static DANGI: OnceLock<Vec<CachedYear>> = OnceLock::new();
    match cal {
        Calendar::Dangi => DANGI.get_or_init(|| build_lunisolar_table(CalendarKind::Dangi)),
        _ => CHINESE.get_or_init(|| build_lunisolar_table(CalendarKind::Chinese)),
    }
}

fn lunisolar_year_info(cal: Calendar, y: i64) -> CachedYear {
    let table = lunisolar_table(cal);
    if (LUNI_MIN..=LUNI_MAX).contains(&y) {
        table[(y - LUNI_MIN) as usize]
    } else if y < LUNI_MIN {
        metonic_year(table[0].start_day, 0, y - LUNI_MIN)
    } else {
        let hi = table[(LUNI_MAX + 1 - LUNI_MIN) as usize];
        metonic_year(hi.start_day, i64::from(hi.cum_months), y - (LUNI_MAX + 1))
    }
}

fn lunisolar_months_before(cal: Calendar, y: i64) -> i64 {
    let table = lunisolar_table(cal);
    if (LUNI_MIN..=LUNI_MAX + 1).contains(&y) {
        i64::from(table[(y - LUNI_MIN) as usize].cum_months)
    } else if y < LUNI_MIN {
        metonic_total_months(y - LUNI_MIN)
    } else {
        let hi = table[(LUNI_MAX + 1 - LUNI_MIN) as usize];
        i64::from(hi.cum_months) + metonic_total_months(y - (LUNI_MAX + 1))
    }
}

fn lunisolar_ordinal_to_mc(leap_month: u8, m: u8) -> (u8, bool) {
    if leap_month == 0 || m <= leap_month {
        (m, false)
    } else if m == leap_month + 1 {
        (leap_month, true)
    } else {
        (m - 1, false)
    }
}

fn lunisolar_from_epoch(cal: Calendar, ed: i64, iso_year: i64) -> (i64, u8, u8, u16, CachedYear) {
    let mut y = iso_year;
    let mut info = lunisolar_year_info(cal, y);
    while ed < info.start_day {
        y -= 1;
        info = lunisolar_year_info(cal, y);
    }
    while ed >= info.end_day() {
        y += 1;
        info = lunisolar_year_info(cal, y);
    }
    let doy0 = ed - info.start_day;
    let mut rem = doy0;
    let mut m = 1u8;
    while m < info.month_count {
        let len = i64::from(info.days_in_month(m));
        if rem < len {
            break;
        }
        rem -= len;
        m += 1;
    }
    (y, m, (rem + 1) as u8, (doy0 + 1) as u16, info)
}

fn lunisolar_to_epoch(cal: Calendar, y: i64, m: u8, d: u8) -> i64 {
    let info = lunisolar_year_info(cal, y);
    let mut ed = info.start_day;
    for k in 1..m {
        ed += i64::from(info.days_in_month(k));
    }
    ed + i64::from(d - 1)
}

// ----- Core calendar conversion operations -----

/// `CalendarISOToDate(calendar, isoDate)`.
pub(crate) fn iso_to_cal(cal: Calendar, d: IsoDate) -> CalDate {
    match cal {
        Calendar::Iso8601
        | Calendar::Gregory
        | Calendar::Buddhist
        | Calendar::Roc
        | Calendar::Japanese => {
            let year = match cal {
                Calendar::Buddhist => d.year + 543,
                Calendar::Roc => d.year - 1911,
                _ => d.year,
            };
            let (era, era_year) = match cal {
                Calendar::Iso8601 => (None, None),
                Calendar::Buddhist => (Some("be"), Some(year)),
                Calendar::Gregory => two_era_split(year, "ce", "bce"),
                Calendar::Roc => two_era_split(year, "roc", "broc"),
                Calendar::Japanese => {
                    let (e, ey) = japanese_era(d);
                    (Some(e), Some(ey))
                }
                _ => (None, None),
            };
            CalDate {
                year,
                month: d.month,
                month_code: (d.month, false),
                day: d.day,
                era,
                era_year,
                day_of_year: iso::day_of_year(d),
                days_in_month: iso::days_in_month(d.year, d.month),
                days_in_year: iso::days_in_year(d.year),
                months_in_year: 12,
                in_leap_year: iso::is_leap(d.year),
            }
        }
        Calendar::Coptic | Calendar::Ethiopic | Calendar::Ethioaa => {
            let epoch = match cal {
                Calendar::Coptic => COPTIC_EPOCH,
                Calendar::Ethiopic => ETHIOPIC_EPOCH,
                _ => ETHIOAA_EPOCH,
            };
            let ed = iso::date_epoch_days(d);
            let (year, month, day, day_of_year) = coptic_like_from_epoch(epoch, ed);
            let leap = coptic_like_is_leap(year);
            let (era, era_year) = match cal {
                Calendar::Coptic => (Some("am"), Some(year)),
                Calendar::Ethioaa => (Some("aa"), Some(year)),
                _ => {
                    if year >= 1 {
                        (Some("am"), Some(year))
                    } else {
                        (Some("aa"), Some(year + 5500))
                    }
                }
            };
            CalDate {
                year,
                month,
                month_code: (month, false),
                day,
                era,
                era_year,
                day_of_year,
                days_in_month: coptic_like_days_in_month(year, month),
                days_in_year: if leap { 366 } else { 365 },
                months_in_year: 13,
                in_leap_year: leap,
            }
        }
        Calendar::Indian => {
            let ed = iso::date_epoch_days(d);
            let (year, month, day, day_of_year) = indian_from_epoch(ed, d.year);
            let leap = indian_is_leap(year);
            CalDate {
                year,
                month,
                month_code: (month, false),
                day,
                era: Some("shaka"),
                era_year: Some(year),
                day_of_year,
                days_in_month: indian_days_in_month(year, month),
                days_in_year: if leap { 366 } else { 365 },
                months_in_year: 12,
                in_leap_year: leap,
            }
        }
        Calendar::Persian => {
            let ed = iso::date_epoch_days(d);
            let (year, month, day, day_of_year) = persian_from_epoch(ed);
            let leap = persian_is_leap(year);
            CalDate {
                year,
                month,
                month_code: (month, false),
                day,
                era: Some("ap"),
                era_year: Some(year),
                day_of_year,
                days_in_month: persian_days_in_month(year, month),
                days_in_year: if leap { 366 } else { 365 },
                months_in_year: 12,
                in_leap_year: leap,
            }
        }
        Calendar::IslamicCivil | Calendar::IslamicTbla => {
            let epoch = if cal == Calendar::IslamicCivil {
                ISLAMIC_CIVIL_EPOCH
            } else {
                ISLAMIC_TBLA_EPOCH
            };
            let ed = iso::date_epoch_days(d);
            let (year, month, day, day_of_year) = islamic_tabular_from_epoch(epoch, ed);
            let leap = islamic_tabular_is_leap(year);
            let (era, era_year) = two_era_split(year, "ah", "bh");
            CalDate {
                year,
                month,
                month_code: (month, false),
                day,
                era,
                era_year,
                day_of_year,
                days_in_month: islamic_tabular_days_in_month(year, month),
                days_in_year: if leap { 355 } else { 354 },
                months_in_year: 12,
                in_leap_year: leap,
            }
        }
        Calendar::IslamicUmalqura => {
            let ed = iso::date_epoch_days(d);
            let (year, month, day, day_of_year, info) = umalqura_from_epoch(ed);
            let diy = info.days_in_year();
            let (era, era_year) = two_era_split(year, "ah", "bh");
            CalDate {
                year,
                month,
                month_code: (month, false),
                day,
                era,
                era_year,
                day_of_year,
                days_in_month: info.days_in_month(month),
                days_in_year: diy,
                months_in_year: 12,
                in_leap_year: diy == 355,
            }
        }
        Calendar::Hebrew => {
            let ed = iso::date_epoch_days(d);
            let (year, month, day, day_of_year) = hebrew_from_epoch(ed);
            let leap = hebrew_is_leap(year);
            CalDate {
                year,
                month,
                month_code: hebrew_ordinal_to_month_code(leap, month),
                day,
                era: Some("am"),
                era_year: Some(year),
                day_of_year,
                days_in_month: hebrew_days_in_month(year, month),
                days_in_year: hebrew_days_in_year(year),
                months_in_year: if leap { 13 } else { 12 },
                in_leap_year: leap,
            }
        }
        Calendar::Chinese | Calendar::Dangi => {
            let ed = iso::date_epoch_days(d);
            let (year, month, day, day_of_year, info) = lunisolar_from_epoch(cal, ed, d.year);
            CalDate {
                year,
                month,
                month_code: lunisolar_ordinal_to_mc(info.leap_month, month),
                day,
                era: None,
                era_year: None,
                day_of_year,
                days_in_month: info.days_in_month(month),
                days_in_year: info.days_in_year(),
                months_in_year: info.month_count,
                in_leap_year: info.month_count == 13,
            }
        }
    }
}

/// Converts a valid calendar `(year, ordinal_month, day)` to an `IsoDate`.
pub(crate) fn cal_to_iso(cal: Calendar, year: i64, month: u8, day: u8) -> IsoDate {
    match cal {
        Calendar::Iso8601 | Calendar::Gregory | Calendar::Japanese => IsoDate { year, month, day },
        Calendar::Buddhist => IsoDate {
            year: year - 543,
            month,
            day,
        },
        Calendar::Roc => IsoDate {
            year: year + 1911,
            month,
            day,
        },
        Calendar::Coptic => iso::date_from_epoch_days(coptic_like_to_epoch(COPTIC_EPOCH, year, month, day)),
        Calendar::Ethiopic => iso::date_from_epoch_days(coptic_like_to_epoch(ETHIOPIC_EPOCH, year, month, day)),
        Calendar::Ethioaa => iso::date_from_epoch_days(coptic_like_to_epoch(ETHIOAA_EPOCH, year, month, day)),
        Calendar::Indian => iso::date_from_epoch_days(indian_to_epoch(year, month, day)),
        Calendar::Persian => iso::date_from_epoch_days(persian_to_epoch(year, month, day)),
        Calendar::IslamicCivil => {
            iso::date_from_epoch_days(islamic_tabular_to_epoch(ISLAMIC_CIVIL_EPOCH, year, month, day))
        }
        Calendar::IslamicTbla => {
            iso::date_from_epoch_days(islamic_tabular_to_epoch(ISLAMIC_TBLA_EPOCH, year, month, day))
        }
        Calendar::IslamicUmalqura => iso::date_from_epoch_days(umalqura_to_epoch(year, month, day)),
        Calendar::Hebrew => iso::date_from_epoch_days(hebrew_to_epoch(year, month, day)),
        Calendar::Chinese | Calendar::Dangi => iso::date_from_epoch_days(lunisolar_to_epoch(cal, year, month, day)),
    }
}

pub(crate) fn months_in_year(cal: Calendar, year: i64) -> u8 {
    match cal {
        Calendar::Coptic | Calendar::Ethiopic | Calendar::Ethioaa => 13,
        Calendar::Hebrew => {
            if hebrew_is_leap(year) {
                13
            } else {
                12
            }
        }
        Calendar::Chinese | Calendar::Dangi => lunisolar_year_info(cal, year).month_count,
        _ => 12,
    }
}

pub(crate) fn days_in_month(cal: Calendar, year: i64, month: u8) -> u8 {
    match cal {
        Calendar::Iso8601 | Calendar::Gregory | Calendar::Japanese => iso::days_in_month(year, month),
        Calendar::Buddhist => iso::days_in_month(year - 543, month),
        Calendar::Roc => iso::days_in_month(year + 1911, month),
        Calendar::Coptic | Calendar::Ethiopic | Calendar::Ethioaa => coptic_like_days_in_month(year, month),
        Calendar::Indian => indian_days_in_month(year, month),
        Calendar::Persian => persian_days_in_month(year, month),
        Calendar::IslamicCivil | Calendar::IslamicTbla => islamic_tabular_days_in_month(year, month),
        Calendar::IslamicUmalqura => umalqura_year_info(year).days_in_month(month),
        Calendar::Hebrew => hebrew_days_in_month(year, month),
        Calendar::Chinese | Calendar::Dangi => lunisolar_year_info(cal, year).days_in_month(month),
    }
}

/// Exact ordinal month (`1..=months_in_year`) of `mc` in `year`, or `None` if
/// `mc` does not occur in `year` (e.g. a leap month in a non-leap year).
pub(crate) fn month_code_to_ordinal(cal: Calendar, year: i64, (n, leap): (u8, bool)) -> Option<u8> {
    if !cal.valid_month_code((n, leap)) {
        return None;
    }
    match cal {
        Calendar::Hebrew => {
            if !hebrew_is_leap(year) {
                (!leap).then_some(n)
            } else if leap {
                Some(6) // M05L -> 6
            } else if n <= 5 {
                Some(n)
            } else {
                Some(n + 1)
            }
        }
        Calendar::Chinese | Calendar::Dangi => {
            let lm = lunisolar_year_info(cal, year).leap_month;
            if lm == 0 {
                (!leap).then_some(n)
            } else if leap {
                (n == lm).then_some(lm + 1)
            } else if n <= lm {
                Some(n)
            } else {
                Some(n + 1)
            }
        }
        _ => Some(n),
    }
}

pub(crate) fn ordinal_to_month_code(cal: Calendar, year: i64, month: u8) -> (u8, bool) {
    match cal {
        Calendar::Hebrew => hebrew_ordinal_to_month_code(hebrew_is_leap(year), month),
        Calendar::Chinese | Calendar::Dangi => {
            lunisolar_ordinal_to_mc(lunisolar_year_info(cal, year).leap_month, month)
        }
        _ => (month, false),
    }
}

/// Constrains `mc` into `year` per ECMA-402:
/// - Hebrew `M05L` in a common year constrains to `M06`.
/// - Chinese/Dangi `M<n>L` in a year without `M<n>L` constrains to `M<n>`.
pub(crate) fn constrain_month_code(cal: Calendar, year: i64, mc: (u8, bool)) -> (u8, bool) {
    if month_code_to_ordinal(cal, year, mc).is_some() {
        return mc;
    }
    match cal {
        Calendar::Hebrew => (6, false),
        Calendar::Chinese | Calendar::Dangi => (mc.0, false),
        _ => mc,
    }
}

fn constrain_mc_to_ordinal(cal: Calendar, year: i64, mc: (u8, bool)) -> u8 {
    let c = constrain_month_code(cal, year, mc);
    month_code_to_ordinal(cal, year, c).unwrap_or(1)
}

fn total_ordinal_months(cal: Calendar, year: i64, month: u8) -> i64 {
    let m0 = i64::from(month - 1);
    match cal {
        Calendar::Coptic | Calendar::Ethiopic | Calendar::Ethioaa => year * 13 + m0,
        Calendar::Hebrew => hebrew_months_before(year) + m0,
        Calendar::Chinese | Calendar::Dangi => lunisolar_months_before(cal, year) + m0,
        _ => year * 12 + m0,
    }
}

fn add_ordinal_months(cal: Calendar, year: i64, month: u8, delta: i64) -> Option<(i64, u8)> {
    if delta.abs() > 10_000_000 {
        return None;
    }
    let target = total_ordinal_months(cal, year, month).checked_add(delta)?;
    let (ny, nm) = match cal {
        Calendar::Coptic | Calendar::Ethiopic | Calendar::Ethioaa => {
            (target.div_euclid(13), target.rem_euclid(13) as u8 + 1)
        }
        Calendar::Hebrew => {
            let mut y = (target * 19 + 234).div_euclid(235);
            while hebrew_months_before(y) > target {
                y -= 1;
            }
            while hebrew_months_before(y + 1) <= target {
                y += 1;
            }
            (y, (target - hebrew_months_before(y)) as u8 + 1)
        }
        Calendar::Chinese | Calendar::Dangi => {
            let mut y = LUNI_MIN + (target * 1_000_000).div_euclid(12_368_267);
            while lunisolar_months_before(cal, y) > target {
                y -= 1;
            }
            while lunisolar_months_before(cal, y + 1) <= target {
                y += 1;
            }
            (y, (target - lunisolar_months_before(cal, y)) as u8 + 1)
        }
        _ => (target.div_euclid(12), target.rem_euclid(12) as u8 + 1),
    };
    if ny.abs() > 350_000 {
        return None;
    }
    Some((ny, nm))
}

// ----- Field regulation & reference dates -----

/// Resolves `(year, month / monthCode, day)` with `overflow` into an `IsoDate`.
/// Caller must already have run `CalendarResolveFields` (checking type errors
/// and `month`/`monthCode` agreement).
pub(crate) fn regulate_cal_date(
    cal: Calendar,
    year: i64,
    month: Option<i64>,
    month_code: Option<(u8, bool)>,
    day: i64,
    constrain: bool,
) -> Result<IsoDate, ()> {
    if year.abs() > 350_000 {
        return Err(());
    }
    let miy = i64::from(months_in_year(cal, year));
    let ord_m: u8 = if let Some(mc) = month_code {
        if let Some(m) = month_code_to_ordinal(cal, year, mc) {
            m
        } else if constrain {
            constrain_mc_to_ordinal(cal, year, mc)
        } else {
            return Err(());
        }
    } else {
        let m = month.unwrap_or(1);
        if constrain {
            m.clamp(1, miy) as u8
        } else if (1..=miy).contains(&m) {
            m as u8
        } else {
            return Err(());
        }
    };
    let dim = i64::from(days_in_month(cal, year, ord_m));
    let reg_d: u8 = if constrain {
        day.clamp(1, dim) as u8
    } else if (1..=dim).contains(&day) {
        day as u8
    } else {
        return Err(());
    };
    Ok(cal_to_iso(cal, year, ord_m, reg_d))
}

/// `NonISOMonthDayToISOReferenceDate` when no `year` was provided (or after
/// validating a user-supplied `year` produced `(mc, day)`).
pub(crate) fn cal_month_day_reference(
    cal: Calendar,
    mc: (u8, bool),
    day: i64,
    constrain: bool,
) -> Result<IsoDate, ()> {
    if !cal.valid_month_code(mc) {
        return Err(());
    }
    // Proleptic Gregorian calendars always use reference ISO year 1972.
    if matches!(
        cal,
        Calendar::Iso8601 | Calendar::Gregory | Calendar::Buddhist | Calendar::Roc | Calendar::Japanese
    ) {
        let m = mc.0;
        let max_d = i64::from(iso::days_in_month(1972, m));
        let d = if constrain {
            day.clamp(1, max_d) as u8
        } else if (1..=max_d).contains(&day) {
            day as u8
        } else {
            return Err(());
        };
        return Ok(IsoDate {
            year: 1972,
            month: m,
            day: d,
        });
    }

    // Chinese & Dangi: ECMA-402 Table 6 for leap months, latest <= 1972-12-31 for regular months.
    if matches!(cal, Calendar::Chinese | Calendar::Dangi) {
        let d = if constrain {
            day.clamp(1, 30) as u8
        } else if (1..=30).contains(&day) {
            day as u8
        } else {
            return Err(());
        };
        let (n, leap) = mc;
        if leap {
            let ref_year: Option<i64> = if d <= 29 {
                match n {
                    2 => Some(1947),
                    3 => Some(1966),
                    4 => Some(1963),
                    5 => Some(1971),
                    6 => Some(1960),
                    7 => Some(1968),
                    8 => Some(1957),
                    9 => Some(2014),
                    10 => Some(1984),
                    11 => Some(2033),
                    _ => None,
                }
            } else {
                match n {
                    3 => Some(1955),
                    4 => Some(1944),
                    5 => Some(1952),
                    6 => Some(1941),
                    7 => Some(1938),
                    _ => None,
                }
            };
            if let Some(ry) = ref_year {
                let ord = month_code_to_ordinal(cal, ry, mc).ok_or(())?;
                if days_in_month(cal, ry, ord) >= d {
                    return Ok(cal_to_iso(cal, ry, ord, d));
                }
            }
            if !constrain {
                return Err(());
            }
            // Constrain rare leap month / day-30 leap month to regular month M<n>, keeping day.
            return latest_on_or_before_1972(cal, (n, false), d);
        }
        return latest_on_or_before_1972(cal, mc, d);
    }

    // Remaining non-ISO calendars: constrain/reject day against max possible days
    // for `mc`, then find the latest occurrence <= 1972-12-31.
    let max_d: i64 = match cal {
        Calendar::Coptic | Calendar::Ethiopic | Calendar::Ethioaa => {
            if mc.0 <= 12 { 30 } else { 6 }
        }
        Calendar::Indian => {
            if mc.0 <= 6 { 31 } else { 30 }
        }
        Calendar::Persian => {
            if mc.0 <= 6 { 31 } else { 30 }
        }
        Calendar::Hebrew => match mc {
            (1 | 2 | 3 | 5 | 7 | 9 | 11, false) | (5, true) => 30,
            _ => 29,
        },
        Calendar::IslamicCivil | Calendar::IslamicTbla => {
            if mc.0 % 2 == 1 || mc.0 == 12 { 30 } else { 29 }
        }
        Calendar::IslamicUmalqura => 30,
        _ => 31,
    };
    let d = if constrain {
        day.clamp(1, max_d) as u8
    } else if (1..=max_d).contains(&day) {
        day as u8
    } else {
        return Err(());
    };
    latest_on_or_before_1972(cal, mc, d)
}

const ISO_1972_END: IsoDate = IsoDate {
    year: 1972,
    month: 12,
    day: 31,
};

fn latest_on_or_before_1972(cal: Calendar, mc: (u8, bool), d: u8) -> Result<IsoDate, ()> {
    let limit = iso::date_epoch_days(ISO_1972_END);
    let start_y = iso_to_cal(cal, ISO_1972_END).year;
    for step in 0..=100 {
        let y = start_y - step;
        if let Some(ord) = month_code_to_ordinal(cal, y, mc)
            && days_in_month(cal, y, ord) >= d
        {
            let iso_d = cal_to_iso(cal, y, ord, d);
            if iso::date_epoch_days(iso_d) <= limit {
                return Ok(iso_d);
            }
        }
    }
    Err(())
}

// ----- CalendarDateAdd & CalendarDateUntil -----

/// `CalendarDateAdd(calendar, isoDate, duration, overflow)`.
pub(crate) fn date_add(cal: Calendar, date: IsoDate, d: DateDur, constrain: bool) -> Result<IsoDate, ()> {
    if cal == Calendar::Iso8601 {
        return super::round::iso_date_add(date, d, constrain);
    }
    if d.y.abs() > 1_000_000 || d.m.abs() > 10_000_000 {
        return Err(());
    }
    let c = iso_to_cal(cal, date);
    let y1 = c.year.checked_add(d.y).ok_or(())?;
    if y1.abs() > 350_000 {
        return Err(());
    }
    // Step 1: resolve monthCode in `y1` (constraining or rejecting leap months).
    let ord_m1 = if let Some(m) = month_code_to_ordinal(cal, y1, c.month_code) {
        m
    } else if constrain {
        constrain_mc_to_ordinal(cal, y1, c.month_code)
    } else {
        return Err(());
    };
    // Step 2: add ordinal months.
    let (y2, m2) = if d.m == 0 {
        (y1, ord_m1)
    } else {
        add_ordinal_months(cal, y1, ord_m1, d.m).ok_or(())?
    };
    // Step 3: constrain or reject day against target month's length.
    let dim = days_in_month(cal, y2, m2);
    let day2 = if c.day <= dim {
        c.day
    } else if constrain {
        dim
    } else {
        return Err(());
    };
    let intermediate = cal_to_iso(cal, y2, m2, day2);
    // Step 4: add weeks and days in ISO days.
    let extra_days = d.d.checked_add(d.w.checked_mul(7).ok_or(())?).ok_or(())?;
    let result = iso::balance_date(
        intermediate.year,
        i64::from(intermediate.month),
        i64::from(intermediate.day).checked_add(extra_days).ok_or(())?,
    )
    .ok_or(())?;
    if !iso::date_within_limits(result) {
        return Err(());
    }
    Ok(result)
}

fn cal_surpasses(sign: i64, year: i64, mc: (u8, bool), day: u8, target: &CalDate) -> bool {
    if year != target.year {
        return sign * (year - target.year) > 0;
    }
    if mc != target.month_code {
        let ord = mc.cmp(&target.month_code);
        return (sign > 0 && ord.is_gt()) || (sign < 0 && ord.is_lt());
    }
    if day != target.day {
        return sign * (i64::from(day) - i64::from(target.day)) > 0;
    }
    false
}

/// `CalendarDateUntil(calendar, one, two, largestUnit)`.
pub(crate) fn date_until(cal: Calendar, one: IsoDate, two: IsoDate, largest: Unit) -> DateDur {
    if cal == Calendar::Iso8601 {
        return super::round::iso_date_until(one, two, largest);
    }
    let sign = -i64::from(iso::compare_date(one, two));
    if sign == 0 {
        return DateDur::default();
    }
    if largest == Unit::Day || largest == Unit::Week {
        let mut days = iso::date_epoch_days(two) - iso::date_epoch_days(one);
        let mut weeks = 0;
        if largest == Unit::Week {
            weeks = days / 7;
            days %= 7;
        }
        return DateDur {
            y: 0,
            m: 0,
            w: weeks,
            d: days,
        };
    }

    let c1 = iso_to_cal(cal, one);
    let c2 = iso_to_cal(cal, two);
    let mut years = 0i64;
    let mut months = 0i64;

    if largest == Unit::Year {
        let diff_y = c2.year - c1.year;
        if diff_y != 0 {
            let constrained_mc = constrain_month_code(cal, c2.year, c1.month_code);
            let exceeds = cal_surpasses(sign, c2.year, c1.month_code, c1.day, &c2)
                || cal_surpasses(sign, c2.year, constrained_mc, c1.day, &c2);
            years = if exceeds { diff_y - sign } else { diff_y };
        }
        let mut cur_y = c1.year + years;
        let mut cur_m = constrain_mc_to_ordinal(cal, cur_y, c1.month_code);
        for _ in 0..32 {
            let (next_y, next_m) = if sign > 0 {
                if cur_m < months_in_year(cal, cur_y) {
                    (cur_y, cur_m + 1)
                } else {
                    (cur_y + 1, 1)
                }
            } else if cur_m > 1 {
                (cur_y, cur_m - 1)
            } else {
                (cur_y - 1, months_in_year(cal, cur_y - 1))
            };
            let next_mc = ordinal_to_month_code(cal, next_y, next_m);
            if cal_surpasses(sign, next_y, next_mc, c1.day, &c2) {
                break;
            }
            cur_y = next_y;
            cur_m = next_m;
            months += sign;
        }
    } else {
        // largest == Unit::Month
        let m_diff = total_ordinal_months(cal, c2.year, c2.month) - total_ordinal_months(cal, c1.year, c1.month);
        if m_diff != 0 {
            let exceeds = sign * (i64::from(c1.day) - i64::from(c2.day)) > 0;
            months = if exceeds { m_diff - sign } else { m_diff };
        }
    }

    let intermediate = date_add(
        cal,
        one,
        DateDur {
            y: years,
            m: months,
            w: 0,
            d: 0,
        },
        true,
    )
    .unwrap_or(one);
    let days = iso::date_epoch_days(two) - iso::date_epoch_days(intermediate);
    DateDur {
        y: years,
        m: months,
        w: 0,
        d: days,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn umalqura_and_lunisolar_tables_are_continuous() {
        let u = umalqura_table();
        assert_eq!(u[0].start_day, islamic_tabular_year_start(ISLAMIC_CIVIL_EPOCH, UMAL_MIN));
        for w in u.windows(2) {
            assert_eq!(w[0].end_day(), w[1].start_day);
        }
        assert_eq!(
            u[u.len() - 1].end_day(),
            islamic_tabular_year_start(ISLAMIC_CIVIL_EPOCH, UMAL_MAX + 1)
        );

        for cal in [Calendar::Chinese, Calendar::Dangi] {
            let t = lunisolar_table(cal);
            for w in t.windows(2) {
                assert_eq!(w[0].end_day(), w[1].start_day);
            }
            // Check stitching across LUNI_MIN and LUNI_MAX boundaries.
            for y in [LUNI_MIN - 2, LUNI_MIN - 1, LUNI_MIN, LUNI_MAX, LUNI_MAX + 1, LUNI_MAX + 2] {
                let a = lunisolar_year_info(cal, y);
                let b = lunisolar_year_info(cal, y + 1);
                assert_eq!(a.end_day(), b.start_day, "stitch mismatch at {cal:?} {y}");
            }
            // Extreme years round-trip cleanly.
            for y in [-250_000, 1900, 2023, 2100, 250_000] {
                let iso_d = cal_to_iso(cal, y, 1, 1);
                let back = iso_to_cal(cal, iso_d);
                assert_eq!((back.year, back.month, back.day), (y, 1, 1));
            }
        }
    }

    #[test]
    fn hebrew_and_persian_and_japanese_spot_checks() {
        // Hebrew 5784 is a leap year (13 months, M05L = month 6).
        let h = cal_to_iso(Calendar::Hebrew, 5784, 6, 15);
        let back = iso_to_cal(Calendar::Hebrew, h);
        assert_eq!((back.year, back.month, back.month_code, back.day), (5784, 6, (5, true), 15));
        assert!(back.in_leap_year);

        // Hebrew 5806/5807 boundary (ICU-22579 regression check): 5806 is leap with 384 days (not 385), 5807 starts 2046-10-01.
        assert_eq!(hebrew_days_in_year(5806), 384);
        assert_eq!(
            iso::date_from_epoch_days(hebrew_year_start(5807)),
            IsoDate { year: 2046, month: 10, day: 1 }
        );

        // Japanese Meiji 6 starts 1873-01-01; 1872-12-31 is CE 1872.
        let m6 = iso_to_cal(Calendar::Japanese, IsoDate { year: 1873, month: 1, day: 1 });
        assert_eq!((m6.era, m6.era_year), (Some("meiji"), Some(6)));
        let ce1872 = iso_to_cal(Calendar::Japanese, IsoDate { year: 1872, month: 12, day: 31 });
        assert_eq!((ce1872.era, ce1872.era_year), (Some("ce"), Some(1872)));
    }
}
