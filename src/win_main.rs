//! Feather Browser for Windows: memory-tuned WebView2 + pure-Win32 native UI.
//!
//! The Rust shell owns the window, the tab strip, and the memory policy; pages
//! are rendered by Windows WebView2 with memory-saving Chromium flags that leave
//! web platform features on; the C++ module in `native/` does
//! process-tree memory accounting, request blocking, and the pure-Win32 native
//! toolbar.
//!
//! Memory is kept down by never holding more engine than is on screen:
//! * an empty tab has no renderer at all (the start page lives in the native UI),
//! * a background tab is put in low-memory mode at once and frozen soon after,
//! * a tab left alone long enough, or any background tab once the whole
//!   browser passes its budget, is unloaded and only its URL is kept.

use std::cell::{Cell, RefCell};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tao::dpi::{LogicalSize, PhysicalPosition, PhysicalSize};
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy};
use tao::platform::windows::WindowExtWindows;
use tao::window::{Fullscreen, Icon, Window, WindowBuilder};
use webview2_com::Microsoft::Web::WebView2::Win32::{ICoreWebView2, ICoreWebView2Environment};
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::UI::WindowsAndMessaging::{
    GetWindowPlacement, SW_HIDE, SW_SHOWMAXIMIZED, SW_SHOWMINIMIZED, SetWindowPlacement,
    WINDOWPLACEMENT, WPF_RESTORETOMAXIMIZED,
};
use wry::{Rect, WebContext, WebView, WebViewBuilder, WebViewBuilderExtWindows, WebViewExtWindows};

use crate::{config, control, extensions, input, native, native_ui, single_instance, view};
use config::{Bookmark, Config, HistoryEntry, SavedTab, Session, WindowPlace};
use control::ControlRequest;
use extensions::Extensions;
use native_ui::{NativeBookmarkSummary, NativeTabSummary, NativeToolbar, NativeToolbarSnapshot};
use single_instance::SingleInstanceGuard;
use view::{BlockerShared, TabView};

const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Height of the tab strip plus toolbar, in logical pixels (see ui/index.html).
const CHROME_HEIGHT: f64 = 80.0;
/// WebView2 profile that holds nothing but the optional classic HTML toolbar.
const UI_PROFILE: &str = "FeatherUI";
/// Memory-saving Chromium flags passed to every WebView2 environment. They leave
/// web platform features (video, DRM, WebGL) on.
const BASE_BROWSER_ARGS: &str = concat!(
    "--disable-features=",
    "msWebOOUI,msPdfOOUI,",
    "BackForwardCache,",
    "SpareRendererForSitePerProcess,",
    "Prerender2,",
    "OptimizationHints,",
    "MediaRouter,",
    "Translate,",
    "CalculateNativeWinOcclusion ",
    "--js-flags=--optimize-for-size ",
    "--renderer-process-limit=6 ",
    "--disable-background-networking ",
    "--disable-component-update ",
    "--disable-domain-reliability ",
    "--disable-sync ",
    "--metrics-recording-only ",
    "--no-first-run ",
    "--no-default-browser-check"
);
/// Passed only while the DevTools port is open. Chromium holds back a new page's
/// first frame for up to 500 ms, and until then silently drops every key press
/// and click, even though DevTools reports them as delivered. That protects a
/// person from clicking what they cannot see yet, but a script loses its input.
/// Playwright, Puppeteer and ChromeDriver start Chromium with this switch too.
const ALLOW_EARLY_INPUT: &str = " --allow-pre-commit-input";
const TICK: Duration = Duration::from_secs(2);
/// How long to wait before asking a tab to freeze again after a refusal.
const SUSPEND_RETRY: Duration = Duration::from_secs(30);
const MAX_CLOSED_TABS: usize = 20;
const MB: u64 = 1024 * 1024;

const UI_HTML: &str = include_str!("../ui/index.html");
const BUILTIN_BLOCKLIST: &str = include_str!("../assets/blocklist.txt");

/// Parsed command-line options for `feather.exe`.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct CliArgs {
    native_ui: Option<bool>,
    remote_debugging_port: Option<u16>,
    control_port: Option<u16>,
    remote_allow_origins: Vec<String>,
    data_dir: Option<PathBuf>,
    no_blocker: bool,
    headless: bool,
    close_after_ms: Option<u64>,
    show_help: bool,
    show_version: bool,
    urls: Vec<String>,
}

fn push_csv_origins(out: &mut Vec<String>, raw: &str) {
    for part in raw.split(',') {
        let trimmed = part.trim();
        if !trimmed.is_empty() {
            out.push(trimmed.to_owned());
        }
    }
}

fn parse_cli_args<I, S>(args: I) -> Result<CliArgs, String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut parsed = CliArgs::default();
    let mut iter = args.into_iter();
    let mut positional_only = false;

    while let Some(raw) = iter.next() {
        let arg = raw.as_ref();
        if positional_only {
            parsed.urls.push(arg.to_owned());
            continue;
        }
        if arg == "--" {
            positional_only = true;
            continue;
        }
        match arg {
            "-h" | "--help" => parsed.show_help = true,
            "-V" | "--version" => parsed.show_version = true,
            "--headless" => parsed.headless = true,
            "--no-blocker" => parsed.no_blocker = true,
            "--native-ui" => parsed.native_ui = Some(true),
            "--webview-ui" => parsed.native_ui = Some(false),
            "--control-port" => {
                let Some(val) = iter.next() else {
                    return Err("--control-port requires a port number".to_owned());
                };
                let port = val
                    .as_ref()
                    .parse::<u16>()
                    .map_err(|_| format!("invalid --control-port value '{}'", val.as_ref()))?;
                parsed.control_port = Some(port);
            }
            s if s.starts_with("--control-port=") => {
                let val = &s["--control-port=".len()..];
                let port = val
                    .parse::<u16>()
                    .map_err(|_| format!("invalid --control-port value '{val}'"))?;
                parsed.control_port = Some(port);
            }
            "--remote-debugging-port" => {
                let Some(val) = iter.next() else {
                    return Err("--remote-debugging-port requires a port number".to_owned());
                };
                let port = val.as_ref().parse::<u16>().map_err(|_| {
                    format!("invalid --remote-debugging-port value '{}'", val.as_ref())
                })?;
                parsed.remote_debugging_port = Some(port);
            }
            s if s.starts_with("--remote-debugging-port=") => {
                let val = &s["--remote-debugging-port=".len()..];
                let port = val
                    .parse::<u16>()
                    .map_err(|_| format!("invalid --remote-debugging-port value '{val}'"))?;
                parsed.remote_debugging_port = Some(port);
            }
            "--remote-allow-origins" => {
                let Some(val) = iter.next() else {
                    return Err("--remote-allow-origins requires an origin list".to_owned());
                };
                push_csv_origins(&mut parsed.remote_allow_origins, val.as_ref());
            }
            s if s.starts_with("--remote-allow-origins=") => {
                push_csv_origins(
                    &mut parsed.remote_allow_origins,
                    &s["--remote-allow-origins=".len()..],
                );
            }
            "--data-dir" | "--user-data-dir" => {
                let Some(val) = iter.next() else {
                    return Err(format!("{arg} requires a directory path"));
                };
                if val.as_ref().trim().is_empty() {
                    return Err(format!("{arg} cannot be empty"));
                }
                parsed.data_dir = Some(PathBuf::from(val.as_ref()));
            }
            s if s.starts_with("--data-dir=") => {
                let val = &s["--data-dir=".len()..];
                if val.trim().is_empty() {
                    return Err("--data-dir cannot be empty".to_owned());
                }
                parsed.data_dir = Some(PathBuf::from(val));
            }
            s if s.starts_with("--user-data-dir=") => {
                let val = &s["--user-data-dir=".len()..];
                if val.trim().is_empty() {
                    return Err("--user-data-dir cannot be empty".to_owned());
                }
                parsed.data_dir = Some(PathBuf::from(val));
            }
            "--close-after-ms" => {
                let Some(val) = iter.next() else {
                    return Err("--close-after-ms requires milliseconds".to_owned());
                };
                let ms = val
                    .as_ref()
                    .parse::<u64>()
                    .map_err(|_| format!("invalid --close-after-ms value '{}'", val.as_ref()))?;
                parsed.close_after_ms = Some(ms);
            }
            s if s.starts_with("--close-after-ms=") => {
                let val = &s["--close-after-ms=".len()..];
                let ms = val
                    .parse::<u64>()
                    .map_err(|_| format!("invalid --close-after-ms value '{val}'"))?;
                parsed.close_after_ms = Some(ms);
            }
            s if s.starts_with("--") => {
                return Err(format!("unknown option '{s}'"));
            }
            _ => parsed.urls.push(arg.to_owned()),
        }
    }

    Ok(parsed)
}

fn print_help() {
    println!(
        "\
Feather Browser v{APP_VERSION} (windows-{arch}) — Low-RAM Browser for Desktop & AI Agents

Usage:
  feather.exe [OPTIONS] [URL ...]

Options:
  --headless                     Run hidden without a visible window (for AI agents, MCP & CI)
  --remote-debugging-port <PORT> Expose Chrome DevTools Protocol on 127.0.0.1:<PORT> (0 = auto)
  --remote-allow-origins <LIST>  Comma-separated allowed Origin values for CDP WebSockets
  --control-port <PORT>          Enable loopback HTTP tab-control API (/state, /open, /unload_others, /quit)
  --data-dir <PATH>              Profile directory (alias: --user-data-dir; or set FEATHER_DATA_DIR)
  --native-ui                    Use pure-Win32 native toolbar (default)
  --webview-ui                   Use classic HTML toolbar
  --no-blocker                   Disable built-in 4,570-domain ad/tracker blocker
  --close-after-ms <MS>          Exit cleanly after MS milliseconds (useful for CI/smoke tests)
  -V, --version                  Print version and platform
  -h, --help                     Print this help message
",
        arch = std::env::consts::ARCH
    );
}

fn find_free_port() -> Result<u16, String> {
    let listener =
        TcpListener::bind("127.0.0.1:0").map_err(|e| format!("failed to allocate port: {e}"))?;
    let port = listener
        .local_addr()
        .map_err(|e| format!("failed to query port: {e}"))?
        .port();
    Ok(port)
}

fn cdp_http_get(port: u16, path: &str) -> Result<String, String> {
    let addr: SocketAddr = ([127, 0, 0, 1], port).into();
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_millis(500))
        .map_err(|e| format!("CDP HTTP connect failed: {e}"))?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    let req = format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n");
    stream
        .write_all(req.as_bytes())
        .map_err(|e| format!("CDP HTTP write failed: {e}"))?;

    let mut reader = BufReader::new(stream);
    let mut content_length: Option<usize> = None;
    let mut saw_status = false;
    loop {
        let mut line = String::new();
        let n = reader
            .read_line(&mut line)
            .map_err(|e| format!("CDP HTTP header read failed: {e}"))?;
        if n == 0 {
            break;
        }
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if !saw_status {
            saw_status = true;
            continue;
        }
        if trimmed.is_empty() {
            break;
        }
        if let Some((k, v)) = trimmed.split_once(':')
            && k.trim().eq_ignore_ascii_case("content-length")
            && let Ok(len) = v.trim().parse::<usize>()
        {
            content_length = Some(len);
        }
    }

    if let Some(len) = content_length {
        let mut body = vec![0u8; len];
        reader
            .read_exact(&mut body)
            .map_err(|e| format!("CDP HTTP body read failed: {e}"))?;
        return Ok(String::from_utf8_lossy(&body).into_owned());
    }

    let mut body = Vec::new();
    let _ = reader.read_to_end(&mut body);
    Ok(String::from_utf8_lossy(&body).into_owned())
}

/// Polls `http://127.0.0.1:<port>/json/version` on a background thread until
/// WebView2's CDP endpoint is listening, then prints
/// `DevTools listening on <webSocketDebuggerUrl>` to `stderr`.
fn spawn_cdp_ready_announcer(port: u16, stop: Arc<AtomicBool>) {
    std::thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(20);
        while !stop.load(Ordering::Acquire) && Instant::now() < deadline {
            if let Ok(body) = cdp_http_get(port, "/json/version")
                && let Ok(val) = serde_json::from_str::<Value>(&body)
                && let Some(ws_url) = val.get("webSocketDebuggerUrl").and_then(Value::as_str)
                && !ws_url.is_empty()
            {
                eprintln!("DevTools listening on {ws_url}");
                let _ = std::io::stderr().flush();
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    });
}

/// Everything that happens outside the event loop is funnelled through it as
/// one of these, so WebView2 and control-server callbacks never touch browser
/// state directly.
#[derive(Debug)]
pub enum Ev {
    /// A JSON command from the UI toolbar.
    Ui(String),
    Title(u32, String),
    Source(u32, String),
    History(u32),
    Loading(u32, bool),
    Favicon(u32, String),
    Audio(u32, bool),
    Fullscreen(u32, bool),
    Suspended(u32, bool),
    /// Which renderer process serves which tabs.
    Renderers(Vec<view::Renderer>),
    /// Saved `(scrollX, scrollY)` for a background WebView2 tab before hibernation.
    ScrollSaved(u32, i32, i32),
    /// The page called `window.close()`.
    CloseRequested(u32),
    /// The renderer behind a tab died.
    RendererGone(u32),
    /// The WebView2 browser process exited (e.g. via CDP `Browser.close`).
    BrowserExited,
    Key(Key),
    /// Open a URL in a new foreground tab.
    OpenTab(String),
    /// Loopback HTTP control command (`--control-port`, off by default).
    Control(ControlRequest),
    /// Nothing happened; just run the event loop once (and re-check the layout).
    Wake,
}

/// Keyboard shortcuts, reported the same way from every webview.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    NewTab,
    CloseTab,
    ReopenTab,
    FocusAddress,
    NextTab,
    PrevTab,
    /// 0-based position; `usize::MAX` means the last tab.
    SelectTab(usize),
    ToggleFullscreen,
    ToggleBookmark,
    FindInPage,
    ZoomIn,
    ZoomOut,
    ZoomReset,
    Back,
    Forward,
    Reload,
    Stop,
}

struct Tab {
    id: u32,
    url: String,
    title: String,
    favicon: String,
    /// `None` while the tab is empty or unloaded: no renderer exists for it.
    view: Option<TabView>,
    loading: bool,
    can_back: bool,
    can_forward: bool,
    audible: bool,
    page_fullscreen: bool,
    last_active: Instant,
    hidden_since: Option<Instant>,
    suspend_tried: Option<Instant>,
    /// Preserved `(scrollX, scrollY)` across WebView2 tab unload/reload.
    saved_scroll: Option<(i32, i32)>,
}

impl Tab {
    fn new(id: u32) -> Self {
        Self {
            id,
            url: String::new(),
            title: String::new(),
            favicon: String::new(),
            view: None,
            loading: false,
            can_back: false,
            can_forward: false,
            audible: false,
            page_fullscreen: false,
            last_active: Instant::now(),
            hidden_since: None,
            suspend_tried: None,
            saved_scroll: None,
        }
    }

    fn state(&self) -> &'static str {
        match &self.view {
            Some(view) if view.is_suspended() => "sleeping",
            Some(_) => "live",
            None if self.url.is_empty() => "blank",
            None => "unloaded",
        }
    }

    /// Drops the renderer but keeps the tab, so clicking it loads the page again.
    fn unload(&mut self) {
        self.view = None;
        self.loading = false;
        self.can_back = false;
        self.can_forward = false;
        self.audible = false;
        self.page_fullscreen = false;
        self.suspend_tried = None;
    }
}

enum UiChrome {
    WebView(Box<WebView>),
    Native(NativeToolbar),
}

impl UiChrome {
    fn is_native(&self) -> bool {
        matches!(self, Self::Native(_))
    }

    fn set_visible(&self, visible: bool) {
        match self {
            Self::WebView(w) => {
                let _ = w.set_visible(visible);
            }
            Self::Native(n) => n.set_visible(visible),
        }
    }

    fn set_bounds(&self, bounds: Rect) {
        match self {
            Self::WebView(w) => {
                let _ = w.set_bounds(bounds);
            }
            Self::Native(n) => {
                let (x, y) = match bounds.position {
                    wry::dpi::Position::Physical(p) => (p.x, p.y),
                    wry::dpi::Position::Logical(p) => (p.x as i32, p.y as i32),
                };
                let (w, h) = match bounds.size {
                    wry::dpi::Size::Physical(s) => (s.width, s.height),
                    wry::dpi::Size::Logical(s) => (s.width as u32, s.height as u32),
                };
                n.set_bounds(x, y, w, h);
            }
        }
    }

    fn focus(&self) {
        match self {
            Self::WebView(w) => {
                let _ = w.focus();
            }
            Self::Native(n) => n.focus(),
        }
    }

    fn focus_address(&self, blank: bool) {
        match self {
            Self::WebView(w) => {
                let _ = w.focus();
                let _ = w.evaluate_script(&format!(
                    "window.feather && window.feather.focusAddress({blank})"
                ));
            }
            Self::Native(n) => n.focus_address(),
        }
    }

    fn browser_process_id(&self) -> u32 {
        match self {
            Self::WebView(w) => view::browser_process_id(&w.webview()),
            Self::Native(_) => 0,
        }
    }
}

struct App {
    // Field order matters: tabs and UI must be dropped before the window and
    // before the WebView2 environment backing them.
    tabs: Vec<Tab>,
    ui: Option<UiChrome>,
    window: Window,

    env: Option<ICoreWebView2Environment>,
    proxy: EventLoopProxy<Ev>,
    this: Weak<RefCell<App>>,
    config: Config,
    remote_allow_origins: Vec<String>,
    headless: bool,
    data_dir: PathBuf,
    blocker: BlockerShared,
    /// `None` while extension support is off.
    extensions: Option<Rc<Extensions>>,

    active: usize,
    next_id: u32,
    closed: Vec<SavedTab>,
    memory: native::MemStats,
    bookmarks: Vec<Bookmark>,
    history: Vec<HistoryEntry>,
    history_dirty: bool,
    settings_open: bool,
    status_msg: String,
    status_expires: Option<Instant>,
    _single_instance: Option<SingleInstanceGuard>,
    cdp_poll_stop: Arc<AtomicBool>,
    window_fullscreen: bool,
    minimized: bool,
    ui_ready: bool,
    dirty: bool,
    session_dirty: bool,
    next_tick: Instant,
    close_deadline: Option<Instant>,
    budget_cooldown: u32,
    exit: bool,
    closed_down: bool,
}

impl App {
    // ---- layout ------------------------------------------------------------

    fn set_status(&mut self, msg: impl Into<String>, secs: u64) {
        self.status_msg = msg.into();
        self.status_expires = Some(Instant::now() + Duration::from_secs(secs));
        self.dirty = true;
    }

    fn toggle_active_bookmark(&mut self) {
        let Some(tab) = self.tabs.get(self.active) else {
            return;
        };
        if tab.url.is_empty() {
            return;
        }
        let url = tab.url.clone();
        let title = tab.title.clone();
        let added = config::toggle_bookmark(&mut self.bookmarks, &url, &title);
        config::save_bookmarks(&self.data_dir, &self.bookmarks);
        self.set_status(
            if added {
                "Bookmarked"
            } else {
                "Bookmark removed"
            },
            3,
        );
    }

    fn layout(&mut self) {
        let size = self.window.inner_size();
        if size.width == 0 || size.height == 0 {
            return; // minimised
        }
        let full = rect(0, 0, size.width, size.height);

        if self.headless {
            if let Some(view) = self.tabs.get(self.active).and_then(|tab| tab.view.as_ref()) {
                let _ = view.webview.set_bounds(full);
                let _ = view.webview.set_visible(true);
            }
            return;
        }

        let chrome = ((CHROME_HEIGHT * self.window.scale_factor()).round() as u32).min(size.height);
        let content_h = size.height.saturating_sub(chrome).max(1);

        if self.settings_open {
            if let Some(view) = self.tabs.get(self.active).and_then(|tab| tab.view.as_ref()) {
                let _ = view.webview.set_visible(false);
            }
            if let Some(ui) = &self.ui {
                ui.set_visible(true);
                ui.set_bounds(full);
            }
            return;
        }

        if let Some(view) = self.tabs.get(self.active).and_then(|tab| tab.view.as_ref()) {
            if self.window_fullscreen {
                if let Some(ui) = &self.ui {
                    ui.set_visible(false);
                }
                let _ = view.webview.set_bounds(full);
            } else {
                if let Some(ui) = &self.ui {
                    ui.set_visible(true);
                    ui.set_bounds(rect(0, 0, size.width, chrome));
                }
                let _ = view
                    .webview
                    .set_bounds(rect(0, chrome, size.width, content_h));
            }
            if !self.minimized {
                let _ = view.webview.set_visible(true);
            }
        } else if let Some(ui) = &self.ui {
            // Nothing loaded: the UI page fills the window with the start page.
            ui.set_visible(true);
            ui.set_bounds(full);
        }
    }

    /// Reacts to a size change. While the window is minimised the page that
    /// was on screen is hidden too, so it gets frozen like a background tab.
    /// It is never unloaded: whatever was typed into it must still be there
    /// when the window comes back.
    fn on_resize(&mut self) {
        if self.headless {
            self.layout();
            return;
        }
        let size = self.window.inner_size();
        let minimized = size.width == 0 || size.height == 0;
        if minimized == self.minimized {
            self.layout();
            return;
        }
        self.minimized = minimized;
        if minimized {
            self.hide(self.active, Instant::now());
        } else {
            self.select(self.active);
        }
    }

    fn content_rect(&self) -> Rect {
        let size = self.window.inner_size();
        if self.headless {
            return rect(0, 0, size.width.max(1), size.height.max(1));
        }
        let chrome = ((CHROME_HEIGHT * self.window.scale_factor()).round() as u32).min(size.height);
        rect(0, chrome, size.width.max(1), (size.height - chrome).max(1))
    }

    // ---- tabs --------------------------------------------------------------

    fn index_of(&self, id: u32) -> Option<usize> {
        self.tabs.iter().position(|tab| tab.id == id)
    }

    fn tab_mut(&mut self, id: u32) -> Option<&mut Tab> {
        self.tabs.iter_mut().find(|tab| tab.id == id)
    }

    fn ensure_webview_env(&mut self) -> Option<ICoreWebView2Environment> {
        if let Some(env) = &self.env {
            return Some(env.clone());
        }
        let plan = environment_plan(
            &self.data_dir,
            &self.config,
            &self.remote_allow_origins,
            self.headless,
            self.extensions.is_some(),
        );
        let (dir, args, ext) = match plan.tabs_env {
            Some(tabs_env) => (
                tabs_env.data_dir,
                tabs_env.browser_args,
                tabs_env.extensions_enabled,
            ),
            None => (
                plan.ui_data_dir,
                plan.ui_browser_args,
                plan.ui_extensions_enabled,
            ),
        };
        match view::create_environment(&dir, &args, ext) {
            Ok(env) => {
                self.env = Some(env.clone());
                Some(env)
            }
            Err(error) => {
                eprintln!("feather: could not create WebView2 environment: {error}");
                None
            }
        }
    }

    fn create_webview(&mut self, id: u32, url: Option<&str>, visible: bool) -> Option<TabView> {
        let env = self.ensure_webview_env()?;
        let opener = self.this.clone();
        let proxy = self.proxy.clone();
        let new_window = move |url: String| -> Option<ICoreWebView2> {
            // Give the page a real tab that stays connected to its opener
            // (sign-in popups need that). If the browser state is busy,
            // fall back to opening the URL as an unrelated tab.
            let opened = opener.upgrade().and_then(|app| {
                app.try_borrow_mut()
                    .ok()
                    .and_then(|mut app| app.open_popup_tab())
            });
            let _ = proxy.send_event(match opened {
                // Events that arrived while the tab was being built were queued.
                Some(_) => Ev::Wake,
                None => Ev::OpenTab(url),
            });
            opened
        };

        // Keep WebView2 controller visible inside the hidden parent window in
        // headless mode so rendering and CDP screenshots stay active.
        let controller_visible = if self.headless { true } else { visible };
        match TabView::create(
            &self.window,
            &env,
            &self.proxy,
            &self.blocker,
            id,
            url,
            self.content_rect(),
            controller_visible,
            new_window,
        ) {
            Ok(view) => {
                if let Some(extensions) = &self.extensions {
                    extensions.sync(&view.webview.webview());
                }
                Some(view)
            }
            Err(error) => {
                eprintln!("feather: could not create a tab view: {error}");
                None
            }
        }
    }

    fn new_tab(&mut self, url: Option<String>) -> usize {
        let id = self.next_id;
        self.next_id += 1;
        let mut tab = Tab::new(id);
        if let Some(url) = url {
            tab.title = url.clone();
            tab.url = url;
        }
        self.tabs.push(tab);
        self.session_dirty = true;
        self.tabs.len() - 1
    }

    /// A tab for `window.open` / `target=_blank`: WebView2 navigates it itself.
    fn open_popup_tab(&mut self) -> Option<ICoreWebView2> {
        let index = self.new_tab(None);
        let id = self.tabs[index].id;
        let view = self.create_webview(id, None, false)?;
        let core = view.webview.webview();
        self.tabs[index].view = Some(view);
        self.tabs[index].loading = true;
        self.select(index);
        Some(core)
    }

    /// Makes `index` the visible tab, loading it first if it was unloaded.
    fn select(&mut self, index: usize) {
        if index >= self.tabs.len() {
            return;
        }
        self.settings_open = false;
        let now = Instant::now();
        if index != self.active {
            self.hide(self.active, now);
        }
        self.active = index;

        if self.tabs[index].view.is_none() && !self.tabs[index].url.is_empty() {
            let id = self.tabs[index].id;
            let url = self.tabs[index].url.clone();
            let view = self.create_webview(id, Some(&url), true);
            self.tabs[index].view = view;
            self.tabs[index].loading = self.tabs[index].view.is_some();
        }

        let tab = &mut self.tabs[index];
        tab.last_active = now;
        tab.hidden_since = None;
        tab.suspend_tried = None;
        let fullscreen = tab.page_fullscreen;
        if let Some(view) = tab.view.as_mut() {
            view.wake();
        }
        if !self.headless {
            self.set_fullscreen(fullscreen);
        }
        self.layout();
        if !self.headless {
            match self.tabs[index].view.as_ref() {
                Some(view) => {
                    let _ = view.webview.set_visible(true);
                    let _ = view.webview.focus();
                }
                None => self.focus_address(),
            }
            self.update_title();
        }
        self.dirty = true;
        self.session_dirty = true;
        if self.minimized && !self.headless {
            // Selected, but still not on screen.
            self.hide(index, now);
        }
    }

    fn hide(&mut self, index: usize, now: Instant) {
        let proxy = self.proxy.clone();
        let Some(tab) = self.tabs.get_mut(index) else {
            return;
        };
        let id = tab.id;
        tab.last_active = now;
        tab.hidden_since = Some(now);
        if let Some(view) = tab.view.as_mut() {
            view.capture_scroll(&proxy, id);
            view.background();
        }
    }

    fn close_tab(&mut self, index: usize) {
        if index >= self.tabs.len() {
            return;
        }
        let tab = self.tabs.remove(index);
        if !tab.url.is_empty() {
            self.closed.push(SavedTab {
                url: tab.url.clone(),
                title: tab.title.clone(),
                favicon: tab.favicon.clone(),
            });
            if self.closed.len() > MAX_CLOSED_TABS {
                self.closed.remove(0);
            }
        }
        drop(tab); // releases the renderer
        self.session_dirty = true;
        self.dirty = true;

        if self.tabs.is_empty() {
            self.exit = true;
            return;
        }
        if index < self.active {
            self.active -= 1;
        } else if index == self.active {
            // The closed tab was on screen: show its right-hand neighbour.
            // `usize::MAX` tells `select` there is no previous tab to hide.
            let next = index.min(self.tabs.len() - 1);
            self.active = usize::MAX;
            self.select(next);
        }
    }

    fn reopen_closed(&mut self) {
        if let Some(saved) = self.closed.pop() {
            let index = self.new_tab(Some(saved.url));
            self.tabs[index].title = saved.title;
            self.tabs[index].favicon = saved.favicon;
            self.select(index);
        }
    }

    fn navigate(&mut self, text: &str) {
        let Some(url) = input::resolve(text, &self.config.search_url) else {
            return;
        };
        if self.settings_open {
            self.settings_open = false;
            self.layout();
        }
        let index = self.active;
        let Some(tab) = self.tabs.get_mut(index) else {
            return;
        };
        tab.url = url.clone();
        tab.loading = true;
        tab.saved_scroll = None;
        match tab.view.as_ref() {
            Some(view) => {
                let _ = view.webview.load_url(&url);
                if !self.headless {
                    let _ = view.webview.focus();
                }
            }
            None => {
                tab.title = url.clone();
                self.select(index); // creates the view and loads `url`
            }
        }
        self.dirty = true;
        self.session_dirty = true;
    }

    fn focus_address(&self) {
        let Some(ui) = &self.ui else {
            return;
        };
        let blank = !self.settings_open
            && self
                .tabs
                .get(self.active)
                .is_none_or(|tab| tab.view.is_none());
        ui.focus_address(blank);
    }

    fn focus_active_page(&self) {
        if self.headless {
            return;
        }
        if self.settings_open {
            if let Some(ui) = &self.ui {
                ui.focus();
            }
            return;
        }
        match self.tabs.get(self.active).and_then(|tab| tab.view.as_ref()) {
            Some(view) => {
                let _ = view.webview.focus();
            }
            None => self.focus_address(),
        }
    }

    fn update_title(&self) {
        let title = self
            .tabs
            .get(self.active)
            .map(|tab| tab.title.as_str())
            .filter(|title| !title.is_empty());
        match title {
            Some(title) => self.window.set_title(&format!("{title} – Feather")),
            None => self.window.set_title("Feather"),
        }
    }

    fn set_fullscreen(&mut self, on: bool) {
        if self.window_fullscreen == on {
            return;
        }
        self.window_fullscreen = on;
        self.window
            .set_fullscreen(on.then_some(Fullscreen::Borderless(None)));
    }

    // ---- memory policy -----------------------------------------------------

    fn memory_roots(&self) -> Vec<u32> {
        let ui_pid = self.ui.as_ref().map_or(0, UiChrome::browser_process_id);
        let mut roots = vec![std::process::id(), ui_pid];

        // Always include the WebView2 tabs browser process tree (essential
        // both when CDP isolates the toolbar and when Feather uses the native
        // Win32 toolbar or headless mode where `ui_pid == 0`).
        let tabs_pid = self
            .tabs
            .iter()
            .find_map(|tab| tab.view.as_ref())
            .map(|view| view::browser_process_id(&view.webview.webview()))
            .filter(|&pid| pid != 0)
            .unwrap_or_else(|| {
                self.env
                    .as_ref()
                    .map_or(0, view::environment_browser_process_id)
            });
        if tabs_pid != 0 {
            roots.push(tabs_pid);
        }
        roots
    }

    /// Moves frozen tabs out of RAM. Processes that also serve a running tab are
    /// left alone, or the page being read would have to fetch its memory back.
    fn trim_frozen_tabs(&self, renderers: &[view::Renderer]) {
        let frozen: Vec<u32> = self
            .tabs
            .iter()
            .filter_map(|tab| tab.view.as_ref())
            .filter(|view| view.is_suspended())
            .filter_map(|view| view.main_frame_id())
            .collect();
        native::trim_processes(&view::renderers_only_for(renderers, &frozen));
    }

    fn sample_memory(&mut self) {
        let roots = self.memory_roots();
        if let Some(stats) = native::mem_tree(&roots) {
            self.memory = stats;
        }
    }

    /// Index of the background tab that has gone unused longest and may be
    /// unloaded. Tabs playing audio are never candidates.
    fn unload_candidate(&self) -> Option<usize> {
        self.tabs
            .iter()
            .enumerate()
            .filter(|(index, tab)| *index != self.active && tab.view.is_some() && !tab.audible)
            .min_by_key(|(_, tab)| tab.last_active)
            .map(|(index, _)| index)
    }

    fn unload_background_tabs(&mut self) {
        let active = self.active;
        for (index, tab) in self.tabs.iter_mut().enumerate() {
            if index != active && tab.view.is_some() && !tab.audible {
                tab.unload();
            }
        }
        self.dirty = true;
    }

    fn tick(&mut self) {
        let now = Instant::now();
        let suspend_after = Duration::from_secs(self.config.suspend_after_secs);
        let discard_after = Duration::from_secs(self.config.discard_after_secs);
        // While the window is minimised no tab is on screen.
        let on_screen = if self.minimized && !self.headless {
            usize::MAX
        } else {
            self.active
        };
        let selected = self.active;
        // WebView2 reports every page as attached, so look for a connection to the
        // DevTools port instead. If that cannot be read, leave the tabs alone.
        let cdp_port = self.config.remote_debugging_port;
        let devtools_in_use = cdp_port != 0
            && native::loopback_port_has_client(cdp_port, std::process::id()).unwrap_or(true);

        for (index, tab) in self.tabs.iter_mut().enumerate() {
            let (Some(hidden_since), false) = (tab.hidden_since, index == on_screen) else {
                continue;
            };
            if tab.view.is_none() || tab.audible {
                continue;
            }
            if devtools_in_use {
                // A client may be working in this hidden tab. Keep it running, and
                // start counting idle time only once the client has gone.
                tab.hidden_since = Some(now);
                tab.suspend_tried = None;
                if let Some(view) = tab.view.as_mut() {
                    view.unfreeze();
                }
                continue;
            }
            let hidden = now.duration_since(hidden_since);

            if self.config.discard_after_secs > 0 && hidden >= discard_after && index != selected {
                tab.unload();
                continue;
            }
            if let Some(view) = tab.view.as_mut() {
                let may_retry = tab
                    .suspend_tried
                    .is_none_or(|at| now.duration_since(at) >= SUSPEND_RETRY);
                if self.config.suspend_after_secs > 0
                    && view.can_suspend()
                    && hidden >= suspend_after
                    && may_retry
                {
                    tab.suspend_tried = Some(now);
                    view.try_suspend(&self.proxy, tab.id);
                }
            }
        }

        let before = self.memory.private_working_set;
        self.sample_memory();
        let used = self.memory.private_working_set;

        // Over budget: unload the least recently used tab. A renderer takes
        // several seconds to exit and hand its memory back, so wait for the
        // reading to stop falling before deciding that one more has to go.
        let budget = self.config.memory_budget_mb.saturating_mul(MB);
        let still_falling = used < before.saturating_sub(before / 50);
        if self.budget_cooldown > 0 {
            self.budget_cooldown -= 1;
        } else if budget > 0
            && !devtools_in_use
            && used > budget
            && !still_falling
            && let Some(index) = self.unload_candidate()
        {
            self.tabs[index].unload();
            self.budget_cooldown = 2;
        }

        if self.session_dirty && !self.headless {
            self.save_session();
        }
        if self.history_dirty && !self.headless {
            self.history_dirty = false;
            config::save_history(&self.data_dir, &self.history);
        }
        if let Some(exp) = self.status_expires
            && now >= exp
        {
            self.status_expires = None;
            self.status_msg.clear();
        }
        self.dirty = true;
    }

    // ---- persistence -------------------------------------------------------

    /// Remembers the window's place for the next start. Skipped in full
    /// screen and headless mode.
    fn save_place(&self) {
        if self.headless || self.window_fullscreen {
            return;
        }
        if let Some(place) = current_place(&self.window) {
            config::save_window(&self.data_dir, &place);
        }
    }

    fn save_session(&mut self) {
        self.session_dirty = false;
        if self.headless || !self.config.restore_session {
            return;
        }
        let active_id = self.tabs.get(self.active).map(|tab| tab.id);
        let kept: Vec<&Tab> = self.tabs.iter().filter(|tab| !tab.url.is_empty()).collect();
        let session = Session {
            active: kept
                .iter()
                .position(|tab| Some(tab.id) == active_id)
                .unwrap_or(0),
            tabs: kept
                .iter()
                .map(|tab| SavedTab {
                    url: tab.url.clone(),
                    title: tab.title.clone(),
                    favicon: tab.favicon.clone(),
                })
                .collect(),
        };
        config::save_session(&self.data_dir, &session);
    }

    // ---- UI ----------------------------------------------------------------

    fn push_state(&mut self) {
        self.dirty = false;
        let Some(ui) = &self.ui else {
            return;
        };
        if !self.ui_ready {
            return;
        }
        let active = self.tabs.get(self.active);
        let blocker_tab = active
            .and_then(|tab| tab.view.as_ref().map(|view| view.blocked.get()))
            .unwrap_or(0);
        let blocker_total = self.blocker.total.get();
        let blocker_domains = native::blocker_count();

        match ui {
            UiChrome::WebView(w) => {
                let state = json!({
                    "tabs": self.tabs.iter().map(|tab| json!({
                        "id": tab.id,
                        "title": tab.title,
                        "url": tab.url,
                        "favicon": tab.favicon,
                        "loading": tab.loading,
                        "audible": tab.audible,
                        "state": tab.state(),
                    })).collect::<Vec<_>>(),
                    "active": active.map(|tab| tab.id),
                    "blank": active.is_none_or(|tab| tab.view.is_none()),
                    "canBack": active.is_some_and(|tab| tab.can_back),
                    "canForward": active.is_some_and(|tab| tab.can_forward),
                    "blocker": {
                        "enabled": self.blocker.enabled.get(),
                        "tab": blocker_tab,
                        "total": blocker_total,
                        "domains": blocker_domains,
                    },
                    "memory": {
                        "mb": self.memory.private_working_set as f64 / MB as f64,
                        "commitMb": self.memory.private_commit as f64 / MB as f64,
                        "processes": self.memory.process_count,
                    },
                    "policy": {
                        "suspendSecs": self.config.suspend_after_secs,
                        "discardSecs": self.config.discard_after_secs,
                        "budgetMb": self.config.memory_budget_mb,
                    },
                    "settings": {
                        "searchUrl": self.config.search_url,
                        "blockTrackers": self.config.block_trackers,
                        "restoreSession": self.config.restore_session,
                        "suspendSecs": self.config.suspend_after_secs,
                        "discardSecs": self.config.discard_after_secs,
                        "budgetMb": self.config.memory_budget_mb,
                        "settingsOpen": self.settings_open,
                    },
                });
                let _ = w.evaluate_script(&format!(
                    "window.feather && window.feather.setState({state})"
                ));
            }
            UiChrome::Native(native_bar) => {
                let tab_summaries: Vec<NativeTabSummary<'_>> = self
                    .tabs
                    .iter()
                    .map(|tab| NativeTabSummary {
                        id: tab.id,
                        title: &tab.title,
                        state: tab.state(),
                        loading: tab.loading,
                        audible: tab.audible,
                    })
                    .collect();
                let bookmark_summaries: Vec<NativeBookmarkSummary<'_>> = self
                    .bookmarks
                    .iter()
                    .take(12)
                    .map(|b| NativeBookmarkSummary {
                        title: &b.title,
                        url: &b.url,
                    })
                    .collect();
                let suggestions = config::top_suggestions(&self.bookmarks, &self.history, 64);
                let active_url = active.map_or("", |t| t.url.as_str());
                let snap = NativeToolbarSnapshot {
                    tabs: &tab_summaries,
                    active_tab_id: active.map_or(0, |t| t.id),
                    url: active_url,
                    search_url: &self.config.search_url,
                    status_msg: &self.status_msg,
                    bookmarks: &bookmark_summaries,
                    suggestions: &suggestions,
                    blank: active.is_none_or(|t| t.view.is_none()),
                    settings_open: self.settings_open,
                    find_open: false,
                    is_bookmarked: config::is_bookmarked(&self.bookmarks, active_url),
                    can_back: active.is_some_and(|t| t.can_back),
                    can_forward: active.is_some_and(|t| t.can_forward),
                    loading: active.is_some_and(|t| t.loading),
                    blocker_enabled: self.blocker.enabled.get(),
                    restore_session: self.config.restore_session,
                    is_webview2: true,
                    find_current: 0,
                    find_total: 0,
                    zoom_pct: 100,
                    blocked_tab: blocker_tab,
                    blocked_total: blocker_total,
                    memory_mb: self.memory.private_working_set as f64 / MB as f64,
                    commit_mb: self.memory.private_commit as f64 / MB as f64,
                    process_count: self.memory.process_count,
                    suspend_secs: self.config.suspend_after_secs,
                    discard_secs: self.config.discard_after_secs,
                    budget_mb: self.config.memory_budget_mb,
                };
                native_bar.push_state(&snap);
            }
        }
    }

    fn sync_blocker(&self) {
        self.blocker.enabled.set(self.config.block_trackers);
    }

    fn set_settings_open(&mut self, open: bool) {
        if self.settings_open == open {
            self.push_state();
            return;
        }
        self.settings_open = open;
        if open && self.window_fullscreen {
            self.set_fullscreen(false);
        }
        self.layout();
        self.push_state();
        if open {
            if let Some(ui) = &self.ui {
                ui.focus();
            }
        } else {
            self.focus_active_page();
        }
    }

    fn on_ui(&mut self, message: &str) {
        let Ok(message) = serde_json::from_str::<serde_json::Value>(message) else {
            return;
        };
        let id = message["id"].as_u64().map(|id| id as u32);
        match message["cmd"].as_str().unwrap_or_default() {
            "ready" => {
                self.ui_ready = true;
                self.dirty = true;
                if self
                    .tabs
                    .get(self.active)
                    .is_some_and(|tab| tab.view.is_none())
                {
                    self.push_state();
                    self.focus_address();
                }
            }
            "new_tab" => self.on_key(Key::NewTab),
            "activate" => {
                if let Some(index) = id.and_then(|id| self.index_of(id)) {
                    self.select(index);
                }
            }
            "close_tab" => {
                if let Some(index) = id.and_then(|id| self.index_of(id)) {
                    self.close_tab(index);
                }
            }
            "navigate" => {
                if let Some(text) = message["text"].as_str() {
                    self.navigate(text);
                }
            }
            "back" => self.on_key(Key::Back),
            "forward" => self.on_key(Key::Forward),
            "reload" => self.on_key(Key::Reload),
            "stop" => self.on_key(Key::Stop),
            "focus_page" => self.focus_active_page(),
            "toggle_blocker" => {
                let next = !self.blocker.enabled.get();
                self.config.block_trackers = next;
                self.sync_blocker();
                self.dirty = true;
            }
            "toggle_bookmark" => self.toggle_active_bookmark(),
            "clear_status" => {
                self.status_msg.clear();
                self.status_expires = None;
                self.dirty = true;
            }
            "free_memory" => self.unload_background_tabs(),
            "set_settings_open" => {
                if let Some(open) = message["open"].as_bool() {
                    self.set_settings_open(open);
                }
            }
            "save_settings" => {
                let update = config::SettingsUpdate::from_json(&message);
                if self.config.apply_settings_update(&update) {
                    self.sync_blocker();
                    config::save_config(&self.data_dir, &self.config);
                }
                self.push_state();
            }
            "reset_settings" => {
                self.config.reset_user_settings();
                self.sync_blocker();
                config::save_config(&self.data_dir, &self.config);
                self.push_state();
            }
            "key" => match message["action"].as_str().unwrap_or_default() {
                "close_tab" => self.on_key(Key::CloseTab),
                "reopen_tab" => self.on_key(Key::ReopenTab),
                "next_tab" => self.on_key(Key::NextTab),
                "prev_tab" => self.on_key(Key::PrevTab),
                "fullscreen" => self.on_key(Key::ToggleFullscreen),
                "find" => self.on_key(Key::FindInPage),
                "zoom_in" => self.on_key(Key::ZoomIn),
                "zoom_out" => self.on_key(Key::ZoomOut),
                "zoom_reset" => self.on_key(Key::ZoomReset),
                "select_tab" => {
                    if let Some(idx) = message["index"].as_u64() {
                        self.on_key(Key::SelectTab(idx as usize));
                    }
                }
                _ => {}
            },
            _ => {}
        }
    }

    fn on_key(&mut self, key: Key) {
        let count = self.tabs.len();
        match key {
            Key::NewTab => {
                let index = self.new_tab(None);
                self.select(index);
            }
            Key::CloseTab => self.close_tab(self.active),
            Key::ReopenTab => self.reopen_closed(),
            Key::FocusAddress => {
                if !self.window_fullscreen {
                    self.focus_address();
                }
            }
            Key::NextTab if count > 1 => self.select((self.active + 1) % count),
            Key::PrevTab if count > 1 => self.select((self.active + count - 1) % count),
            Key::SelectTab(position) => self.select(position.min(count.saturating_sub(1))),
            Key::ToggleFullscreen => {
                let on = !self.window_fullscreen;
                self.set_fullscreen(on);
                self.layout();
            }
            Key::ToggleBookmark => self.toggle_active_bookmark(),
            Key::FindInPage => self.focus_active_page(),
            Key::ZoomIn | Key::ZoomOut | Key::ZoomReset => self.focus_active_page(),
            Key::Back | Key::Forward | Key::Reload | Key::Stop => {
                if self.settings_open && key != Key::Stop {
                    self.settings_open = false;
                    self.layout();
                    self.dirty = true;
                }
                match self.tabs.get_mut(self.active).map(|tab| tab.view.as_ref()) {
                    Some(Some(view)) => view.command(key),
                    // The page is gone (its renderer crashed): reload brings it back.
                    Some(None) if key == Key::Reload => self.select(self.active),
                    _ => {}
                }
            }
            Key::NextTab | Key::PrevTab => {}
        }
    }

    fn handle_control_request(&mut self, request: ControlRequest) {
        match request {
            ControlRequest::State { reply } => {
                self.sample_memory();
                let body = json!({
                    "version": APP_VERSION,
                    "native_ui": self.ui.as_ref().is_some_and(UiChrome::is_native),
                    "headless": self.headless,
                    "active_index": self.active,
                    "tab_count": self.tabs.len(),
                    "tabs": self.tabs.iter().map(|t| json!({
                        "id": t.id,
                        "url": t.url,
                        "title": t.title,
                        "state": t.state(),
                        "loaded": t.view.is_some(),
                        "loading": t.loading,
                    })).collect::<Vec<_>>(),
                    "memory": {
                        "private_ws_mb": (self.memory.private_working_set as f64 / MB as f64 * 100.0).round() / 100.0,
                        "private_commit_mb": (self.memory.private_commit as f64 / MB as f64 * 100.0).round() / 100.0,
                        "procs": self.memory.process_count,
                    },
                });
                let _ = reply.send(body.to_string());
            }
            ControlRequest::Open { url, reply } => {
                let idx = self.new_tab(Some(url.clone()));
                self.select(idx);
                let id = self.tabs.get(idx).map_or(0, |t| t.id);
                let _ = reply
                    .send(json!({ "ok": true, "index": idx, "id": id, "url": url }).to_string());
            }
            ControlRequest::Select { index, reply } => {
                let ok = if index < self.tabs.len() {
                    self.select(index);
                    true
                } else {
                    false
                };
                let _ = reply.send(json!({ "ok": ok, "active_index": self.active }).to_string());
            }
            ControlRequest::Close { index, reply } => {
                let ok = if index < self.tabs.len() {
                    self.close_tab(index);
                    true
                } else {
                    false
                };
                let _ = reply.send(json!({ "ok": ok, "tab_count": self.tabs.len() }).to_string());
            }
            ControlRequest::UnloadOthers { reply } => {
                self.unload_background_tabs();
                self.sample_memory();
                let _ = reply.send(json!({ "ok": true, "tab_count": self.tabs.len() }).to_string());
            }
            ControlRequest::Quit { reply } => {
                self.exit = true;
                let _ = reply.send(r#"{"ok":true}"#.to_owned());
            }
        }
    }

    fn on_event(&mut self, event: Ev) {
        match event {
            Ev::Ui(message) => self.on_ui(&message),
            Ev::Key(key) => self.on_key(key),
            Ev::Wake => self.layout(),
            Ev::Control(ctrl_req) => self.handle_control_request(ctrl_req),
            Ev::OpenTab(url) => {
                if let Some(resolved) = input::resolve(&url, &self.config.search_url) {
                    let index = self.new_tab(Some(resolved));
                    self.select(index);
                }
            }
            Ev::Title(id, title) => {
                let mut hist_pair = None;
                if let Some(tab) = self.tab_mut(id) {
                    if tab.title != title {
                        tab.title = title;
                        if !tab.url.is_empty() {
                            hist_pair = Some((tab.url.clone(), tab.title.clone()));
                        }
                    }
                    if !self.headless {
                        self.update_title();
                    }
                    self.dirty = true;
                    self.session_dirty = true;
                }
                if !self.headless
                    && let Some((u, t)) = hist_pair
                    && config::record_history(&mut self.history, &u, &t)
                {
                    self.history_dirty = true;
                }
            }
            Ev::Source(id, url) => {
                let mut hist_pair = None;
                if let Some(tab) = self.tab_mut(id) {
                    // A popup starts at about:blank before its real page arrives.
                    if (url != "about:blank" || tab.url.is_empty()) && tab.url != url {
                        tab.url = url;
                        hist_pair = Some((tab.url.clone(), tab.title.clone()));
                    }
                    self.dirty = true;
                    self.session_dirty = true;
                }
                if !self.headless
                    && let Some((u, t)) = hist_pair
                    && config::record_history(&mut self.history, &u, &t)
                {
                    self.history_dirty = true;
                }
            }
            Ev::History(id) => {
                if let Some(tab) = self.tab_mut(id)
                    && let Some(view) = tab.view.as_ref()
                {
                    (tab.can_back, tab.can_forward) = view.history();
                    self.dirty = true;
                }
            }
            Ev::Loading(id, loading) => {
                if let Some(tab) = self.tab_mut(id) {
                    tab.loading = loading;
                    if loading {
                        tab.favicon.clear();
                    } else if let Some((sx, sy)) = tab.saved_scroll.take()
                        && let Some(view) = tab.view.as_ref()
                    {
                        view.restore_scroll(sx, sy);
                    }
                    self.dirty = true;
                }
            }
            Ev::Favicon(id, favicon) => {
                if let Some(tab) = self.tab_mut(id) {
                    tab.favicon = favicon;
                    self.dirty = true;
                    self.session_dirty = true;
                }
            }
            Ev::Audio(id, audible) => {
                if let Some(tab) = self.tab_mut(id) {
                    tab.audible = audible;
                    self.dirty = true;
                }
            }
            Ev::Fullscreen(id, on) => {
                let is_active = self.index_of(id) == Some(self.active);
                if let Some(tab) = self.tab_mut(id) {
                    tab.page_fullscreen = on;
                }
                if is_active && !self.headless {
                    self.set_fullscreen(on);
                    self.layout();
                }
            }
            Ev::Suspended(id, ok) => {
                if let Some(view) = self.tab_mut(id).and_then(|tab| tab.view.as_mut()) {
                    view.on_suspend_result(ok);
                    self.dirty = true;
                }
                if ok && let Some(env) = &self.env {
                    view::request_renderers(env, &self.proxy);
                }
            }
            Ev::Renderers(renderers) => self.trim_frozen_tabs(&renderers),
            Ev::ScrollSaved(id, x, y) => {
                if let Some(tab) = self.tab_mut(id) {
                    tab.saved_scroll = (x > 0 || y > 0).then_some((x, y));
                }
            }
            Ev::CloseRequested(id) => {
                if let Some(index) = self.index_of(id) {
                    self.close_tab(index);
                }
            }
            Ev::RendererGone(id) => {
                // Treat a crashed tab like an unloaded one: selecting it reloads.
                let is_active = self.index_of(id) == Some(self.active);
                if let Some(tab) = self.tab_mut(id) {
                    tab.unload();
                    self.dirty = true;
                }
                if is_active {
                    self.layout();
                }
            }
            Ev::BrowserExited => {
                if self.headless {
                    self.exit = true;
                }
            }
        }
    }
}

fn rect(x: u32, y: u32, width: u32, height: u32) -> Rect {
    Rect {
        position: PhysicalPosition::new(x as i32, y as i32).into(),
        size: PhysicalSize::new(width, height).into(),
    }
}

/// A small generated icon, so the binary needs no image assets.
fn window_icon() -> Option<Icon> {
    const SIZE: u32 = 32;
    let mut rgba = Vec::with_capacity((SIZE * SIZE * 4) as usize);
    for y in 0..SIZE {
        for x in 0..SIZE {
            let (dx, dy) = (x as f32 - 15.5, y as f32 - 15.5);
            let inside = dx * dx + dy * dy <= 15.0 * 15.0;
            // A light diagonal stroke across a teal disc.
            let on_quill = (x as i32 + y as i32 - 31).abs() <= 1 && (6..26).contains(&x);
            let pixel: [u8; 4] = match (inside, on_quill) {
                (false, _) => [0, 0, 0, 0],
                (true, true) => [240, 253, 250, 255],
                (true, false) => [15, 118, 110, 255],
            };
            rgba.extend_from_slice(&pixel);
        }
    }
    Icon::from_rgba(rgba, SIZE, SIZE).ok()
}

fn hwnd(window: &Window) -> HWND {
    HWND(window.hwnd() as *mut std::ffi::c_void)
}

/// The frame the window has when it is neither maximised nor minimised,
/// whatever state it is in right now, and whether it is maximised (or will
/// be again once it is brought back from the taskbar). Windows keeps this
/// for every window, so nothing has to be tracked while the window moves.
fn current_place(window: &Window) -> Option<WindowPlace> {
    let mut placement = WINDOWPLACEMENT {
        length: size_of::<WINDOWPLACEMENT>() as u32,
        ..Default::default()
    };
    // SAFETY: the handle is this live window's and `placement` has the size it declares.
    unsafe { GetWindowPlacement(hwnd(window), &mut placement) }.ok()?;
    let frame = placement.rcNormalPosition;
    let minimized = placement.showCmd == SW_SHOWMINIMIZED.0 as u32;
    Some(WindowPlace {
        x: frame.left,
        y: frame.top,
        width: (frame.right - frame.left).max(0) as u32,
        height: (frame.bottom - frame.top).max(0) as u32,
        maximized: placement.showCmd == SW_SHOWMAXIMIZED.0 as u32
            || (minimized && placement.flags.contains(WPF_RESTORETOMAXIMIZED)),
    })
}

/// Puts the still hidden window where `place` says. Windows itself moves a
/// frame that would lie entirely off every monitor back onto one.
fn restore_place(window: &Window, place: &WindowPlace) {
    let placement = WINDOWPLACEMENT {
        length: size_of::<WINDOWPLACEMENT>() as u32,
        showCmd: SW_HIDE.0 as u32,
        rcNormalPosition: RECT {
            left: place.x,
            top: place.y,
            right: place.x.saturating_add_unsigned(place.width),
            bottom: place.y.saturating_add_unsigned(place.height),
        },
        ..Default::default()
    };
    // SAFETY: the handle is this live window's and `placement` is fully initialised.
    let _ = unsafe { SetWindowPlacement(hwnd(window), &placement) };
    // Through tao, so that its own record of the window's state stays right;
    // it takes effect when the window is shown.
    window.set_maximized(place.maximized);
}

#[derive(Debug, PartialEq, Eq)]
struct EnvironmentPlan {
    ui_data_dir: PathBuf,
    ui_browser_args: String,
    ui_extensions_enabled: bool,
    /// Separate WebView2 environment for content tabs when CDP is enabled, so
    /// the optional HTML toolbar WebView is never exposed on the debugging port.
    tabs_env: Option<TabsEnvironmentPlan>,
}

#[derive(Debug, PartialEq, Eq)]
struct TabsEnvironmentPlan {
    data_dir: PathBuf,
    browser_args: String,
    extensions_enabled: bool,
}

fn environment_plan(
    data_dir: &Path,
    config: &Config,
    remote_allow_origins: &[String],
    headless: bool,
    extensions_enabled: bool,
) -> EnvironmentPlan {
    let mut tab_args = String::from(BASE_BROWSER_ARGS);
    if config.process_per_site {
        tab_args.push_str(" --process-per-site");
    }
    if config.remote_debugging_port != 0 {
        tab_args.push_str(&format!(
            " --remote-debugging-port={}",
            config.remote_debugging_port
        ));
        tab_args.push_str(ALLOW_EARLY_INPUT);
        if !remote_allow_origins.is_empty() {
            tab_args.push_str(&format!(
                " --remote-allow-origins={}",
                remote_allow_origins.join(",")
            ));
        } else if headless {
            // Clients that send the endpoint as their Origin; web pages stay locked out.
            let port = config.remote_debugging_port;
            tab_args.push_str(&format!(
                " --remote-allow-origins=http://127.0.0.1:{port},http://localhost:{port}"
            ));
        }
        EnvironmentPlan {
            ui_data_dir: data_dir.join("ui-profile"),
            ui_browser_args: String::from(BASE_BROWSER_ARGS),
            ui_extensions_enabled: false,
            tabs_env: Some(TabsEnvironmentPlan {
                data_dir: data_dir.join("profile"),
                browser_args: tab_args,
                extensions_enabled,
            }),
        }
    } else {
        EnvironmentPlan {
            ui_data_dir: data_dir.join("profile"),
            ui_browser_args: tab_args,
            ui_extensions_enabled: extensions_enabled,
            tabs_env: None,
        }
    }
}

pub(crate) fn main() -> Result<(), Box<dyn std::error::Error>> {
    let cli = match parse_cli_args(std::env::args().skip(1)) {
        Ok(cli) => cli,
        Err(error) => {
            eprintln!("feather: {error}");
            std::process::exit(2);
        }
    };

    if cli.show_version {
        println!(
            "feather {APP_VERSION} (windows-{}, Feather Browser)",
            std::env::consts::ARCH
        );
        return Ok(());
    }
    if cli.show_help {
        print_help();
        return Ok(());
    }

    let data_dir = config::data_dir(cli.data_dir.as_deref());
    std::fs::create_dir_all(&data_dir)?;
    let mut config = if cli.headless {
        // Headless sessions read existing config if present, without writing a
        // fresh config.json into ephemeral temp directories unless needed.
        std::fs::read_to_string(data_dir.join("config.json"))
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default()
    } else {
        config::load_config(&data_dir)
    };
    if let Some(native_ui) = cli.native_ui {
        config.native_ui = native_ui;
    }
    if cli.no_blocker {
        config.block_trackers = false;
    }
    let use_native_ui = config.native_ui;

    // Resolve CDP port: `--remote-debugging-port 0` allocates an ephemeral free
    // loopback port; omitting the flag uses `config.remote_debugging_port`
    // (where 0 keeps CDP closed).
    let effective_cdp_port = match cli.remote_debugging_port {
        Some(0) => find_free_port()?,
        Some(port) => port,
        None => config.remote_debugging_port,
    };
    config.remote_debugging_port = effective_cdp_port;

    // Single-instance forwarding for normal interactive launches (never intercepts
    // headless, CDP, or automated `--control-port` sessions).
    let allow_single_instance = !cli.headless
        && cli.remote_debugging_port.is_none()
        && cli.control_port.is_none()
        && cli.close_after_ms.is_none();
    if allow_single_instance && single_instance::try_forward_to_existing(&data_dir, &cli.urls) {
        return Ok(());
    }

    native::blocker_load(BUILTIN_BLOCKLIST);
    let extra_blocklist = std::fs::read_to_string(data_dir.join("blocklist.txt")).ok();
    if let Some(extra) = extra_blocklist.as_deref() {
        native::blocker_load(extra);
    }

    let event_loop = EventLoopBuilder::<Ev>::with_user_event().build();
    let proxy = event_loop.create_proxy();

    let window = WindowBuilder::new()
        .with_title("Feather")
        .with_inner_size(LogicalSize::new(1280.0, 840.0))
        .with_min_inner_size(LogicalSize::new(480.0, 320.0))
        .with_window_icon(window_icon())
        .with_visible(false)
        .build(&event_loop)?;

    if !cli.headless {
        // Reopen where the window was closed, unless that spot is no longer on
        // any monitor. Built hidden, put in place, then shown so the window
        // never flashes somewhere else first.
        let monitors: Vec<(i32, i32, u32, u32)> = event_loop
            .available_monitors()
            .map(|monitor| {
                let (at, size) = (monitor.position(), monitor.size());
                (at.x, at.y, size.width, size.height)
            })
            .collect();
        if let Some(place) = config::load_window(&data_dir).filter(|p| p.reachable(&monitors)) {
            restore_place(&window, &place);
        }
        window.set_visible(true);
    }

    // Extension support is switched on only when `<data dir>\extensions` exists.
    let extensions = Extensions::open(&data_dir);
    let size = window.inner_size();
    let (ui, env, ui_ready) = if cli.headless {
        // Headless mode: hidden top-level window, zero toolbar UI, immediate
        // WebView2 environment ready for CDP / MCP / benchmark automation.
        let env_plan = environment_plan(
            &data_dir,
            &config,
            &cli.remote_allow_origins,
            true,
            extensions.is_some(),
        );
        let (dir, args, ext) = match env_plan.tabs_env {
            Some(tabs_env) => (
                tabs_env.data_dir,
                tabs_env.browser_args,
                tabs_env.extensions_enabled,
            ),
            None => (
                env_plan.ui_data_dir,
                env_plan.ui_browser_args,
                env_plan.ui_extensions_enabled,
            ),
        };
        let env = view::create_environment(&dir, &args, ext)?;
        (None, Some(env), false)
    } else if use_native_ui {
        // Flagship Native Win32 toolbar: eliminates the separate WebView2 UI process.
        let native_bar = NativeToolbar::create(&window, size.width, size.height, proxy.clone())?;
        (Some(UiChrome::Native(native_bar)), None, true)
    } else {
        // Classic HTML toolbar: shares one environment with tabs when CDP is off,
        // or isolates itself in `ui-profile` without `--remote-debugging-port` or
        // extensions when CDP is on so CDP clients can never inspect Feather's UI.
        let env_plan = environment_plan(
            &data_dir,
            &config,
            &cli.remote_allow_origins,
            false,
            extensions.is_some(),
        );
        let mut context = WebContext::new(Some(env_plan.ui_data_dir));
        let ui_proxy = proxy.clone();
        let webview_ui = WebViewBuilder::new_with_web_context(&mut context)
            .with_html(UI_HTML)
            .with_bounds(rect(0, 0, size.width, size.height))
            .with_ipc_handler(move |request| {
                let _ = ui_proxy.send_event(Ev::Ui(request.into_body()));
            })
            // The toolbar must stay the toolbar: nothing may navigate it elsewhere.
            .with_navigation_handler(|url| url.starts_with("data:") || url.starts_with("about:"))
            .with_additional_browser_args(env_plan.ui_browser_args)
            // The toolbar gets a profile of its own so extensions can neither
            // see nor script the browser's interface.
            .with_profile_name(UI_PROFILE)
            .with_browser_extensions_enabled(env_plan.ui_extensions_enabled)
            .with_browser_accelerator_keys(false)
            .with_devtools(false)
            .with_focused(true)
            .build_as_child(&window)?;
        view::watch_keys(&webview_ui.controller(), &proxy, true)?;

        let env = Some(match env_plan.tabs_env {
            Some(tabs_env) => view::create_environment(
                &tabs_env.data_dir,
                &tabs_env.browser_args,
                tabs_env.extensions_enabled,
            )?,
            None => webview_ui.environment(),
        });
        (Some(UiChrome::WebView(Box::new(webview_ui))), env, false)
    };

    if let Some(control_port) = cli.control_port
        && control_port != 0
    {
        let addr = control::start_control_server(control_port, proxy.clone())?;
        println!("Control API listening on http://{addr}");
        let _ = std::io::stdout().flush();
    }

    let cdp_poll_stop = Arc::new(AtomicBool::new(false));
    if effective_cdp_port != 0 {
        spawn_cdp_ready_announcer(effective_cdp_port, Arc::clone(&cdp_poll_stop));
    }

    let blocker = BlockerShared {
        enabled: Rc::new(Cell::new(config.block_trackers)),
        total: Rc::new(Cell::new(0)),
    };
    let session = if !cli.headless && config.restore_session {
        config::load_session(&data_dir)
    } else {
        Session::default()
    };
    let close_deadline = cli
        .close_after_ms
        .map(|ms| Instant::now() + Duration::from_millis(ms));

    let bookmarks = if cli.headless {
        Vec::new()
    } else {
        config::load_bookmarks(&data_dir)
    };
    let history = if cli.headless {
        Vec::new()
    } else {
        config::load_history(&data_dir)
    };
    let single_instance_guard = if allow_single_instance {
        SingleInstanceGuard::register(&data_dir, &window, proxy.clone())
    } else {
        None
    };

    let app = Rc::new_cyclic(|this| {
        RefCell::new(App {
            tabs: Vec::new(),
            ui,
            window,
            env,
            proxy,
            this: this.clone(),
            config,
            remote_allow_origins: cli.remote_allow_origins.clone(),
            headless: cli.headless,
            data_dir,
            blocker,
            extensions,
            active: usize::MAX,
            next_id: 1,
            closed: Vec::new(),
            memory: native::MemStats::default(),
            bookmarks,
            history,
            history_dirty: false,
            settings_open: false,
            status_msg: String::new(),
            status_expires: None,
            _single_instance: single_instance_guard,
            cdp_poll_stop,
            window_fullscreen: false,
            minimized: false,
            ui_ready,
            dirty: true,
            session_dirty: false,
            next_tick: Instant::now() + TICK,
            close_deadline,
            budget_cooldown: 0,
            exit: false,
            closed_down: false,
        })
    });

    {
        let mut app = app.borrow_mut();
        // Restored tabs start unloaded; only the one on screen costs memory.
        for saved in session.tabs.iter().filter(|saved| !saved.url.is_empty()) {
            let index = app.new_tab(Some(saved.url.clone()));
            if !saved.title.is_empty() {
                app.tabs[index].title = saved.title.clone();
            }
            app.tabs[index].favicon = saved.favicon.clone();
        }
        // Each positional command-line argument opens in its own tab; the last one is shown.
        let mut from_cli = None;
        for arg in &cli.urls {
            if let Some(url) = input::resolve(arg, &app.config.search_url) {
                from_cli = Some(app.new_tab(Some(url)));
            }
        }
        if app.tabs.is_empty() {
            // In headless mode, always open an initial `about:blank` WebView2
            // page so CDP immediately has a ready page target on startup.
            let initial_url = app.headless.then(|| "about:blank".to_owned());
            app.new_tab(initial_url);
        }
        let start = from_cli.unwrap_or(session.active.min(app.tabs.len() - 1));
        app.select(start);
        app.sample_memory();
    }

    // Events that arrive while the state is borrowed are parked here. That
    // only happens when a page opens a popup: the new tab is built from inside
    // a WebView2 callback, and building a view pumps window messages.
    let mut parked: Vec<Ev> = Vec::new();

    event_loop.run(move |event, _, control_flow| {
        let Ok(mut app) = app.try_borrow_mut() else {
            if let Event::UserEvent(event) = event {
                parked.push(event);
            }
            return;
        };
        for event in parked.drain(..) {
            app.on_event(event);
        }
        match event {
            Event::UserEvent(event) => app.on_event(event),
            Event::WindowEvent { event, .. } => match event {
                WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. } => app.on_resize(),
                WindowEvent::Focused(true) => {
                    // Windows gives focus to the frame, not to a child view.
                    app.focus_active_page();
                }
                WindowEvent::CloseRequested => app.exit = true,
                _ => {}
            },
            Event::MainEventsCleared => {
                let now = Instant::now();
                if let Some(deadline) = app.close_deadline
                    && now >= deadline
                {
                    app.exit = true;
                }
                if now >= app.next_tick {
                    app.next_tick = now + TICK;
                    app.tick();
                }
                if app.dirty {
                    app.push_state();
                }
            }
            _ => {}
        }

        if app.exit {
            if !app.closed_down {
                app.closed_down = true;
                app.cdp_poll_stop.store(true, Ordering::Release);
                app.save_session();
                app.save_place();
                if app.history_dirty && !app.headless {
                    app.history_dirty = false;
                    config::save_history(&app.data_dir, &app.history);
                }
                app.tabs.clear(); // releases every WebView2 controller cleanly
                app.env = None;
            }
            *control_flow = ControlFlow::Exit;
        } else {
            let mut wait_until = app.next_tick;
            if let Some(deadline) = app.close_deadline {
                wait_until = wait_until.min(deadline);
            }
            *control_flow = ControlFlow::WaitUntil(wait_until);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normal_mode_reuses_single_environment() {
        let data_dir = Path::new("C:\\FeatherData");
        let config = Config {
            remote_debugging_port: 0,
            process_per_site: false,
            ..Config::default()
        };
        let plan = environment_plan(data_dir, &config, &[], false, true);
        assert_eq!(plan.ui_data_dir, data_dir.join("profile"));
        assert_eq!(plan.ui_browser_args, BASE_BROWSER_ARGS);
        assert!(plan.ui_extensions_enabled);
        assert_eq!(plan.tabs_env, None);

        let config_pps = Config {
            remote_debugging_port: 0,
            process_per_site: true,
            ..Config::default()
        };
        let plan_pps = environment_plan(data_dir, &config_pps, &[], false, false);
        assert_eq!(plan_pps.ui_data_dir, data_dir.join("profile"));
        assert_eq!(
            plan_pps.ui_browser_args,
            format!("{BASE_BROWSER_ARGS} --process-per-site")
        );
        assert!(!plan_pps.ui_extensions_enabled);
        assert_eq!(plan_pps.tabs_env, None);
    }

    #[test]
    fn cdp_mode_isolates_toolbar_and_defaults_allow_origins_in_headless() {
        let data_dir = Path::new("C:\\FeatherData");
        let config = Config {
            remote_debugging_port: 9811,
            process_per_site: true,
            ..Config::default()
        };
        let plan = environment_plan(data_dir, &config, &[], false, true);

        // UI gets its own user data folder, no debugging port, no extensions.
        assert_eq!(plan.ui_data_dir, data_dir.join("ui-profile"));
        assert_eq!(plan.ui_browser_args, BASE_BROWSER_ARGS);
        assert!(!plan.ui_browser_args.contains("--remote-debugging-port"));
        assert!(!plan.ui_extensions_enabled);

        // Content tabs get the user's profile with CDP, extensions, and process-per-site.
        assert_eq!(
            plan.tabs_env,
            Some(TabsEnvironmentPlan {
                data_dir: data_dir.join("profile"),
                browser_args: format!(
                    "{BASE_BROWSER_ARGS} --process-per-site --remote-debugging-port=9811 --allow-pre-commit-input"
                ),
                extensions_enabled: true,
            })
        );

        // Headless mode allows only the endpoint's own origins when none are specified.
        let headless_plan = environment_plan(data_dir, &config, &[], true, false);
        assert_eq!(
            headless_plan.tabs_env,
            Some(TabsEnvironmentPlan {
                data_dir: data_dir.join("profile"),
                browser_args: format!(
                    "{BASE_BROWSER_ARGS} --process-per-site --remote-debugging-port=9811 --allow-pre-commit-input --remote-allow-origins=http://127.0.0.1:9811,http://localhost:9811"
                ),
                extensions_enabled: false,
            })
        );

        // Explicit origins are honored verbatim.
        let origins = vec!["http://localhost:3000".to_owned(), "*".to_owned()];
        let custom_plan = environment_plan(data_dir, &config, &origins, true, false);
        assert!(
            custom_plan
                .tabs_env
                .unwrap()
                .browser_args
                .contains("--remote-allow-origins=http://localhost:3000,*")
        );
    }

    #[test]
    fn cli_flag_parsing_supports_headless_cdp_data_dir_and_urls() {
        let args = parse_cli_args([
            "--headless",
            "--remote-debugging-port=9333",
            "--remote-allow-origins=http://localhost:3000,*",
            "--data-dir",
            "C:\\Temp\\FeatherAgent",
            "--close-after-ms=500",
            "--no-blocker",
            "example.com",
            "https://rust-lang.org",
        ])
        .expect("parse valid flags");

        assert!(args.headless);
        assert!(args.no_blocker);
        assert_eq!(args.remote_debugging_port, Some(9333));
        assert_eq!(args.data_dir, Some(PathBuf::from("C:\\Temp\\FeatherAgent")));
        assert_eq!(args.close_after_ms, Some(500));
        assert_eq!(
            args.remote_allow_origins,
            vec!["http://localhost:3000".to_owned(), "*".to_owned()]
        );
        assert_eq!(
            args.urls,
            vec!["example.com".to_owned(), "https://rust-lang.org".to_owned()]
        );

        let alt = parse_cli_args([
            "--remote-debugging-port",
            "0",
            "--user-data-dir=D:\\Profile",
            "--webview-ui",
            "--close-after-ms",
            "300",
        ])
        .expect("parse alternate flags");
        assert_eq!(alt.remote_debugging_port, Some(0));
        assert_eq!(alt.data_dir, Some(PathBuf::from("D:\\Profile")));
        assert_eq!(alt.native_ui, Some(false));
        assert_eq!(alt.close_after_ms, Some(300));
        assert!(!alt.headless);

        assert!(parse_cli_args(["--engine=feather"]).is_err());
        assert!(parse_cli_args(["--remote-debugging-port=abc"]).is_err());
        assert!(parse_cli_args(["--data-dir="]).is_err());
        assert!(parse_cli_args(["--unknown-flag"]).is_err());
    }

    #[test]
    fn find_free_port_returns_nonzero_ephemeral_port() {
        let port = find_free_port().expect("ephemeral loopback port");
        assert!(port > 0);
    }
}
