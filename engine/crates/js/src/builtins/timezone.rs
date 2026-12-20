//! Time zones for `Date`, `Intl` and `Temporal`, over `feather-icu` (the
//! IANA database of Windows' `icu.dll`, with every historical transition).
//!
//! The zone of the process is the host's (`feather_icu::TimeZone::local`),
//! unless the environment variable `FEATHER_TZ` names another (an IANA
//! name such as `UTC` or `America/New_York`): tests that want a fixed zone
//! set it. Both are read once per process. Without ICU, every zone is UTC.

use feather_icu::TimeZone;
use std::sync::{Mutex, OnceLock};

/// Zones opened so far, by the identifier they were asked for. ICU's
/// handles are shared (`Arc`), so a zone is opened once per process.
static ZONES: Mutex<Vec<(String, Option<TimeZone>)>> = Mutex::new(Vec::new());

/// More zones than this are opened afresh each time instead of kept.
const MAX_CACHED_ZONES: usize = 256;

/// The zone named `id` (an IANA name or link, matched as ICU matches it:
/// exactly), if ICU knows it.
pub(crate) fn zone(id: &str) -> Option<TimeZone> {
    let mut zones = match ZONES.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    if let Some((_, zone)) = zones.iter().find(|(name, _)| name == id) {
        return zone.clone();
    }
    let opened = TimeZone::from_iana(id).ok();
    if zones.len() < MAX_CACHED_ZONES {
        zones.push((id.to_string(), opened.clone()));
    }
    opened
}

/// The identifier of the process's zone: `FEATHER_TZ`, else the host's
/// zone as ICU names it, else `UTC`. Case-normalized and primary (an
/// ECMA-402 available named time zone identifier).
pub(crate) fn system_zone_id() -> &'static str {
    static ID: OnceLock<String> = OnceLock::new();
    ID.get_or_init(|| {
        let wanted = std::env::var("FEATHER_TZ").ok().filter(|s| !s.is_empty());
        let raw = match wanted {
            Some(id) => id,
            None => TimeZone::local()
                .map(|z| z.id().to_string())
                .unwrap_or_else(|_| "UTC".to_string()),
        };
        match available_named_zone(&raw) {
            Some((_, primary)) => primary,
            None => "UTC".to_string(),
        }
    })
}

/// The process's zone, if ICU has it (`None`: UTC).
pub(crate) fn system_zone() -> Option<TimeZone> {
    static ZONE: OnceLock<Option<TimeZone>> = OnceLock::new();
    ZONE.get_or_init(|| {
        let id = system_zone_id();
        if id == "UTC" { None } else { zone(id) }
    })
    .clone()
}

/// `local - utc` in milliseconds at `utc_ms` in the process's zone.
pub(crate) fn system_offset_ms(utc_ms: f64) -> f64 {
    match system_zone() {
        Some(zone) => {
            let offset = zone.offset_for_utc_ms(utc_ms);
            if offset.is_finite() { offset } else { 0.0 }
        }
        None => 0.0,
    }
}

/// The long English name of the process's zone at `utc_ms`, for
/// `Date.prototype.toString` ("Atlantic Daylight Time").
pub(crate) fn system_zone_name(utc_ms: f64) -> Option<String> {
    match system_zone() {
        Some(zone) => zone.display_name(utc_ms, "en-US"),
        None => Some("Coordinated Universal Time".to_string()),
    }
}

/// `local - utc` in milliseconds at `utc_ms` in the zone `id` (an
/// identifier from [`available_named_zone`]); `None` if ICU lacks it.
pub(crate) fn offset_ms(id: &str, utc_ms: f64) -> Option<f64> {
    if is_utc_alias(id) {
        return Some(0.0);
    }
    let offset = zone(id)?.offset_for_utc_ms(utc_ms);
    offset.is_finite().then_some(offset)
}

/// Validates an IANA time zone identifier and returns its canonical primary
/// identifier, or `None` if unrecognized.
pub fn validate_timezone_id(id: &str) -> Option<String> {
    available_named_zone(id).map(|(_, primary)| primary)
}

/// Signed offset `local - utc` in milliseconds at `utc_ms` for IANA zone `id`.
pub fn timezone_offset_ms(id: &str, utc_ms: f64) -> Option<f64> {
    offset_ms(id, utc_ms)
}

/// Long English display name for IANA zone `id` at `utc_ms` (for `Date.prototype.toString`).
pub fn timezone_display_name(id: &str, utc_ms: f64) -> Option<String> {
    if is_utc_alias(id) {
        return Some("Coordinated Universal Time".to_string());
    }
    zone(id).and_then(|z| z.display_name(utc_ms, "en-US"))
}

pub(crate) fn is_utc_alias(id: &str) -> bool {
    matches!(
        id,
        "UTC" | "Etc/UTC" | "Etc/GMT" | "GMT" | "Etc/UCT" | "UCT" | "Etc/Universal" | "Universal"
            | "Etc/Zulu" | "Zulu" | "Etc/Greenwich" | "Greenwich" | "Etc/GMT0" | "GMT0"
            | "Etc/GMT+0" | "GMT+0" | "Etc/GMT-0" | "GMT-0"
    )
}

/// Every identifier ICU knows (names and links), sorted, read once.
fn all_ids() -> &'static [String] {
    static IDS: OnceLock<Vec<String>> = OnceLock::new();
    IDS.get_or_init(|| {
        let mut ids = feather_icu::try_available_timezones(false).unwrap_or_default();
        // ICU lists CLDR's zone "Etc/Unknown" and the old Java-style
        // three-letter ids, which IANA does not have.
        ids.retain(|id| id != "Etc/Unknown" && !LEGACY_NON_IANA.contains(&id.as_str()));
        // Zones some ICU builds leave out of the list but know.
        for extra in ["Asia/Urumqi", "Asia/Kashgar"] {
            if !ids.iter().any(|i| i == extra) && feather_icu::TimeZone::from_iana(extra).is_ok() {
                ids.push(extra.to_string());
            }
        }
        ids.sort();
        ids.dedup();
        ids
    })
}

/// The three-letter ids ICU keeps from Java, which are not IANA names.
const LEGACY_NON_IANA: &[&str] = &[
    "ACT", "AET", "AGT", "ART", "AST", "BET", "BST", "CAT", "CNT", "CST", "CTT", "EAT", "ECT",
    "IET", "IST", "JST", "MIT", "NET", "NST", "PLT", "PNT", "PRT", "PST", "SST", "VST",
];

/// CLDR keeps the old names of some zones as their canonical ones; IANA
/// (and so ECMA-402) has renamed them.
const RENAMED: &[(&str, &str)] = &[
    ("Africa/Asmera", "Africa/Asmara"),
    ("America/Buenos_Aires", "America/Argentina/Buenos_Aires"),
    ("America/Catamarca", "America/Argentina/Catamarca"),
    ("America/Coral_Harbour", "America/Atikokan"),
    ("America/Cordoba", "America/Argentina/Cordoba"),
    ("America/Godthab", "America/Nuuk"),
    ("America/Indianapolis", "America/Indiana/Indianapolis"),
    ("America/Jujuy", "America/Argentina/Jujuy"),
    ("America/Louisville", "America/Kentucky/Louisville"),
    ("America/Mendoza", "America/Argentina/Mendoza"),
    ("Asia/Calcutta", "Asia/Kolkata"),
    ("Asia/Katmandu", "Asia/Kathmandu"),
    ("Asia/Rangoon", "Asia/Yangon"),
    ("Asia/Saigon", "Asia/Ho_Chi_Minh"),
    ("Atlantic/Faeroe", "Atlantic/Faroe"),
    ("Europe/Kiev", "Europe/Kyiv"),
    ("Pacific/Enderbury", "Pacific/Kanton"),
    ("Pacific/Ponape", "Pacific/Pohnpei"),
    ("Pacific/Truk", "Pacific/Chuuk"),
];

/// ECMA-402 GetAvailableNamedTimeZoneIdentifier: for an identifier matched
/// without regard to ASCII case, the identifier as the database spells it
/// and the primary identifier of its zone. `None`: not a named zone.
pub(crate) fn available_named_zone(id: &str) -> Option<(String, String)> {
    if id.is_empty() || id.len() > 64 || !id.is_ascii() {
        return None;
    }
    let ids = all_ids();
    let found = ids.iter().find(|known| known.eq_ignore_ascii_case(id));
    let identifier = match found {
        Some(known) => known.clone(),
        None => {
            // Without ICU, only UTC is known.
            if id.eq_ignore_ascii_case("UTC") {
                "UTC".to_string()
            } else {
                // A renamed zone ICU does not list under its new name.
                let renamed = RENAMED.iter().find(|(_, new)| new.eq_ignore_ascii_case(id))?;
                return Some((renamed.1.to_string(), renamed.1.to_string()));
            }
        }
    };
    Some((identifier.clone(), primary_of(&identifier)))
}

/// The primary identifier of the zone `identifier` (as the database
/// spells it).
fn primary_of(identifier: &str) -> String {
    if is_utc_alias(identifier) {
        return "UTC".to_string();
    }
    let canonical = feather_icu::canonical_timezone_id(identifier)
        .unwrap_or_else(|| identifier.to_string());
    if is_utc_alias(&canonical) {
        return "UTC".to_string();
    }
    match RENAMED.iter().find(|(old, _)| *old == canonical) {
        Some((_, new)) => (*new).to_string(),
        None => canonical,
    }
}

/// ECMA-402 AvailablePrimaryTimeZoneIdentifiers, sorted (for
/// `Intl.supportedValuesOf("timeZone")`).
pub(crate) fn available_primary_zones() -> Vec<String> {
    let mut out: Vec<String> = feather_icu::try_available_timezones(true)
        .unwrap_or_default()
        .into_iter()
        .filter(|id| id.contains('/') || id == "UTC")
        .filter(|id| !id.starts_with("SystemV/"))
        .map(|id| primary_of(&id))
        .collect();
    out.push("UTC".to_string());
    out.sort();
    out.dedup();
    out
}
