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
    /// Feather's own sandboxed pure-Rust browser engine (`feather-viewer --content-worker`) — default.
    #[default]
    Feather,
    /// Windows WebView2 (Chromium-based) runtime for compatibility mode.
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
            engine: EngineKind::Feather,
            native_ui: false,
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

pub fn data_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("FEATHER_DATA_DIR") {
        return PathBuf::from(dir);
    }
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    base.join("Feather")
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
        MAX_SUSPEND_SECS, SettingsUpdate, WindowPlace, is_valid_search_url, load_config,
        save_config,
    };

    const MONITORS: [(i32, i32, u32, u32); 2] = [(0, 0, 1920, 1080), (1920, 0, 2560, 1440)];

    #[test]
    fn config_defaults_to_feather_and_duckduckgo_and_parses_webview2() {
        let default = Config::default();
        assert_eq!(default.engine, EngineKind::Feather);
        assert_eq!(default.search_url, DEFAULT_SEARCH_URL);
        assert_eq!(default.search_url, "https://html.duckduckgo.com/html/?q={}");

        // Config JSON omitting `engine` and `search_url` defaults to Feather + DuckDuckGo.
        let minimal = r#"{"block_trackers": false, "remote_debugging_port": 9222}"#;
        let parsed: Config = serde_json::from_str(minimal).expect("minimal config JSON");
        assert_eq!(parsed.engine, EngineKind::Feather);
        assert_eq!(parsed.search_url, DEFAULT_SEARCH_URL);
        assert!(!parsed.block_trackers);
        assert_eq!(parsed.remote_debugging_port, 9222);

        // Explicit `"engine": "webview2"` round-trips cleanly.
        let wv2_json = r#"{"engine": "webview2", "remote_debugging_port": 9333}"#;
        let wv2: Config = serde_json::from_str(wv2_json).expect("webview2 config JSON");
        assert_eq!(wv2.engine, EngineKind::WebView2);
        assert_eq!(wv2.remote_debugging_port, 9333);

        let serialized = serde_json::to_string(&wv2).expect("serialize config");
        assert!(serialized.contains(r#""engine":"webview2""#));
        let roundtrip: Config = serde_json::from_str(&serialized).expect("roundtrip config");
        assert_eq!(roundtrip.engine, EngineKind::WebView2);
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
        assert_eq!(cfg.engine, EngineKind::Feather);

        // Valid fields apply and out-of-range numeric values are capped safely.
        let valid = SettingsUpdate::from_json(&serde_json::json!({
            "searchUrl": "  https://en.wikipedia.org/w/index.php?search={}  ",
            "engine": "webview2",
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
        assert_eq!(cfg.engine, EngineKind::WebView2);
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

        assert_eq!(cfg.engine, EngineKind::Feather);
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
}
