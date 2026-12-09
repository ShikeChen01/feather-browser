//! Settings and on-disk state, stored in `%LOCALAPPDATA%\Feather`.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Default search engine URL template (`{}` is replaced with the query).
pub const DEFAULT_SEARCH_URL: &str = "https://html.duckduckgo.com/html/?q={}";
/// Upper bound for tab freeze delay (24 hours).
pub const MAX_SUSPEND_SECS: u64 = 86_400;
/// Upper bound for tab unload delay (7 days).
pub const MAX_DISCARD_SECS: u64 = 604_800;
/// Upper bound for total browser memory budget (64 GiB).
pub const MAX_MEMORY_BUDGET_MB: u64 = 65_536;
const MAX_SEARCH_URL_LEN: usize = 2048;

/// Rendering engine backend for content tabs.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum EngineKind {
    /// Feather's experimental sandboxed pure-Rust browser engine (`--engine feather`).
    Feather,
    /// Memory-tuned Windows WebView2 runtime with native Win32 toolbar (flagship default).
    #[default]
    WebView2,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default)]
pub struct Config {
    /// Rendering engine used for content tabs (`webview2` or `feather`).
    pub engine: EngineKind,
    /// Use Feather Lite's pure-Win32 native toolbar (zero `msedgewebview2.exe`
    /// processes) when `engine == EngineKind::Feather`.
    pub native_ui: bool,
    /// Search engine; `{}` is replaced with the query.
    pub search_url: String,
    /// Seconds a background tab stays runnable before it is frozen.
    pub suspend_after_secs: u64,
    /// Seconds a background tab is kept before it is unloaded completely.
    /// 0 disables time-based unloading.
    pub discard_after_secs: u64,
    /// When the browser's total private working set exceeds this many MB,
    /// the least recently used background tabs are unloaded. 0 disables it.
    pub memory_budget_mb: u64,
    /// Block requests to known advertising and tracking domains.
    pub block_trackers: bool,
    /// Reopen the previous tabs on start (only the active one is loaded).
    pub restore_session: bool,
    /// Let tabs showing the same site share one renderer process. Fewer
    /// processes and less committed memory, but background tabs can no
    /// longer be trimmed separately and one crash takes all of them down.
    pub process_per_site: bool,
    /// Port on 127.0.0.1 that serves the Chrome DevTools Protocol, so agents
    /// and tools such as Puppeteer or Playwright can drive the browser.
    /// 0 keeps it closed, which is the default: the port has no password,
    /// and any program on this machine that connects controls every tab.
    pub remote_debugging_port: u16,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            engine: EngineKind::WebView2,
            native_ui: true,
            search_url: DEFAULT_SEARCH_URL.into(),
            suspend_after_secs: 30,
            discard_after_secs: 600,
            memory_budget_mb: 1200,
            block_trackers: true,
            restore_session: true,
            process_per_site: false,
            remote_debugging_port: 0,
        }
    }
}

/// Partial settings update sent from the built-in Settings panel.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SettingsUpdate {
    pub search_url: Option<String>,
    pub engine: Option<String>,
    pub block_trackers: Option<bool>,
    pub restore_session: Option<bool>,
    pub suspend_secs: Option<u64>,
    pub discard_secs: Option<u64>,
    pub budget_mb: Option<u64>,
}

impl SettingsUpdate {
    /// Extracts optional settings fields from a UI IPC JSON payload, ignoring
    /// missing or mistyped keys safely.
    pub fn from_json(value: &serde_json::Value) -> Self {
        Self {
            search_url: value
                .get("searchUrl")
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned),
            engine: value
                .get("engine")
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned),
            block_trackers: value
                .get("blockTrackers")
                .and_then(serde_json::Value::as_bool),
            restore_session: value
                .get("restoreSession")
                .and_then(serde_json::Value::as_bool),
            suspend_secs: value.get("suspendSecs").and_then(serde_json::Value::as_u64),
            discard_secs: value.get("discardSecs").and_then(serde_json::Value::as_u64),
            budget_mb: value.get("budgetMb").and_then(serde_json::Value::as_u64),
        }
    }
}

/// Validates a search URL template supplied by the Settings UI.
///
/// Must start with `https://` or `http://`, have a non-empty host, contain the
/// `{}` query placeholder, stay within [`MAX_SEARCH_URL_LEN`], and contain no
/// control characters.
pub fn is_valid_search_url(raw: &str) -> bool {
    let url = raw.trim();
    if url.is_empty() || url.len() > MAX_SEARCH_URL_LEN {
        return false;
    }
    if url.chars().any(char::is_control) || !url.contains("{}") {
        return false;
    }
    let rest = if url.len() >= 8 && url[..8].eq_ignore_ascii_case("https://") {
        &url[8..]
    } else if url.len() >= 7 && url[..7].eq_ignore_ascii_case("http://") {
        &url[7..]
    } else {
        return false;
    };
    let host_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let host = &rest[..host_end];
    !host.is_empty()
        && !host
            .chars()
            .any(|c| c.is_whitespace() || c == '{' || c == '}')
}

impl Config {
    /// Applies a validated partial settings update in place.
    ///
    /// Invalid search URLs or unknown engine identifiers are safely ignored,
    /// and numeric fields are clamped to safe bounds. Returns `true` if at
    /// least one valid field was applied.
    pub fn apply_settings_update(&mut self, update: &SettingsUpdate) -> bool {
        let mut applied = false;
        if let Some(raw_url) = update.search_url.as_deref()
            && is_valid_search_url(raw_url)
        {
            self.search_url = raw_url.trim().to_owned();
            applied = true;
        }
        if let Some(engine) = update.engine.as_deref() {
            if engine.eq_ignore_ascii_case("feather") {
                self.engine = EngineKind::Feather;
                applied = true;
            } else if engine.eq_ignore_ascii_case("webview2") {
                self.engine = EngineKind::WebView2;
                applied = true;
            }
        }
        if let Some(block) = update.block_trackers {
            self.block_trackers = block;
            applied = true;
        }
        if let Some(restore) = update.restore_session {
            self.restore_session = restore;
            applied = true;
        }
        if let Some(suspend) = update.suspend_secs {
            self.suspend_after_secs = suspend.min(MAX_SUSPEND_SECS);
            applied = true;
        }
        if let Some(discard) = update.discard_secs {
            self.discard_after_secs = discard.min(MAX_DISCARD_SECS);
            applied = true;
        }
        if let Some(budget) = update.budget_mb {
            self.memory_budget_mb = budget.min(MAX_MEMORY_BUDGET_MB);
            applied = true;
        }
        applied
    }

    /// Resets user-facing settings back to [`Config::default`], preserving
    /// `remote_debugging_port` and `native_ui`.
    pub fn reset_user_settings(&mut self) {
        let port = self.remote_debugging_port;
        let native_ui = self.native_ui;
        *self = Self::default();
        self.remote_debugging_port = port;
        self.native_ui = native_ui;
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct SavedTab {
    pub url: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub favicon: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct Session {
    #[serde(default)]
    pub tabs: Vec<SavedTab>,
    #[serde(default)]
    pub active: usize,
}

/// Where the window was when Feather last closed: the frame it has when it
/// is neither maximised nor minimised, in physical pixels, and whether it
/// was maximised.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct WindowPlace {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    #[serde(default)]
    pub maximized: bool,
}

impl WindowPlace {
    /// True when enough of the title bar lies on one of `monitors`
    /// (`(x, y, width, height)` each) to grab the window with the mouse.
    /// A window saved on a monitor that has since been unplugged fails this.
    pub fn reachable(&self, monitors: &[(i32, i32, u32, u32)]) -> bool {
        const GRAB_WIDTH: i64 = 120;
        const GRAB_HEIGHT: i64 = 30;
        let (left, top) = (i64::from(self.x), i64::from(self.y));
        let right = left + i64::from(self.width);
        monitors.iter().any(|&(x, y, width, height)| {
            let (x, y) = (i64::from(x), i64::from(y));
            let overlap = right.min(x + i64::from(width)) - left.max(x);
            overlap >= GRAB_WIDTH && top >= y && top + GRAB_HEIGHT <= y + i64::from(height)
        })
    }
}

pub fn load_window(dir: &Path) -> Option<WindowPlace> {
    let text = std::fs::read_to_string(dir.join("window.json")).ok()?;
    let place: WindowPlace = serde_json::from_str(&text).ok()?;
    (place.width >= 200 && place.height >= 150).then_some(place)
}

pub fn save_window(dir: &Path, place: &WindowPlace) {
    if let Ok(text) = serde_json::to_string(place) {
        let _ = std::fs::write(dir.join("window.json"), text);
    }
}

/// Resolves the per-edition user data directory under `%LOCALAPPDATA%` so
/// Feather Lite and Feather Full never overwrite each other's config, session,
/// bookmarks, or history when installed side-by-side.
///
/// Always honors `FEATHER_DATA_DIR` when explicitly set (for portable installs,
/// benchmarks, and tests).
pub fn data_dir_for(engine: Option<EngineKind>) -> PathBuf {
    if let Some(dir) = std::env::var_os("FEATHER_DATA_DIR").filter(|v| !v.is_empty()) {
        return PathBuf::from(dir);
    }
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    edition_data_dir_from(&base, engine)
}

pub fn edition_data_dir_from(local_app_data: &Path, engine: Option<EngineKind>) -> PathBuf {
    match engine {
        Some(EngineKind::Feather) => local_app_data.join("Feather Lite"),
        Some(EngineKind::WebView2) | None => local_app_data.join("Feather"),
    }
}

/// On first launch of an edition's dedicated profile folder, migrates `config.json`
/// and `bookmarks.json` from the legacy `%LOCALAPPDATA%\Feather` directory if its
/// configured engine matches `engine`.
pub fn migrate_legacy_config_if_needed(target_dir: &Path, engine: EngineKind) {
    if std::env::var_os("FEATHER_DATA_DIR").is_some_and(|v| !v.is_empty()) {
        return;
    }
    if target_dir.join("config.json").is_file() {
        return;
    }
    let Some(base) = std::env::var_os("LOCALAPPDATA").map(PathBuf::from) else {
        return;
    };
    let legacy_dir = base.join("Feather");
    if legacy_dir == target_dir {
        return;
    }
    let legacy_cfg_path = legacy_dir.join("config.json");
    let Ok(text) = std::fs::read_to_string(&legacy_cfg_path) else {
        return;
    };
    let Ok(parsed) = serde_json::from_str::<Config>(&text) else {
        return;
    };
    if parsed.engine != engine {
        return;
    }
    let _ = std::fs::create_dir_all(target_dir);
    let _ = std::fs::copy(&legacy_cfg_path, target_dir.join("config.json"));
    let legacy_bm = legacy_dir.join("bookmarks.json");
    if legacy_bm.is_file() && !target_dir.join("bookmarks.json").exists() {
        let _ = std::fs::copy(legacy_bm, target_dir.join("bookmarks.json"));
    }
}

// ---- Bookmarks & visited history -------------------------------------------

const MAX_BOOKMARKS: usize = 500;
const MAX_HISTORY_ENTRIES: usize = 500;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Bookmark {
    pub url: String,
    #[serde(default)]
    pub title: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct HistoryEntry {
    pub url: String,
    #[serde(default)]
    pub title: String,
    #[serde(default = "default_visits")]
    pub visits: u32,
}

fn default_visits() -> u32 {
    1
}

fn is_persistable_url(url: &str) -> bool {
    let trimmed = url.trim();
    !trimmed.is_empty()
        && (trimmed.starts_with("https://") || trimmed.starts_with("http://"))
}

pub fn load_bookmarks(dir: &Path) -> Vec<Bookmark> {
    std::fs::read_to_string(dir.join("bookmarks.json"))
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

pub fn save_bookmarks(dir: &Path, bookmarks: &[Bookmark]) {
    let Ok(text) = serde_json::to_string_pretty(bookmarks) else {
        return;
    };
    let _ = std::fs::create_dir_all(dir);
    let tmp = dir.join("bookmarks.json.tmp");
    if std::fs::write(&tmp, text).is_ok()
        && std::fs::rename(&tmp, dir.join("bookmarks.json")).is_err()
    {
        let _ = std::fs::remove_file(&tmp);
    }
}

pub fn is_bookmarked(bookmarks: &[Bookmark], url: &str) -> bool {
    let target = url.trim();
    !target.is_empty() && bookmarks.iter().any(|b| b.url == target)
}

/// Adds or removes `url` from `bookmarks`. Returns `true` if now bookmarked.
pub fn toggle_bookmark(bookmarks: &mut Vec<Bookmark>, url: &str, title: &str) -> bool {
    let target = url.trim();
    if !is_persistable_url(target) {
        return false;
    }
    if let Some(pos) = bookmarks.iter().position(|b| b.url == target) {
        bookmarks.remove(pos);
        return false;
    }
    let clean_title = if title.trim().is_empty() {
        target
    } else {
        title.trim()
    };
    bookmarks.insert(
        0,
        Bookmark {
            url: target.to_owned(),
            title: clean_title.chars().take(80).collect(),
        },
    );
    if bookmarks.len() > MAX_BOOKMARKS {
        bookmarks.truncate(MAX_BOOKMARKS);
    }
    true
}

pub fn load_history(dir: &Path) -> Vec<HistoryEntry> {
    std::fs::read_to_string(dir.join("history.json"))
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

pub fn save_history(dir: &Path, history: &[HistoryEntry]) {
    let Ok(text) = serde_json::to_string(history) else {
        return;
    };
    let _ = std::fs::create_dir_all(dir);
    let tmp = dir.join("history.json.tmp");
    if std::fs::write(&tmp, text).is_ok()
        && std::fs::rename(&tmp, dir.join("history.json")).is_err()
    {
        let _ = std::fs::remove_file(&tmp);
    }
}

pub fn record_history(history: &mut Vec<HistoryEntry>, url: &str, title: &str) -> bool {
    let target = url.trim();
    if !is_persistable_url(target) {
        return false;
    }
    let clean_title = title.trim();
    if let Some(pos) = history.iter().position(|h| h.url == target) {
        let mut entry = history.remove(pos);
        entry.visits = entry.visits.saturating_add(1);
        if !clean_title.is_empty() {
            entry.title = clean_title.chars().take(120).collect();
        }
        history.insert(0, entry);
        return true;
    }
    history.insert(
        0,
        HistoryEntry {
            url: target.to_owned(),
            title: clean_title.chars().take(120).collect(),
            visits: 1,
        },
    );
    if history.len() > MAX_HISTORY_ENTRIES {
        history.truncate(MAX_HISTORY_ENTRIES);
    }
    true
}

/// Returns up to `limit` deduplicated URLs (bookmarks first, then recent/frequent
/// visited URLs) for fast inline address-bar autocomplete.
pub fn top_suggestions(
    bookmarks: &[Bookmark],
    history: &[HistoryEntry],
    limit: usize,
) -> Vec<String> {
    let mut out = Vec::with_capacity(limit.min(bookmarks.len() + history.len()));
    for b in bookmarks {
        if out.len() >= limit {
            break;
        }
        if !out.iter().any(|u| u == &b.url) {
            out.push(b.url.clone());
        }
    }
    for h in history {
        if out.len() >= limit {
            break;
        }
        if !out.iter().any(|u| u == &h.url) {
            out.push(h.url.clone());
        }
    }
    out
}

/// Loads the config, writing the defaults on first run so they are easy to edit.
pub fn load_config(dir: &Path) -> Config {
    let path = dir.join("config.json");
    match std::fs::read_to_string(&path) {
        Ok(text) => match serde_json::from_str(&text) {
            Ok(config) => config,
            Err(error) => {
                eprintln!("feather: ignoring {}: {error}", path.display());
                Config::default()
            }
        },
        Err(_) => {
            let config = Config::default();
            save_config(dir, &config);
            config
        }
    }
}

/// Writes `config` atomically through a temp file + rename so a crash mid-write
/// cannot leave a truncated `config.json` behind.
pub fn save_config(dir: &Path, config: &Config) {
    let Ok(text) = serde_json::to_string_pretty(config) else {
        return;
    };
    let _ = std::fs::create_dir_all(dir);
    let tmp = dir.join("config.json.tmp");
    if std::fs::write(&tmp, text).is_ok() && std::fs::rename(&tmp, dir.join("config.json")).is_err()
    {
        let _ = std::fs::remove_file(&tmp);
    }
}

pub fn load_session(dir: &Path) -> Session {
    std::fs::read_to_string(dir.join("session.json"))
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

/// Writes the session through a temp file so a crash mid-write cannot
/// leave a truncated session behind.
pub fn save_session(dir: &Path, session: &Session) {
    let Ok(text) = serde_json::to_string(session) else {
        return;
    };
    let tmp = dir.join("session.json.tmp");
    if std::fs::write(&tmp, text).is_ok() {
        let _ = std::fs::rename(&tmp, dir.join("session.json"));
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Config, DEFAULT_SEARCH_URL, EngineKind, MAX_DISCARD_SECS, MAX_MEMORY_BUDGET_MB,
        MAX_SUSPEND_SECS, SettingsUpdate, WindowPlace, edition_data_dir_from, is_bookmarked,
        is_valid_search_url, load_bookmarks, load_config, load_history, record_history,
        save_bookmarks, save_config, save_history, toggle_bookmark, top_suggestions,
    };

    const MONITORS: [(i32, i32, u32, u32); 2] = [(0, 0, 1920, 1080), (1920, 0, 2560, 1440)];

    #[test]
    fn config_defaults_to_feather_and_duckduckgo_and_parses_webview2() {
        let default = Config::default();
        assert_eq!(default.engine, EngineKind::WebView2);
        assert!(default.native_ui);
        assert_eq!(default.search_url, DEFAULT_SEARCH_URL);
        assert_eq!(default.search_url, "https://html.duckduckgo.com/html/?q={}");

        // Config JSON omitting `engine` and `search_url` defaults to WebView2 + native UI + DuckDuckGo.
        let minimal = r#"{"block_trackers": false, "remote_debugging_port": 9222}"#;
        let parsed: Config = serde_json::from_str(minimal).expect("minimal config JSON");
        assert_eq!(parsed.engine, EngineKind::WebView2);
        assert!(parsed.native_ui);
        assert_eq!(parsed.search_url, DEFAULT_SEARCH_URL);
        assert!(!parsed.block_trackers);
        assert_eq!(parsed.remote_debugging_port, 9222);

        // Explicit `"engine": "feather"` round-trips cleanly.
        let rust_json = r#"{"engine": "feather", "remote_debugging_port": 9333}"#;
        let rust_cfg: Config = serde_json::from_str(rust_json).expect("feather config JSON");
        assert_eq!(rust_cfg.engine, EngineKind::Feather);
        assert_eq!(rust_cfg.remote_debugging_port, 9333);

        let serialized = serde_json::to_string(&rust_cfg).expect("serialize config");
        assert!(serialized.contains(r#""engine":"feather""#));
        let roundtrip: Config = serde_json::from_str(&serialized).expect("roundtrip config");
        assert_eq!(roundtrip.engine, EngineKind::Feather);
    }

    #[test]
    fn save_config_writes_atomically_and_overwrites_cleanly() {
        let dir =
            std::env::temp_dir().join(format!("feather-save-config-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);

        let initial = Config {
            engine: EngineKind::Feather,
            search_url: "https://lite.duckduckgo.com/lite/?q={}".into(),
            suspend_after_secs: 10,
            discard_after_secs: 120,
            memory_budget_mb: 512,
            block_trackers: false,
            restore_session: false,
            ..Config::default()
        };
        save_config(&dir, &initial);
        assert!(!dir.join("config.json.tmp").exists());

        let loaded = load_config(&dir);
        assert_eq!(loaded.engine, EngineKind::Feather);
        assert_eq!(loaded.search_url, "https://lite.duckduckgo.com/lite/?q={}");
        assert_eq!(loaded.suspend_after_secs, 10);
        assert_eq!(loaded.discard_after_secs, 120);
        assert_eq!(loaded.memory_budget_mb, 512);
        assert!(!loaded.block_trackers);
        assert!(!loaded.restore_session);

        // Second save overwrites existing config.json cleanly.
        let updated = Config {
            engine: EngineKind::WebView2,
            search_url: "https://www.bing.com/search?q={}".into(),
            ..loaded
        };
        save_config(&dir, &updated);
        assert!(!dir.join("config.json.tmp").exists());
        let reloaded = load_config(&dir);
        assert_eq!(reloaded.engine, EngineKind::WebView2);
        assert_eq!(reloaded.search_url, "https://www.bing.com/search?q={}");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn settings_update_validates_search_url_and_caps_bounds() {
        assert!(is_valid_search_url(
            "https://html.duckduckgo.com/html/?q={}"
        ));
        assert!(is_valid_search_url("http://localhost:8080/search?q={}"));
        assert!(is_valid_search_url(
            "  https://search.brave.com/search?q={}  "
        ));
        assert!(!is_valid_search_url("https://example.com/search"));
        assert!(!is_valid_search_url("javascript:alert({})"));
        assert!(!is_valid_search_url("file:///C:/{}"));
        assert!(!is_valid_search_url("https://{}/search"));
        assert!(!is_valid_search_url("https://example.com/?q={}\r\nX: 1"));
        assert!(!is_valid_search_url(&format!(
            "https://example.com/?q={{}}&pad={}",
            "a".repeat(2100)
        )));

        let mut cfg = Config::default();

        // Invalid search URL and unknown engine are rejected without mutating config.
        let invalid = SettingsUpdate::from_json(&serde_json::json!({
            "searchUrl": "javascript:alert({})",
            "engine": "gecko",
        }));
        assert!(!cfg.apply_settings_update(&invalid));
        assert_eq!(cfg.search_url, DEFAULT_SEARCH_URL);
        assert_eq!(cfg.engine, EngineKind::WebView2);

        // Valid fields apply and out-of-range numeric values are capped safely.
        let valid = SettingsUpdate::from_json(&serde_json::json!({
            "searchUrl": "  https://en.wikipedia.org/w/index.php?search={}  ",
            "engine": "feather",
            "blockTrackers": false,
            "restoreSession": false,
            "suspendSecs": 999_999,
            "discardSecs": 9_999_999,
            "budgetMb": 999_999,
        }));
        assert!(cfg.apply_settings_update(&valid));
        assert_eq!(
            cfg.search_url,
            "https://en.wikipedia.org/w/index.php?search={}"
        );
        assert_eq!(cfg.engine, EngineKind::Feather);
        assert!(!cfg.block_trackers);
        assert!(!cfg.restore_session);
        assert_eq!(cfg.suspend_after_secs, MAX_SUSPEND_SECS);
        assert_eq!(cfg.discard_after_secs, MAX_DISCARD_SECS);
        assert_eq!(cfg.memory_budget_mb, MAX_MEMORY_BUDGET_MB);
    }

    #[test]
    fn reset_user_settings_restores_defaults_and_preserves_cdp_port() {
        let mut cfg = Config {
            engine: EngineKind::WebView2,
            native_ui: false,
            search_url: "https://www.google.com/search?q={}".into(),
            suspend_after_secs: 120,
            discard_after_secs: 1800,
            memory_budget_mb: 2400,
            block_trackers: false,
            restore_session: false,
            process_per_site: true,
            remote_debugging_port: 9222,
        };
        cfg.reset_user_settings();

        assert_eq!(cfg.engine, EngineKind::WebView2);
        assert_eq!(cfg.search_url, DEFAULT_SEARCH_URL);
        assert_eq!(cfg.suspend_after_secs, 30);
        assert_eq!(cfg.discard_after_secs, 600);
        assert_eq!(cfg.memory_budget_mb, 1200);
        assert!(cfg.block_trackers);
        assert!(cfg.restore_session);
        assert!(!cfg.process_per_site);
        assert_eq!(cfg.remote_debugging_port, 9222);
    }

    fn place(x: i32, y: i32) -> WindowPlace {
        WindowPlace {
            x,
            y,
            width: 1280,
            height: 840,
            maximized: false,
        }
    }

    #[test]
    fn a_saved_window_must_still_be_reachable() {
        assert!(place(100, 100).reachable(&MONITORS));
        assert!(place(2500, 200).reachable(&MONITORS), "second monitor");
        assert!(
            place(-1000, 50).reachable(&MONITORS),
            "partly off the left edge"
        );
        assert!(!place(-1250, 50).reachable(&MONITORS), "only a sliver left");
        assert!(
            !place(100, -40).reachable(&MONITORS),
            "title bar above the screen"
        );
        assert!(
            !place(100, 1070).reachable(&MONITORS),
            "title bar below the screen"
        );
        assert!(
            !place(6000, 100).reachable(&MONITORS),
            "monitor was unplugged"
        );
        assert!(!place(100, 100).reachable(&[]));
    }

    #[test]
    fn edition_data_dirs_are_isolated_and_bookmarks_and_history_persist() {
        let base = std::path::Path::new(r"C:\Users\Test\AppData\Local");
        let lite = edition_data_dir_from(base, Some(EngineKind::Feather));
        let full = edition_data_dir_from(base, Some(EngineKind::WebView2));
        let default_dir = edition_data_dir_from(base, None);
        assert_ne!(lite, full);
        assert_eq!(full, default_dir);

        let dir = std::env::temp_dir().join(format!(
            "feather-bookmarks-history-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);

        let mut bookmarks = Vec::new();
        assert!(!toggle_bookmark(&mut bookmarks, "about:blank", "Blank"));
        assert!(toggle_bookmark(
            &mut bookmarks,
            "https://www.rust-lang.org/",
            "Rust"
        ));
        assert!(is_bookmarked(&bookmarks, "https://www.rust-lang.org/"));
        save_bookmarks(&dir, &bookmarks);
        assert_eq!(load_bookmarks(&dir), bookmarks);
        assert!(!toggle_bookmark(
            &mut bookmarks,
            "https://www.rust-lang.org/",
            "Rust"
        ));
        assert!(!is_bookmarked(&bookmarks, "https://www.rust-lang.org/"));
        assert!(toggle_bookmark(
            &mut bookmarks,
            "https://github.com/rust-lang/rust",
            "GitHub"
        ));

        let mut history = Vec::new();
        assert!(!record_history(&mut history, "data:text/html,hi", "Hi"));
        assert!(record_history(
            &mut history,
            "https://www.python.org/",
            "Python"
        ));
        assert!(record_history(
            &mut history,
            "https://github.com/rust-lang/rust",
            "GitHub"
        ));
        assert!(record_history(
            &mut history,
            "https://www.python.org/",
            "Welcome to Python.org"
        ));
        assert_eq!(history[0].url, "https://www.python.org/");
        assert_eq!(history[0].visits, 2);
        save_history(&dir, &history);
        assert_eq!(load_history(&dir), history);

        let sugg = top_suggestions(&bookmarks, &history, 10);
        assert_eq!(
            sugg,
            vec![
                "https://github.com/rust-lang/rust".to_owned(),
                "https://www.python.org/".to_owned(),
            ]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
