//! Settings and on-disk state, stored in `%LOCALAPPDATA%\Feather`.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default)]
pub struct Config {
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
            search_url: "https://www.google.com/search?q={}".into(),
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
            if let Ok(text) = serde_json::to_string_pretty(&config) {
                let _ = std::fs::write(&path, text);
            }
            config
        }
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
    use super::WindowPlace;

    const MONITORS: [(i32, i32, u32, u32); 2] = [(0, 0, 1920, 1080), (1920, 0, 2560, 1440)];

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
