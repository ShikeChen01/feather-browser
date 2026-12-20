//! Feather: a small tabbed browser built to stay small.
//!
//! The Rust shell owns the window, the tab strip and the memory policy; pages
//! are rendered by Feather's own sandboxed pure-Rust browser engine (default,
//! running each tab inside a Windows AppContainer + Low-IL + ACG + Job Object
//! content worker) or by Windows WebView2 in compatibility mode
//! (`--engine webview2`); the C++ module in `native/` does process-tree memory
//! accounting, request blocking, and Win32 child-HWND framebuffer presentation.
//!
//! Memory is kept down by never holding more engine than is on screen:
//! * an empty tab has no renderer at all (the start page lives in the UI view),
//! * a background tab is put in low-memory mode / compacted at once and frozen
//!   soon after,
//! * a tab left alone long enough, or any background tab once the whole
//!   browser passes its budget, is unloaded and only its URL is kept.

use std::cell::{Cell, RefCell};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::time::{Duration, Instant};

use feather_cdp::{CdpServerConfig, TargetInfo, random_target_id};
use feather_viewer::{PointerKind, TabCursor, TabFrameMeta};
use serde_json::json;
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

use crate::{
    config, control, extensions, feather_cdp_bridge, feather_tab, input, native, native_ui,
    single_instance, surface_host, view,
};
use config::{Bookmark, Config, EngineKind, HistoryEntry, SavedTab, Session, WindowPlace};
use control::ControlRequest;
use extensions::Extensions;
use feather_cdp_bridge::{
    CdpUiRequest, FeatherCdpServer, WindowedTargetEntry, WindowedTargetRegistry,
};
use feather_fetch::FetchRequest;
use feather_tab::{FeatherProfile, FeatherTab, FeatherTabObserver, NoopObserver};
use native_ui::{NativeBookmarkSummary, NativeTabSummary, NativeToolbar, NativeToolbarSnapshot};
use single_instance::SingleInstanceGuard;
use surface_host::{SurfaceEvent, SurfaceHost};
use view::{BlockerShared, TabView};

/// Height of the tab strip plus toolbar, in logical pixels (see ui/index.html).
const CHROME_HEIGHT: f64 = 80.0;
/// WebView2 profile that holds nothing but the toolbar page.
const UI_PROFILE: &str = "FeatherUI";
/// Memory-tuned Chromium flags passed to every WebView2 environment while
/// preserving 100% web compatibility (YouTube 4K, DRM, WebGL, Figma, Google).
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
const TICK: Duration = Duration::from_secs(2);
/// Active animation/timer cadence for the visible Feather engine tab.
const FEATHER_ANIM_TICK: Duration = Duration::from_millis(100);
/// How long to wait before asking a tab to freeze again after a refusal.
const SUSPEND_RETRY: Duration = Duration::from_secs(30);
const MAX_CLOSED_TABS: usize = 20;
const MB: u64 = 1024 * 1024;

const UI_HTML: &str = include_str!("../ui/index.html");
pub(crate) const BUILTIN_BLOCKLIST: &str = include_str!("../assets/blocklist.txt");

/// Parsed command-line options for `feather.exe`.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct CliArgs {
    engine: Option<EngineKind>,
    native_ui: Option<bool>,
    remote_debugging_port: Option<u16>,
    control_port: Option<u16>,
    remote_allow_origins: Vec<String>,
    worker_exe: Option<PathBuf>,
    headless: bool,
    close_after_ms: Option<u64>,
    urls: Vec<String>,
}

fn parse_engine_kind(value: &str) -> Result<EngineKind, String> {
    if value.eq_ignore_ascii_case("feather") {
        Ok(EngineKind::Feather)
    } else if value.eq_ignore_ascii_case("webview2") {
        Ok(EngineKind::WebView2)
    } else {
        Err(format!(
            "invalid --engine value '{value}' (expected 'feather' or 'webview2')"
        ))
    }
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
            "--headless" => parsed.headless = true,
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
            "--engine" => {
                let Some(val) = iter.next() else {
                    return Err("--engine requires a value ('feather' or 'webview2')".to_owned());
                };
                parsed.engine = Some(parse_engine_kind(val.as_ref())?);
            }
            s if s.starts_with("--engine=") => {
                let val = &s["--engine=".len()..];
                parsed.engine = Some(parse_engine_kind(val)?);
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
            "--worker-exe" => {
                let Some(val) = iter.next() else {
                    return Err("--worker-exe requires a path to feather-viewer.exe".to_owned());
                };
                if val.as_ref().is_empty() {
                    return Err("--worker-exe path cannot be empty".to_owned());
                }
                parsed.worker_exe = Some(PathBuf::from(val.as_ref()));
            }
            s if s.starts_with("--worker-exe=") => {
                let val = &s["--worker-exe=".len()..];
                if val.is_empty() {
                    return Err("--worker-exe path cannot be empty".to_owned());
                }
                parsed.worker_exe = Some(PathBuf::from(val));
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

/// Everything that happens outside the event loop is funnelled through it as
/// one of these, so WebView2, Win32 surface, and worker callbacks never touch
/// browser state directly.
#[derive(Debug)]
pub enum Ev {
    /// A JSON command from the UI page.
    Ui(String),
    Title(u32, String),
    Source(u32, String),
    History(u32),
    Loading(u32, bool),
    Favicon(u32, String),
    Audio(u32, bool),
    Fullscreen(u32, bool),
    Suspended(u32, bool),
    /// Saved `(scrollX, scrollY)` for a background WebView2 tab before hibernation.
    ScrollSaved(u32, i32, i32),
    /// Match counts `(current_1based, total)` returned by Feather Lite Find-in-Page.
    FindResult(u32, u32),
    /// Completion of a background Feather Lite file download.
    DownloadDone(String, Result<usize, String>),
    /// The page called `window.close()`.
    CloseRequested(u32),
    /// The renderer behind a tab died.
    RendererGone(u32),
    Key(Key),
    /// Open a URL in a new foreground tab.
    OpenTab(String),
    /// Input event from the Win32 framebuffer host (`--engine feather`).
    Surface(SurfaceEvent),
    /// Fresh frame metadata published by a sandboxed [`FeatherTab`].
    FeatherFrame {
        id: u32,
        cursor: TabCursor,
        can_back: bool,
        can_forward: bool,
    },
    /// Structural CDP tab command in windowed `--engine feather` mode.
    Cdp(CdpUiRequest),
    /// Loopback HTTP control command (`--control-port`, off by default).
    Control(ControlRequest),
    /// Nothing happened; just run the event loop once (and re-check the layout).
    Wake,
}

/// Keyboard shortcuts, reported the same way from every webview and surface.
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

struct ProxyTabObserver {
    proxy: EventLoopProxy<Ev>,
}

impl FeatherTabObserver for ProxyTabObserver {
    fn on_loading(&self, tab_id: u32, loading: bool) {
        let _ = self.proxy.send_event(Ev::Loading(tab_id, loading));
    }

    fn on_frame(&self, tab_id: u32, meta: &TabFrameMeta) {
        let _ = self.proxy.send_event(Ev::Source(tab_id, meta.url.clone()));
        let _ = self.proxy.send_event(Ev::Title(tab_id, meta.title.clone()));
        let _ = self.proxy.send_event(Ev::FeatherFrame {
            id: tab_id,
            cursor: meta.cursor,
            can_back: meta.can_go_back,
            can_forward: meta.can_go_forward,
        });
    }

    fn on_crashed(&self, tab_id: u32) {
        let _ = self.proxy.send_event(Ev::RendererGone(tab_id));
    }
}

enum TabBackend {
    WebView(TabView),
    Feather(FeatherTab),
}

struct Tab {
    id: u32,
    cdp_target_id: String,
    url: String,
    title: String,
    favicon: String,
    /// `None` while the tab is empty or unloaded: no renderer exists for it.
    view: Option<TabBackend>,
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
    /// Per-tab zoom multiplier for Feather Lite (`0.50..=2.50`, default `1.0`).
    zoom: f32,
}

impl Tab {
    fn new(id: u32) -> Self {
        let cdp_target_id = random_target_id().unwrap_or_else(|_| format!("{id:032X}"));
        Self {
            id,
            cdp_target_id,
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
            zoom: 1.0,
        }
    }

    fn state(&self) -> &'static str {
        match &self.view {
            Some(TabBackend::WebView(view)) if view.is_suspended() => "sleeping",
            Some(TabBackend::Feather(tab)) if tab.is_sleeping() => "sleeping",
            Some(_) => "live",
            None if self.url.is_empty() => "blank",
            None => "unloaded",
        }
    }

    fn cdp_target_info(&self) -> TargetInfo {
        let url = if self.url.is_empty() {
            "about:blank".to_owned()
        } else {
            self.url.clone()
        };
        let mut info = TargetInfo::page(self.cdp_target_id.clone(), self.title.clone(), url);
        info.browser_context_id = Some(feather_cdp_bridge::DEFAULT_BROWSER_CONTEXT_ID.to_owned());
        info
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

struct FeatherRuntime {
    surface: SurfaceHost,
    profile: Arc<FeatherProfile>,
    cdp_registry: Arc<WindowedTargetRegistry>,
    cdp: Option<FeatherCdpServer>,
    last_viewport: (u32, u32, f32),
    next_anim_tick: Instant,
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

    fn focus_find(&self) {
        if let Self::Native(n) = self {
            n.focus_find();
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
    // Field order matters: tabs and the framebuffer child HWND must be dropped
    // before the window, and before the environments backing them. `ui` owns
    // either the WebView2 toolbar (Full edition) or the zero-WebView2 pure-Win32
    // native toolbar (Lite edition).
    tabs: Vec<Tab>,
    feather: Option<FeatherRuntime>,
    ui: UiChrome,
    window: Window,

    env: Option<ICoreWebView2Environment>,
    proxy: EventLoopProxy<Ev>,
    this: Weak<RefCell<App>>,
    config: Config,
    /// Engine initialized for this process lifetime (changing engine in Settings
    /// saves `config.engine` for the next launch without breaking active tabs).
    active_engine: EngineKind,
    data_dir: PathBuf,
    blocker: BlockerShared,
    /// `None` while extension support is off or in `--engine feather` mode.
    extensions: Option<Rc<Extensions>>,

    active: usize,
    next_id: u32,
    closed: Vec<SavedTab>,
    memory: native::MemStats,
    bookmarks: Vec<Bookmark>,
    history: Vec<HistoryEntry>,
    history_dirty: bool,
    settings_open: bool,
    find_open: bool,
    find_query: String,
    find_index: usize,
    find_current: u32,
    find_total: u32,
    status_msg: String,
    status_expires: Option<Instant>,
    _single_instance: Option<SingleInstanceGuard>,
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

    fn content_css_viewport(&self) -> (u32, u32, f32) {
        let size = self.window.inner_size();
        let dpi_scale = self.window.scale_factor() as f32;
        let dpi_scale = if dpi_scale.is_finite() && dpi_scale > 0.0 {
            dpi_scale
        } else {
            1.0
        };
        let zoom = self
            .tabs
            .get(self.active)
            .map_or(1.0, |t| t.zoom.clamp(0.5, 2.5));
        let scale = dpi_scale * zoom;
        let chrome = if self.window_fullscreen {
            0
        } else {
            ((CHROME_HEIGHT * self.window.scale_factor()).round() as u32).min(size.height)
        };
        let phys_w = size.width.max(1);
        let phys_h = size.height.saturating_sub(chrome).max(1);
        let css_w = ((phys_w as f32 / scale).ceil() as u32).max(1);
        let css_h = ((phys_h as f32 / scale).ceil() as u32).max(1);
        (css_w, css_h, scale)
    }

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

    fn adjust_lite_zoom(&mut self, next_zoom: f32) {
        if self.active_engine != EngineKind::Feather {
            return;
        }
        let clamped = (next_zoom.clamp(0.5, 2.5) * 20.0).round() / 20.0;
        let Some(tab) = self.tabs.get_mut(self.active) else {
            return;
        };
        if (tab.zoom - clamped).abs() < 0.001 {
            return;
        }
        tab.zoom = clamped;
        let viewport = self.content_css_viewport();
        if let Some(TabBackend::Feather(ftab)) =
            self.tabs.get(self.active).and_then(|t| t.view.as_ref())
        {
            ftab.resize(viewport.0, viewport.1, viewport.2);
        }
        if let Some(feather) = &mut self.feather {
            feather.last_viewport = viewport;
        }
        self.dirty = true;
    }

    fn run_feather_find(&mut self, query: String, step: isize) {
        self.find_query = query;
        if self.active_engine != EngineKind::Feather {
            return;
        }
        let Some(TabBackend::Feather(ftab)) =
            self.tabs.get(self.active).and_then(|t| t.view.as_ref())
        else {
            self.find_current = 0;
            self.find_total = 0;
            self.dirty = true;
            return;
        };
        if step > 0 {
            self.find_index = self.find_index.saturating_add(1);
        } else if step < 0 {
            self.find_index = self.find_index.saturating_sub(1);
        } else {
            self.find_index = 0;
        }
        let q_lit = serde_json::to_string(&self.find_query).unwrap_or_else(|_| "\"\"".to_owned());
        let idx = self.find_index;
        let script = format!(
            "(function(){{\
                var old=document.querySelectorAll('mark[data-feather-find]');\
                for(var i=0;i<old.length;i++){{var m=old[i],p=m.parentNode;if(p){{p.replaceChild(document.createTextNode(m.textContent||''),m);p.normalize();}}}}\
                var q={q_lit}.toLowerCase();\
                if(!q)return JSON.stringify([0,0]);\
                var nodes=[],stack=[document.body];\
                while(stack.length){{var n=stack.pop();if(!n)continue;\
                    if(n.nodeType===3){{if((n.nodeValue||'').toLowerCase().indexOf(q)!==-1)nodes.push(n);}}\
                    else if(n.nodeType===1&&n.tagName!=='SCRIPT'&&n.tagName!=='STYLE'&&n.tagName!=='TEXTAREA'){{for(var c=n.childNodes.length-1;c>=0;c--)stack.push(n.childNodes[c]);}}\
                }}\
                var marks=[];\
                for(var k=0;k<nodes.length&&marks.length<200;k++){{\
                    var tn=nodes[k],txt=tn.nodeValue||'',low=txt.toLowerCase(),pos=0,frag=document.createDocumentFragment();\
                    while(marks.length<200){{var hit=low.indexOf(q,pos);if(hit===-1)break;\
                        if(hit>pos)frag.appendChild(document.createTextNode(txt.slice(pos,hit)));\
                        var mk=document.createElement('mark');mk.setAttribute('data-feather-find','1');\
                        mk.style.background='#fde047';mk.style.color='#111';mk.textContent=txt.slice(hit,hit+q.length);\
                        frag.appendChild(mk);marks.push(mk);pos=hit+q.length;\
                    }}\
                    if(pos<txt.length)frag.appendChild(document.createTextNode(txt.slice(pos)));\
                    if(tn.parentNode)tn.parentNode.replaceChild(frag,tn);\
                }}\
                if(!marks.length)return JSON.stringify([0,0]);\
                var cur=(({idx}%marks.length)+marks.length)%marks.length;\
                marks[cur].style.background='#fb923c';\
                if(marks[cur].scrollIntoView)marks[cur].scrollIntoView();\
                return JSON.stringify([cur+1,marks.length]);\
            }})();"
        );
        let handle = ftab.handle();
        let proxy = self.proxy.clone();
        std::thread::spawn(move || {
            if let Ok(res) = handle.evaluate_js_sync(script)
                && res.ok
            {
                let parsed = serde_json::from_str::<[u32; 2]>(&res.value_json)
                    .ok()
                    .or_else(|| {
                        serde_json::from_str::<String>(&res.value_json)
                            .ok()
                            .and_then(|inner| serde_json::from_str::<[u32; 2]>(&inner).ok())
                    });
                if let Some([cur, total]) = parsed {
                    let _ = proxy.send_event(Ev::FindResult(cur, total));
                }
            }
        });
    }

    fn close_find(&mut self) {
        if !self.find_open && self.find_query.is_empty() {
            return;
        }
        self.find_open = false;
        self.find_current = 0;
        self.find_total = 0;
        self.run_feather_find(String::new(), 0);
        self.focus_active_page();
        self.dirty = true;
    }

    fn start_lite_download(&mut self, url: &str, filename: &str) {
        let Some(fetcher) = self.feather.as_ref().map(|f| f.profile.fetcher().clone()) else {
            return;
        };
        let Some(dest) = single_instance::prompt_save_file(&self.window, filename) else {
            return;
        };
        let display_name = dest
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or(filename)
            .to_owned();
        self.set_status(format!("Downloading {display_name}..."), 30);
        let url_owned = url.to_owned();
        let proxy = self.proxy.clone();
        std::thread::spawn(move || {
            let outcome = match fetcher.fetch(&FetchRequest::get(&url_owned)) {
                Ok(resp) if (200..300).contains(&resp.status) => {
                    let bytes = resp.body.len();
                    let tmp = dest.with_extension("featherpart");
                    match std::fs::write(&tmp, &resp.body)
                        .and_then(|()| std::fs::rename(&tmp, &dest))
                    {
                        Ok(()) => Ok(bytes),
                        Err(err) => {
                            let _ = std::fs::remove_file(&tmp);
                            Err(err.to_string())
                        }
                    }
                }
                Ok(resp) => Err(format!("HTTP {}", resp.status)),
                Err(err) => Err(err.to_string()),
            };
            let _ = proxy.send_event(Ev::DownloadDone(display_name, outcome));
        });
    }

    fn layout(&mut self) {
        let size = self.window.inner_size();
        if size.width == 0 || size.height == 0 {
            return; // minimised
        }
        let chrome = ((CHROME_HEIGHT * self.window.scale_factor()).round() as u32).min(size.height);
        let full = rect(0, 0, size.width, size.height);
        let content_h = size.height.saturating_sub(chrome).max(1);

        if self.settings_open {
            if let Some(feather) = &self.feather {
                feather.surface.set_visible(false);
            }
            if let Some(TabBackend::WebView(view)) =
                self.tabs.get(self.active).and_then(|tab| tab.view.as_ref())
            {
                let _ = view.webview.set_visible(false);
            }
            self.ui.set_visible(true);
            self.ui.set_bounds(full);
            return;
        }

        enum ActiveKind {
            None,
            WebView,
            Feather,
        }
        let kind = match self.tabs.get(self.active).and_then(|tab| tab.view.as_ref()) {
            Some(TabBackend::WebView(_)) => ActiveKind::WebView,
            Some(TabBackend::Feather(_)) => ActiveKind::Feather,
            None => ActiveKind::None,
        };

        match kind {
            ActiveKind::WebView => {
                if let Some(feather) = &self.feather {
                    feather.surface.set_visible(false);
                }
                if let Some(TabBackend::WebView(view)) =
                    self.tabs.get(self.active).and_then(|tab| tab.view.as_ref())
                {
                    if self.window_fullscreen {
                        self.ui.set_visible(false);
                        let _ = view.webview.set_bounds(full);
                    } else {
                        self.ui.set_visible(true);
                        self.ui.set_bounds(rect(0, 0, size.width, chrome));
                        let _ = view
                            .webview
                            .set_bounds(rect(0, chrome, size.width, content_h));
                    }
                    if !self.minimized {
                        let _ = view.webview.set_visible(true);
                    }
                }
            }
            ActiveKind::Feather => {
                let viewport = self.content_css_viewport();
                let mut resized_viewport = None;
                if let Some(feather) = &mut self.feather {
                    if self.window_fullscreen {
                        self.ui.set_visible(false);
                        feather.surface.set_bounds(0, 0, size.width, size.height);
                    } else {
                        self.ui.set_visible(true);
                        self.ui.set_bounds(rect(0, 0, size.width, chrome));
                        feather
                            .surface
                            .set_bounds(0, chrome as i32, size.width, content_h);
                    }
                    feather.surface.set_visible(true);
                    if feather.last_viewport != viewport {
                        feather.last_viewport = viewport;
                        resized_viewport = Some(viewport);
                    }
                }
                if let Some((w, h, scale)) = resized_viewport
                    && let Some(TabBackend::Feather(tab)) =
                        self.tabs.get(self.active).and_then(|t| t.view.as_ref())
                {
                    tab.resize(w, h, scale);
                }
            }
            ActiveKind::None => {
                if let Some(feather) = &self.feather {
                    feather.surface.set_visible(false);
                }
                // Nothing loaded: the UI page fills the window with the start page.
                self.ui.set_visible(true);
                self.ui.set_bounds(full);
            }
        }
    }

    /// Reacts to a size change. While the window is minimised the page that
    /// was on screen is hidden too, so it gets frozen like a background tab.
    /// It is never unloaded: whatever was typed into it must still be there
    /// when the window comes back.
    fn on_resize(&mut self) {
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
        let chrome = ((CHROME_HEIGHT * self.window.scale_factor()).round() as u32).min(size.height);
        rect(0, chrome, size.width.max(1), (size.height - chrome).max(1))
    }

    // ---- tabs --------------------------------------------------------------

    fn index_of(&self, id: u32) -> Option<usize> {
        self.tabs.iter().position(|tab| tab.id == id)
    }

    fn index_of_cdp_target(&self, target_id: &str) -> Option<usize> {
        self.tabs
            .iter()
            .position(|tab| tab.cdp_target_id == target_id)
    }

    fn tab_mut(&mut self, id: u32) -> Option<&mut Tab> {
        self.tabs.iter_mut().find(|tab| tab.id == id)
    }

    fn sync_cdp_registry(&self) {
        let Some(feather) = &self.feather else {
            return;
        };
        let entries: Vec<WindowedTargetEntry> = self
            .tabs
            .iter()
            .map(|tab| {
                let handle = match &tab.view {
                    Some(TabBackend::Feather(ftab)) => Some(ftab.handle()),
                    _ => None,
                };
                WindowedTargetEntry {
                    info: tab.cdp_target_info(),
                    handle,
                }
            })
            .collect();
        feather.cdp_registry.sync_entries(entries);
    }

    fn ensure_webview_env(&mut self) -> Option<ICoreWebView2Environment> {
        if let Some(env) = &self.env {
            return Some(env.clone());
        }
        let plan = environment_plan(&self.data_dir, &self.config, self.extensions.is_some());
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

        match TabView::create(
            &self.window,
            &env,
            &self.proxy,
            &self.blocker,
            id,
            url,
            self.content_rect(),
            visible,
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

    fn create_feather_tab(&self, id: u32, url: Option<&str>) -> Option<FeatherTab> {
        let feather = self.feather.as_ref()?;
        let viewport = self.content_css_viewport();
        let observer = Arc::new(ProxyTabObserver {
            proxy: self.proxy.clone(),
        });
        match FeatherTab::spawn(id, &feather.profile, viewport, observer) {
            Ok(tab) => {
                if let Some(url) = url {
                    tab.navigate(url, viewport.0, viewport.1, viewport.2);
                }
                Some(tab)
            }
            Err(error) => {
                eprintln!("feather: could not spawn sandboxed Feather engine tab: {error}");
                None
            }
        }
    }

    fn create_backend(&mut self, id: u32, url: Option<&str>, visible: bool) -> Option<TabBackend> {
        match self.active_engine {
            EngineKind::WebView2 => self
                .create_webview(id, url, visible)
                .map(TabBackend::WebView),
            EngineKind::Feather => self.create_feather_tab(id, url).map(TabBackend::Feather),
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
        let info = tab.cdp_target_info();
        self.tabs.push(tab);
        self.session_dirty = true;
        self.sync_cdp_registry();
        if let Some(feather) = &self.feather
            && let Some(cdp) = &feather.cdp
        {
            cdp.event_sink().notify_target_created(&info);
        }
        self.tabs.len() - 1
    }

    /// A tab for `window.open` / `target=_blank`: WebView2 navigates it itself.
    fn open_popup_tab(&mut self) -> Option<ICoreWebView2> {
        let index = self.new_tab(None);
        let id = self.tabs[index].id;
        let view = self.create_webview(id, None, false)?;
        let core = view.webview.webview();
        self.tabs[index].view = Some(TabBackend::WebView(view));
        self.tabs[index].loading = true;
        self.select(index);
        Some(core)
    }

    fn upload_active_feather_frame(&self) {
        let Some(feather) = &self.feather else {
            return;
        };
        let Some(TabBackend::Feather(tab)) =
            self.tabs.get(self.active).and_then(|t| t.view.as_ref())
        else {
            feather.surface.clear();
            return;
        };
        let snap = tab.snapshot();
        feather.surface.set_cursor(snap.cursor);
        if let Some(frame) = tab.latest_frame() {
            feather
                .surface
                .upload_rgba(frame.width, frame.height, &frame.rgba);
        } else {
            feather.surface.clear();
        }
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
            let backend = self.create_backend(id, Some(&url), true);
            self.tabs[index].view = backend;
            self.tabs[index].loading = self.tabs[index].view.is_some();
            self.sync_cdp_registry();
        }

        let viewport = self.content_css_viewport();
        let tab = &mut self.tabs[index];
        tab.last_active = now;
        tab.hidden_since = None;
        tab.suspend_tried = None;
        let fullscreen = tab.page_fullscreen;
        match tab.view.as_mut() {
            Some(TabBackend::WebView(view)) => view.wake(),
            Some(TabBackend::Feather(ftab)) => {
                ftab.wake();
                let snap = ftab.snapshot();
                if (snap.width, snap.height) != (viewport.0, viewport.1)
                    || (snap.scale - viewport.2).abs() > 0.01
                {
                    ftab.resize(viewport.0, viewport.1, viewport.2);
                }
            }
            None => {}
        }
        self.set_fullscreen(fullscreen);
        self.layout();
        match self.tabs[index].view.as_ref() {
            Some(TabBackend::WebView(view)) => {
                let _ = view.webview.set_visible(true);
                let _ = view.webview.focus();
            }
            Some(TabBackend::Feather(_)) => {
                self.upload_active_feather_frame();
                if let Some(feather) = &self.feather {
                    feather.surface.set_visible(true);
                    feather.surface.focus();
                }
            }
            None => self.focus_address(),
        }
        self.update_title();
        self.dirty = true;
        self.session_dirty = true;
        if self.minimized {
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
        match tab.view.as_mut() {
            Some(TabBackend::WebView(view)) => {
                view.capture_scroll(&proxy, id);
                view.background();
            }
            Some(TabBackend::Feather(ftab)) => ftab.on_background(),
            None => {}
        }
    }

    fn close_tab(&mut self, index: usize) {
        if index >= self.tabs.len() {
            return;
        }
        let tab = self.tabs.remove(index);
        let removed_target_id = tab.cdp_target_id.clone();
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
        self.sync_cdp_registry();
        if let Some(feather) = &self.feather
            && let Some(cdp) = &feather.cdp
        {
            cdp.event_sink().notify_target_destroyed(&removed_target_id);
        }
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
        if self.active_engine == EngineKind::Feather
            && let Some(filename) = downloadable_filename(&url)
        {
            self.start_lite_download(&url, &filename);
            return;
        }
        let index = self.active;
        let viewport = self.content_css_viewport();
        let Some(tab) = self.tabs.get_mut(index) else {
            return;
        };
        tab.url = url.clone();
        tab.loading = true;
        tab.saved_scroll = None;
        match tab.view.as_ref() {
            Some(TabBackend::WebView(view)) => {
                let _ = view.webview.load_url(&url);
                let _ = view.webview.focus();
            }
            Some(TabBackend::Feather(ftab)) => {
                ftab.navigate(&url, viewport.0, viewport.1, viewport.2);
                if let Some(feather) = &self.feather {
                    feather.surface.focus();
                }
            }
            None => {
                tab.title = url.clone();
                self.select(index); // creates the view and loads `url`
            }
        }
        self.sync_cdp_registry();
        self.dirty = true;
        self.session_dirty = true;
    }

    fn focus_address(&self) {
        let blank = !self.settings_open
            && self
                .tabs
                .get(self.active)
                .is_none_or(|tab| tab.view.is_none());
        self.ui.focus_address(blank);
    }

    fn focus_active_page(&self) {
        if self.settings_open {
            self.ui.focus();
            return;
        }
        match self.tabs.get(self.active).and_then(|tab| tab.view.as_ref()) {
            Some(TabBackend::WebView(view)) => {
                let _ = view.webview.focus();
            }
            Some(TabBackend::Feather(_)) => {
                if let Some(feather) = &self.feather {
                    feather.surface.focus();
                }
            }
            None => self.focus_address(),
        }
    }

    fn update_title(&self) {
        let app_name = match self.active_engine {
            EngineKind::WebView2 => "Feather",
            EngineKind::Feather => "Feather (Rust)",
        };
        let title = self
            .tabs
            .get(self.active)
            .map(|tab| tab.title.as_str())
            .filter(|title| !title.is_empty());
        match title {
            Some(title) => self.window.set_title(&format!("{title} – {app_name}")),
            None => self.window.set_title(app_name),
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
        let ui_pid = self.ui.browser_process_id();
        let mut roots = vec![std::process::id(), ui_pid];

        match self.active_engine {
            EngineKind::WebView2 => {
                // Always include the WebView2 tabs browser process tree (essential
                // both when CDP isolates the toolbar and when Feather Full uses
                // the zero-WebView2 native Win32 toolbar where `ui_pid == 0`).
                let tabs_pid = self
                    .tabs
                    .iter()
                    .find_map(|tab| match &tab.view {
                        Some(TabBackend::WebView(view)) => Some(view),
                        _ => None,
                    })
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
            }
            EngineKind::Feather => {
                for tab in &self.tabs {
                    if let Some(TabBackend::Feather(ftab)) = &tab.view {
                        let pid = ftab.pid();
                        if pid != 0 {
                            roots.push(pid);
                        }
                    }
                }
            }
        }
        roots
    }

    fn trim_webview_memory(&self) {
        if self.active_engine != EngineKind::WebView2 {
            return;
        }
        let self_pid = std::process::id();
        let roots: Vec<u32> = self
            .memory_roots()
            .into_iter()
            .filter(|&pid| pid != 0 && pid != self_pid)
            .collect();
        if !roots.is_empty() {
            let _ = native::trim_tree(&roots, self_pid);
        }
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
        let mut unloaded = false;
        for (index, tab) in self.tabs.iter_mut().enumerate() {
            if index != active && tab.view.is_some() && !tab.audible {
                tab.unload();
                unloaded = true;
            }
        }
        if unloaded {
            self.trim_webview_memory();
        }
        self.sync_cdp_registry();
        self.dirty = true;
    }

    fn tick(&mut self) {
        let now = Instant::now();
        let suspend_after = Duration::from_secs(self.config.suspend_after_secs);
        let discard_after = Duration::from_secs(self.config.discard_after_secs);
        // While the window is minimised no tab is on screen.
        let on_screen = if self.minimized {
            usize::MAX
        } else {
            self.active
        };
        let selected = self.active;
        let mut unloaded_any = false;

        for (index, tab) in self.tabs.iter_mut().enumerate() {
            let (Some(hidden_since), false) = (tab.hidden_since, index == on_screen) else {
                continue;
            };
            if tab.view.is_none() || tab.audible {
                continue;
            }
            let hidden = now.duration_since(hidden_since);

            if self.config.discard_after_secs > 0 && hidden >= discard_after && index != selected {
                tab.unload();
                unloaded_any = true;
                continue;
            }
            match tab.view.as_mut() {
                Some(TabBackend::WebView(view)) => {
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
                Some(TabBackend::Feather(ftab))
                    if self.config.suspend_after_secs > 0
                        && !ftab.is_sleeping()
                        && hidden >= suspend_after =>
                {
                    ftab.mark_sleeping();
                    ftab.on_background();
                    let pid = ftab.pid();
                    if pid != 0 {
                        let _ = native::trim_tree(&[pid], 0);
                    }
                }
                Some(TabBackend::Feather(_)) | None => {}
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
            && used > budget
            && !still_falling
            && let Some(index) = self.unload_candidate()
        {
            self.tabs[index].unload();
            unloaded_any = true;
            self.budget_cooldown = 2;
        }

        if unloaded_any {
            self.trim_webview_memory();
            self.sync_cdp_registry();
        }
        if self.session_dirty {
            self.save_session();
        }
        if self.history_dirty {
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
    /// screen, where the window has no ordinary frame of its own; the place
    /// saved by an earlier run then stays.
    fn save_place(&self) {
        if self.window_fullscreen {
            return;
        }
        if let Some(place) = current_place(&self.window) {
            config::save_window(&self.data_dir, &place);
        }
    }

    fn save_session(&mut self) {
        self.session_dirty = false;
        if !self.config.restore_session {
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
        if !self.ui_ready {
            return;
        }
        let active = self.tabs.get(self.active);
        let (blocker_tab, blocker_total, blocker_domains) = match &self.feather {
            Some(feather) => {
                let tab_blocked = active
                    .and_then(|tab| match &tab.view {
                        Some(TabBackend::Feather(ftab)) => Some(ftab.blocked_count()),
                        _ => None,
                    })
                    .unwrap_or(0);
                (
                    tab_blocked,
                    feather.profile.blocklist().blocked_count(),
                    feather.profile.blocklist().len(),
                )
            }
            None => {
                let tab_blocked = active
                    .and_then(|tab| match &tab.view {
                        Some(TabBackend::WebView(view)) => Some(view.blocked.get()),
                        _ => None,
                    })
                    .unwrap_or(0);
                (
                    tab_blocked,
                    self.blocker.total.get(),
                    native::blocker_count(),
                )
            }
        };
        let active_engine_name = match self.active_engine {
            EngineKind::WebView2 => "webview2",
            EngineKind::Feather => "feather",
        };
        let configured_engine_name = match self.config.engine {
            EngineKind::WebView2 => "webview2",
            EngineKind::Feather => "feather",
        };
        match &self.ui {
            UiChrome::WebView(w) => {
                let state = json!({
                    "engine": active_engine_name,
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
                        "engine": configured_engine_name,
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
                let active_zoom = active.map_or(100, |t| (t.zoom * 100.0).round() as u32);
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
                    find_open: self.find_open,
                    is_bookmarked: config::is_bookmarked(&self.bookmarks, active_url),
                    can_back: active.is_some_and(|t| t.can_back),
                    can_forward: active.is_some_and(|t| t.can_forward),
                    loading: active.is_some_and(|t| t.loading),
                    blocker_enabled: self.blocker.enabled.get(),
                    restore_session: self.config.restore_session,
                    is_webview2: self.active_engine == EngineKind::WebView2,
                    find_current: self.find_current,
                    find_total: self.find_total,
                    zoom_pct: active_zoom,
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
        if let Some(feather) = &self.feather {
            feather
                .profile
                .blocklist()
                .set_enabled(self.config.block_trackers);
        }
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
            self.ui.focus();
        } else {
            if matches!(
                self.tabs.get(self.active).and_then(|t| t.view.as_ref()),
                Some(TabBackend::Feather(_))
            ) {
                self.upload_active_feather_frame();
            }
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
            "find_query" => {
                if let Some(q) = message["query"].as_str() {
                    self.run_feather_find(q.to_owned(), 0);
                }
            }
            "find_step" => {
                let forward = message["forward"].as_bool().unwrap_or(true);
                let q = self.find_query.clone();
                self.run_feather_find(q, if forward { 1 } else { -1 });
            }
            "find_close" => self.close_find(),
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
            Key::FindInPage => {
                if self.active_engine == EngineKind::Feather {
                    self.find_open = true;
                    self.push_state();
                    self.ui.focus_find();
                } else {
                    self.focus_active_page();
                }
            }
            Key::ZoomIn => {
                let cur = self.tabs.get(self.active).map_or(1.0, |t| t.zoom);
                self.adjust_lite_zoom(cur + 0.10);
            }
            Key::ZoomOut => {
                let cur = self.tabs.get(self.active).map_or(1.0, |t| t.zoom);
                self.adjust_lite_zoom(cur - 0.10);
            }
            Key::ZoomReset => self.adjust_lite_zoom(1.0),
            Key::Back | Key::Forward | Key::Reload | Key::Stop => {
                if self.settings_open && key != Key::Stop {
                    self.settings_open = false;
                    self.layout();
                    self.dirty = true;
                }
                match self.tabs.get_mut(self.active).map(|tab| tab.view.as_ref()) {
                    Some(Some(TabBackend::WebView(view))) => view.command(key),
                    Some(Some(TabBackend::Feather(ftab))) => match key {
                        Key::Back => ftab.go_back(),
                        Key::Forward => ftab.go_forward(),
                        Key::Reload => ftab.reload(),
                        Key::Stop => {
                            if let Some(tab) = self.tabs.get_mut(self.active) {
                                tab.loading = false;
                                self.dirty = true;
                            }
                        }
                        _ => {}
                    },
                    // The page is gone (its renderer crashed): reload brings it back.
                    Some(None) if key == Key::Reload => self.select(self.active),
                    _ => {}
                }
            }
            Key::NextTab | Key::PrevTab => {}
        }
    }

    fn handle_surface_event(&mut self, event: SurfaceEvent) {
        if let SurfaceEvent::KeyDown {
            vk,
            modifiers,
            repeat,
        } = event
        {
            let mods = view::Modifiers {
                ctrl: modifiers.ctrl,
                shift: modifiers.shift,
                alt: modifiers.alt,
            };
            if let Some(key) = view::shortcut(vk, mods, true) {
                if !repeat || matches!(key, Key::NextTab | Key::PrevTab) {
                    self.on_key(key);
                }
                return;
            }
        }

        let scale = self.window.scale_factor() as f32;
        let scale = if scale.is_finite() && scale > 0.0 {
            scale
        } else {
            1.0
        };
        let Some(TabBackend::Feather(ftab)) =
            self.tabs.get(self.active).and_then(|t| t.view.as_ref())
        else {
            return;
        };

        match event {
            SurfaceEvent::MouseMove { x, y, modifiers } => {
                ftab.pointer(
                    PointerKind::Move,
                    x as f32 / scale,
                    y as f32 / scale,
                    0,
                    modifiers,
                );
            }
            SurfaceEvent::MouseDown {
                x,
                y,
                button,
                modifiers,
            } => {
                ftab.pointer(
                    PointerKind::Down,
                    x as f32 / scale,
                    y as f32 / scale,
                    button,
                    modifiers,
                );
            }
            SurfaceEvent::MouseUp {
                x,
                y,
                button,
                modifiers,
            } => {
                ftab.pointer(
                    PointerKind::Up,
                    x as f32 / scale,
                    y as f32 / scale,
                    button,
                    modifiers,
                );
            }
            SurfaceEvent::Wheel {
                x,
                y,
                delta_x,
                delta_y,
                modifiers,
            } => {
                if modifiers.ctrl {
                    if delta_y > 0.0 {
                        self.on_key(Key::ZoomIn);
                    } else if delta_y < 0.0 {
                        self.on_key(Key::ZoomOut);
                    }
                    return;
                }
                ftab.wheel(
                    x as f32 / scale,
                    y as f32 / scale,
                    delta_x,
                    delta_y,
                    modifiers,
                );
            }
            SurfaceEvent::KeyDown {
                vk,
                modifiers,
                repeat,
            } => {
                ftab.key(true, None, None, vk, modifiers, repeat);
            }
            SurfaceEvent::KeyUp { vk, modifiers } => {
                ftab.key(false, None, None, vk, modifiers, false);
            }
            SurfaceEvent::Char { ch, modifiers } => {
                if !ch.is_control() && !modifiers.ctrl && !modifiers.alt {
                    ftab.text_input(ch.to_string());
                }
            }
        }
    }

    fn handle_cdp_request(&mut self, request: CdpUiRequest) {
        match request {
            CdpUiRequest::CreateTarget { url, reply } => {
                if self.tabs.len() >= 64 {
                    let _ = reply.send(Err(feather_cdp::CdpError::server_error(
                        "maximum number of open targets reached",
                    )));
                    return;
                }
                let index = self.new_tab(Some(url));
                let id = self.tabs[index].id;
                let Some(ftab) = self.create_feather_tab(id, None) else {
                    self.tabs.remove(index);
                    self.sync_cdp_registry();
                    let _ = reply.send(Err(feather_cdp::CdpError::internal_error(
                        "failed to spawn sandboxed Feather tab",
                    )));
                    return;
                };
                let handle = ftab.handle();
                self.tabs[index].view = Some(TabBackend::Feather(ftab));
                let info = self.tabs[index].cdp_target_info();
                self.select(index);
                self.sync_cdp_registry();
                let _ = reply.send(Ok((info, handle)));
            }
            CdpUiRequest::CloseTarget { target_id, reply } => {
                let closed = if let Some(index) = self.index_of_cdp_target(&target_id) {
                    self.close_tab(index);
                    true
                } else {
                    false
                };
                let _ = reply.send(Ok(closed));
            }
            CdpUiRequest::ActivateTarget { target_id, reply } => {
                let res = if let Some(index) = self.index_of_cdp_target(&target_id) {
                    self.select(index);
                    Ok(())
                } else {
                    Err(feather_cdp::CdpError::server_error(format!(
                        "No target with given id found: {target_id}"
                    )))
                };
                let _ = reply.send(res);
            }
            CdpUiRequest::EnsureLoaded { target_id, reply } => {
                let Some(index) = self.index_of_cdp_target(&target_id) else {
                    let _ = reply.send(Err(feather_cdp::CdpError::server_error(format!(
                        "No target with given id found: {target_id}"
                    ))));
                    return;
                };
                if let Some(TabBackend::Feather(ftab)) = self.tabs[index].view.as_ref() {
                    let _ = reply.send(Ok(ftab.handle()));
                    return;
                }
                let id = self.tabs[index].id;
                let url = if self.tabs[index].url.is_empty() {
                    "about:blank".to_owned()
                } else {
                    self.tabs[index].url.clone()
                };
                let Some(ftab) = self.create_feather_tab(id, Some(&url)) else {
                    let _ = reply.send(Err(feather_cdp::CdpError::internal_error(
                        "failed to spawn sandboxed Feather tab",
                    )));
                    return;
                };
                let handle = ftab.handle();
                self.tabs[index].view = Some(TabBackend::Feather(ftab));
                self.sync_cdp_registry();
                if index == self.active {
                    self.layout();
                    self.upload_active_feather_frame();
                }
                let _ = reply.send(Ok(handle));
            }
            CdpUiRequest::BrowserClose => {
                self.exit = true;
            }
        }
    }

    fn handle_control_request(&mut self, request: ControlRequest) {
        match request {
            ControlRequest::State { reply } => {
                self.sample_memory();
                let body = json!({
                    "engine": match self.active_engine {
                        EngineKind::Feather => "feather",
                        EngineKind::WebView2 => "webview2",
                    },
                    "native_ui": self.ui.is_native(),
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
            Ev::Surface(surface_ev) => self.handle_surface_event(surface_ev),
            Ev::Cdp(cdp_req) => self.handle_cdp_request(cdp_req),
            Ev::Control(ctrl_req) => self.handle_control_request(ctrl_req),
            Ev::OpenTab(url) => {
                if let Some(resolved) = input::resolve(&url, &self.config.search_url) {
                    let index = self.new_tab(Some(resolved));
                    self.select(index);
                }
            }
            Ev::FindResult(cur, total) => {
                self.find_current = cur;
                self.find_total = total;
                self.dirty = true;
            }
            Ev::DownloadDone(name, outcome) => match outcome {
                Ok(bytes) => {
                    let kb = (bytes as f64) / 1024.0;
                    if kb >= 1024.0 {
                        self.set_status(format!("Saved {name} ({:.1} MB)", kb / 1024.0), 6);
                    } else {
                        self.set_status(format!("Saved {name} ({kb:.0} KB)"), 6);
                    }
                }
                Err(err) => {
                    self.set_status(format!("Download failed: {err}"), 6);
                }
            },
            Ev::Title(id, title) => {
                let mut changed_info = None;
                let mut hist_pair = None;
                if let Some(tab) = self.tab_mut(id) {
                    if tab.title != title {
                        tab.title = title;
                        changed_info = Some(tab.cdp_target_info());
                        if !tab.url.is_empty() {
                            hist_pair = Some((tab.url.clone(), tab.title.clone()));
                        }
                    }
                    self.update_title();
                    self.dirty = true;
                    self.session_dirty = true;
                }
                if let Some((u, t)) = hist_pair
                    && config::record_history(&mut self.history, &u, &t)
                {
                    self.history_dirty = true;
                }
                if let Some(info) = changed_info {
                    self.sync_cdp_registry();
                    if let Some(feather) = &self.feather
                        && let Some(cdp) = &feather.cdp
                    {
                        cdp.event_sink().notify_target_info_changed(&info);
                    }
                }
            }
            Ev::Source(id, url) => {
                let mut changed_info = None;
                let mut hist_pair = None;
                if let Some(tab) = self.tab_mut(id) {
                    // A popup starts at about:blank before its real page arrives.
                    if (url != "about:blank" || tab.url.is_empty()) && tab.url != url {
                        tab.url = url;
                        changed_info = Some(tab.cdp_target_info());
                        hist_pair = Some((tab.url.clone(), tab.title.clone()));
                    }
                    self.dirty = true;
                    self.session_dirty = true;
                }
                if let Some((u, t)) = hist_pair
                    && config::record_history(&mut self.history, &u, &t)
                {
                    self.history_dirty = true;
                }
                if let Some(info) = changed_info {
                    self.sync_cdp_registry();
                    if let Some(feather) = &self.feather
                        && let Some(cdp) = &feather.cdp
                    {
                        cdp.event_sink().notify_target_info_changed(&info);
                    }
                }
            }
            Ev::History(id) => {
                if let Some(tab) = self.tab_mut(id)
                    && let Some(TabBackend::WebView(view)) = tab.view.as_ref()
                {
                    (tab.can_back, tab.can_forward) = view.history();
                    self.dirty = true;
                }
            }
            Ev::FeatherFrame {
                id,
                cursor,
                can_back,
                can_forward,
            } => {
                let is_active = self.index_of(id) == Some(self.active);
                if let Some(tab) = self.tab_mut(id) {
                    tab.can_back = can_back;
                    tab.can_forward = can_forward;
                    self.dirty = true;
                }
                if is_active {
                    self.upload_active_feather_frame();
                    if let Some(feather) = &self.feather {
                        feather.surface.set_cursor(cursor);
                    }
                }
            }
            Ev::Loading(id, loading) => {
                if let Some(tab) = self.tab_mut(id) {
                    tab.loading = loading;
                    if loading {
                        tab.favicon.clear();
                    } else if let Some((sx, sy)) = tab.saved_scroll.take()
                        && let Some(TabBackend::WebView(view)) = tab.view.as_ref()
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
                if is_active {
                    self.set_fullscreen(on);
                    self.layout();
                }
            }
            Ev::Suspended(id, ok) => {
                if let Some(TabBackend::WebView(view)) =
                    self.tab_mut(id).and_then(|tab| tab.view.as_mut())
                {
                    view.on_suspend_result(ok);
                    self.dirty = true;
                }
                if ok {
                    self.trim_webview_memory();
                }
            }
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
                self.sync_cdp_registry();
                if is_active {
                    if let Some(feather) = &self.feather {
                        feather.surface.clear();
                    }
                    self.layout();
                }
            }
        }
    }
}

/// Returns the suggested filename when `url` points directly to a downloadable
/// binary/archive/document file (used by Feather Lite's Save-As downloader).
fn downloadable_filename(url: &str) -> Option<String> {
    let clean = url.split(['?', '#']).next().unwrap_or(url);
    let rest = clean
        .strip_prefix("https://")
        .or_else(|| clean.strip_prefix("http://"))?;
    let path_start = rest.find('/')?;
    let segment = rest[path_start + 1..].rsplit('/').next()?;
    if segment.is_empty() || segment.contains(['\\', ':', '*', '"', '<', '>', '|']) {
        return None;
    }
    let ext = segment.rsplit('.').next()?.to_ascii_lowercase();
    const EXTS: &[&str] = &[
        "zip", "7z", "rar", "tar", "gz", "xz", "bz2", "exe", "msi", "dmg", "deb", "rpm", "apk",
        "iso", "pdf", "docx", "xlsx", "pptx", "csv", "bin",
    ];
    EXTS.contains(&ext.as_str()).then(|| segment.to_owned())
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
    /// Separate WebView2 environment for content tabs when CDP is enabled in
    /// WebView2 mode, so the privileged toolbar WebView is never exposed on
    /// the debugging port.
    tabs_env: Option<TabsEnvironmentPlan>,
}

#[derive(Debug, PartialEq, Eq)]
struct TabsEnvironmentPlan {
    data_dir: PathBuf,
    browser_args: String,
    extensions_enabled: bool,
}

fn environment_plan(data_dir: &Path, config: &Config, extensions_enabled: bool) -> EnvironmentPlan {
    if config.engine == EngineKind::Feather {
        // In `--engine feather` mode, content tabs run in Feather's own
        // sandboxed Rust engine and `feather-cdp` owns `remote_debugging_port`.
        // The toolbar WebView2 stays strictly isolated without CDP or extensions.
        return EnvironmentPlan {
            ui_data_dir: data_dir.join("ui-profile"),
            ui_browser_args: String::from(BASE_BROWSER_ARGS),
            ui_extensions_enabled: false,
            tabs_env: None,
        };
    }

    let mut tab_args = String::from(BASE_BROWSER_ARGS);
    if config.process_per_site {
        tab_args.push_str(" --process-per-site");
    }
    if config.remote_debugging_port != 0 {
        tab_args.push_str(&format!(
            " --remote-debugging-port={}",
            config.remote_debugging_port
        ));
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

fn run_headless(
    data_dir: &Path,
    config: &Config,
    cli: &CliArgs,
    cdp_port: Option<u16>,
) -> Result<(), Box<dyn std::error::Error>> {
    if config.engine != EngineKind::Feather {
        return Err("--headless mode requires --engine feather".into());
    }

    let worker_exe = feather_tab::discover_worker_exe(cli.worker_exe.as_deref())?;
    let extra_blocklist = std::fs::read_to_string(data_dir.join("blocklist.txt")).ok();
    let profile = FeatherProfile::open(
        data_dir.join("feather-profile"),
        worker_exe,
        config.block_trackers,
        BUILTIN_BLOCKLIST,
        extra_blocklist.as_deref(),
    )?;

    let initial_urls: Vec<String> = cli
        .urls
        .iter()
        .filter_map(|arg| input::resolve(arg, &config.search_url))
        .collect();
    let deadline = cli
        .close_after_ms
        .map(|ms| Instant::now() + Duration::from_millis(ms));

    if let Some(port) = cdp_port {
        let server_config = CdpServerConfig {
            port,
            allowed_origins: cli.remote_allow_origins.clone(),
            ..CdpServerConfig::default()
        };
        let cdp =
            FeatherCdpServer::start_headless(Arc::clone(&profile), server_config, &initial_urls)?;
        println!("DevTools listening on {}", cdp.ws_browser_url());
        println!("HTTP discovery at {}/json/version", cdp.http_url());
        let _ = std::io::stdout().flush();

        while !cdp.is_closed() {
            if let Some(limit) = deadline
                && Instant::now() >= limit
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        cdp.shutdown();
    } else {
        let tab = FeatherTab::spawn(1, &profile, (1024, 768, 1.0), Arc::new(NoopObserver))?;
        let url = initial_urls.first().map_or("about:blank", String::as_str);
        let _ = tab.handle().navigate_sync(url, 1024, 768, 1.0)?;
        if let Some(limit) = deadline {
            while Instant::now() < limit {
                std::thread::sleep(Duration::from_millis(25));
            }
        }
        drop(tab);
    }

    profile.save();
    Ok(())
}

pub(crate) fn main() -> Result<(), Box<dyn std::error::Error>> {
    let cli = match parse_cli_args(std::env::args().skip(1)) {
        Ok(cli) => cli,
        Err(error) => {
            eprintln!("feather: {error}");
            std::process::exit(2);
        }
    };

    let data_dir = config::data_dir_for(cli.engine);
    if let Some(eng) = cli.engine {
        config::migrate_legacy_config_if_needed(&data_dir, eng);
    }
    std::fs::create_dir_all(&data_dir)?;
    let mut config = config::load_config(&data_dir);
    if let Some(engine) = cli.engine {
        config.engine = engine;
    }
    if let Some(native_ui) = cli.native_ui {
        config.native_ui = native_ui;
    }
    let use_native_ui = config.native_ui;
    if let Some(port) = cli.remote_debugging_port {
        config.remote_debugging_port = port;
    }
    // Single-instance forwarding for normal interactive launches (never intercepts
    // headless, CDP, or automated `--control-port` sessions).
    let allow_single_instance = !cli.headless
        && cli.remote_debugging_port.is_none()
        && cli.control_port.is_none()
        && cli.close_after_ms.is_none();
    if allow_single_instance && single_instance::try_forward_to_existing(&data_dir, &cli.urls) {
        return Ok(());
    }
    // In `--engine feather` mode, an explicit `--remote-debugging-port 0` on the
    // CLI selects an OS-assigned ephemeral port, while omitting the flag uses
    // `config.remote_debugging_port` (where 0 keeps CDP disabled).
    let feather_cdp_port = cli
        .remote_debugging_port
        .or_else(|| (config.remote_debugging_port != 0).then_some(config.remote_debugging_port));

    if cli.headless {
        return run_headless(&data_dir, &config, &cli, feather_cdp_port);
    }

    native::blocker_load(BUILTIN_BLOCKLIST);
    let extra_blocklist = std::fs::read_to_string(data_dir.join("blocklist.txt")).ok();
    if let Some(extra) = extra_blocklist.as_deref() {
        native::blocker_load(extra);
    }

    let feather_profile = if config.engine == EngineKind::Feather {
        let worker_exe = feather_tab::discover_worker_exe(cli.worker_exe.as_deref())?;
        Some(FeatherProfile::open(
            data_dir.join("feather-profile"),
            worker_exe,
            config.block_trackers,
            BUILTIN_BLOCKLIST,
            extra_blocklist.as_deref(),
        )?)
    } else {
        None
    };

    let event_loop = EventLoopBuilder::<Ev>::with_user_event().build();
    let proxy = event_loop.create_proxy();
    // Reopen where the window was closed, unless that spot is no longer on
    // any monitor.
    let monitors: Vec<(i32, i32, u32, u32)> = event_loop
        .available_monitors()
        .map(|monitor| {
            let (at, size) = (monitor.position(), monitor.size());
            (at.x, at.y, size.width, size.height)
        })
        .collect();
    let place = config::load_window(&data_dir).filter(|place| place.reachable(&monitors));
    // Built hidden, put in place, then shown: the window never appears
    // somewhere else first.
    let window = WindowBuilder::new()
        .with_title("Feather")
        .with_inner_size(LogicalSize::new(1280.0, 840.0))
        .with_min_inner_size(LogicalSize::new(480.0, 320.0))
        .with_window_icon(window_icon())
        .with_visible(false)
        .build(&event_loop)?;
    if let Some(place) = place {
        restore_place(&window, &place);
    }
    window.set_visible(true);

    // Extension support is switched on only in WebView2 mode when `<data dir>\extensions` exists.
    let extensions = if config.engine == EngineKind::WebView2 {
        Extensions::open(&data_dir)
    } else {
        None
    };
    let size = window.inner_size();
    let (ui, env, ui_ready) = if use_native_ui {
        // Feather Lite: zero WebView2 runtime initialized, zero `msedgewebview2.exe` processes.
        let native_bar = NativeToolbar::create(&window, size.width, size.height, proxy.clone())?;
        (UiChrome::Native(native_bar), None, true)
    } else {
        // Normal WebView2 browsing shares one environment between the toolbar and
        // every tab (zero extra process overhead). When remote debugging is on or
        // when `--engine feather` is active, the toolbar is isolated in `ui-profile`
        // without `--remote-debugging-port` or extensions so CDP clients can never
        // inspect or script Feather's UI.
        let env_plan = environment_plan(&data_dir, &config, extensions.is_some());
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
            // The toolbar gets a profile of its own. Extensions are installed in
            // the tabs' profile and can only reach pages of that profile, so they
            // can neither see nor script the browser's interface.
            .with_profile_name(UI_PROFILE)
            .with_browser_extensions_enabled(env_plan.ui_extensions_enabled)
            .with_browser_accelerator_keys(false)
            .with_devtools(false)
            .with_focused(true)
            .build_as_child(&window)?;
        view::watch_keys(&webview_ui.controller(), &proxy, true)?;

        let env = if config.engine == EngineKind::WebView2 {
            Some(match env_plan.tabs_env {
                Some(tabs_env) => view::create_environment(
                    &tabs_env.data_dir,
                    &tabs_env.browser_args,
                    tabs_env.extensions_enabled,
                )?,
                None => webview_ui.environment(),
            })
        } else {
            None
        };
        (UiChrome::WebView(Box::new(webview_ui)), env, false)
    };

    if let Some(control_port) = cli.control_port
        && control_port != 0
    {
        let addr = control::start_control_server(control_port, proxy.clone())?;
        println!("Control API listening on http://{addr}");
        let _ = std::io::stdout().flush();
    }

    let feather_runtime = if let Some(profile) = feather_profile {
        let chrome = ((CHROME_HEIGHT * window.scale_factor()).round() as u32).min(size.height);
        let surface = SurfaceHost::create(
            &window,
            0,
            chrome as i32,
            size.width.max(1),
            size.height.saturating_sub(chrome).max(1),
            false,
            proxy.clone(),
        )?;
        let cdp_registry = WindowedTargetRegistry::new();
        let cdp = if let Some(port) = feather_cdp_port {
            let server_config = CdpServerConfig {
                port,
                allowed_origins: cli.remote_allow_origins.clone(),
                ..CdpServerConfig::default()
            };
            let server = FeatherCdpServer::start_windowed(
                Arc::clone(&profile),
                server_config,
                proxy.clone(),
                Arc::clone(&cdp_registry),
            )?;
            println!("DevTools listening on {}", server.ws_browser_url());
            println!("HTTP discovery at {}/json/version", server.http_url());
            let _ = std::io::stdout().flush();
            Some(server)
        } else {
            None
        };
        Some(FeatherRuntime {
            surface,
            profile,
            cdp_registry,
            cdp,
            last_viewport: (0, 0, 1.0),
            next_anim_tick: Instant::now() + FEATHER_ANIM_TICK,
        })
    } else {
        None
    };

    let blocker = BlockerShared {
        enabled: Rc::new(Cell::new(config.block_trackers)),
        total: Rc::new(Cell::new(0)),
    };
    let session = if config.restore_session {
        config::load_session(&data_dir)
    } else {
        Session::default()
    };
    let close_deadline = cli
        .close_after_ms
        .map(|ms| Instant::now() + Duration::from_millis(ms));

    let bookmarks = config::load_bookmarks(&data_dir);
    let history = config::load_history(&data_dir);
    let single_instance_guard = if allow_single_instance {
        SingleInstanceGuard::register(&data_dir, &window, proxy.clone())
    } else {
        None
    };

    let active_engine = config.engine;
    let app = Rc::new_cyclic(|this| {
        RefCell::new(App {
            tabs: Vec::new(),
            feather: feather_runtime,
            ui,
            window,
            env,
            proxy,
            this: this.clone(),
            config,
            active_engine,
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
            find_open: false,
            find_query: String::new(),
            find_index: 0,
            find_current: 0,
            find_total: 0,
            status_msg: String::new(),
            status_expires: None,
            _single_instance: single_instance_guard,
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
            app.new_tab(None);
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
                if !app.minimized
                    && !app.settings_open
                    && let Some(feather) = &mut app.feather
                    && now >= feather.next_anim_tick
                {
                    feather.next_anim_tick = now + FEATHER_ANIM_TICK;
                    if let Some(TabBackend::Feather(ftab)) =
                        app.tabs.get(app.active).and_then(|t| t.view.as_ref())
                        && ftab.latest_frame().is_some()
                    {
                        ftab.tick();
                    }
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
                app.save_session();
                app.save_place();
                if app.history_dirty {
                    app.history_dirty = false;
                    config::save_history(&app.data_dir, &app.history);
                }
                if let Some(feather) = &mut app.feather
                    && let Some(cdp) = feather.cdp.take()
                {
                    cdp.shutdown();
                }
                app.tabs.clear(); // releases every renderer / sandboxed worker
                if let Some(feather) = &app.feather {
                    feather.profile.save();
                }
            }
            *control_flow = ControlFlow::Exit;
        } else {
            let mut wait_until = app.next_tick;
            if let Some(deadline) = app.close_deadline {
                wait_until = wait_until.min(deadline);
            }
            if !app.minimized
                && !app.settings_open
                && let Some(feather) = &app.feather
                && matches!(
                    app.tabs.get(app.active).and_then(|t| t.view.as_ref()),
                    Some(TabBackend::Feather(_))
                )
            {
                wait_until = wait_until.min(feather.next_anim_tick);
            }
            *control_flow = ControlFlow::WaitUntil(wait_until);
        }
    });
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader, Read};
    use std::net::{SocketAddr, TcpListener, TcpStream};
    use std::sync::atomic::{AtomicBool, Ordering};

    use feather_cdp::JsonValue;
    use feather_cdp::ws::{
        DEFAULT_MAX_FRAME_BYTES, DEFAULT_MAX_MESSAGE_BYTES, Opcode, WsMessage, read_message,
        write_frame,
    };

    use super::*;

    #[test]
    fn normal_mode_reuses_single_environment() {
        let data_dir = Path::new("C:\\FeatherData");
        let config = Config {
            engine: EngineKind::WebView2,
            remote_debugging_port: 0,
            process_per_site: false,
            ..Config::default()
        };
        let plan = environment_plan(data_dir, &config, true);
        assert_eq!(plan.ui_data_dir, data_dir.join("profile"));
        assert_eq!(plan.ui_browser_args, BASE_BROWSER_ARGS);
        assert!(plan.ui_extensions_enabled);
        assert_eq!(plan.tabs_env, None);

        let config_pps = Config {
            engine: EngineKind::WebView2,
            remote_debugging_port: 0,
            process_per_site: true,
            ..Config::default()
        };
        let plan_pps = environment_plan(data_dir, &config_pps, false);
        assert_eq!(plan_pps.ui_data_dir, data_dir.join("profile"));
        assert_eq!(
            plan_pps.ui_browser_args,
            format!("{BASE_BROWSER_ARGS} --process-per-site")
        );
        assert!(!plan_pps.ui_extensions_enabled);
        assert_eq!(plan_pps.tabs_env, None);
    }

    #[test]
    fn cdp_mode_isolates_toolbar_environment() {
        let data_dir = Path::new("C:\\FeatherData");
        let config = Config {
            engine: EngineKind::WebView2,
            remote_debugging_port: 9811,
            process_per_site: true,
            ..Config::default()
        };
        let plan = environment_plan(data_dir, &config, true);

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
                    "{BASE_BROWSER_ARGS} --process-per-site --remote-debugging-port=9811"
                ),
                extensions_enabled: true,
            })
        );
    }

    #[test]
    fn feather_mode_never_passes_cdp_to_toolbar_webview() {
        let data_dir = Path::new("C:\\FeatherData");
        let feather_default = Config {
            engine: EngineKind::Feather,
            ..Config::default()
        };
        let default_plan = environment_plan(data_dir, &feather_default, true);
        assert_eq!(default_plan.ui_data_dir, data_dir.join("ui-profile"));
        assert!(!default_plan.ui_extensions_enabled);
        assert_eq!(default_plan.tabs_env, None);

        let config = Config {
            engine: EngineKind::Feather,
            remote_debugging_port: 9222,
            process_per_site: true,
            ..Config::default()
        };
        let plan = environment_plan(data_dir, &config, true);

        assert_eq!(plan.ui_data_dir, data_dir.join("ui-profile"));
        assert_eq!(plan.ui_browser_args, BASE_BROWSER_ARGS);
        assert!(!plan.ui_browser_args.contains("--remote-debugging-port"));
        assert!(!plan.ui_extensions_enabled);
        assert_eq!(plan.tabs_env, None);
    }

    #[test]
    fn cli_flag_parsing_supports_engine_cdp_worker_headless_and_urls() {
        let args = parse_cli_args([
            "--engine",
            "feather",
            "--remote-debugging-port=9333",
            "--worker-exe",
            "C:\\bin\\feather-viewer.exe",
            "--headless",
            "--close-after-ms=500",
            "--remote-allow-origins=http://localhost:3000,*",
            "example.com",
            "https://rust-lang.org",
        ])
        .expect("parse valid flags");

        assert_eq!(args.engine, Some(EngineKind::Feather));
        assert_eq!(args.remote_debugging_port, Some(9333));
        assert_eq!(
            args.worker_exe,
            Some(PathBuf::from("C:\\bin\\feather-viewer.exe"))
        );
        assert!(args.headless);
        assert_eq!(args.close_after_ms, Some(500));
        assert_eq!(
            args.remote_allow_origins,
            vec!["http://localhost:3000".to_owned(), "*".to_owned()]
        );
        assert_eq!(
            args.urls,
            vec!["example.com".to_owned(), "https://rust-lang.org".to_owned()]
        );

        let wv2 = parse_cli_args([
            "--engine=webview2",
            "--remote-debugging-port",
            "0",
            "--worker-exe=C:\\w.exe",
            "--close-after-ms",
            "300",
        ])
        .expect("parse webview2 flags");
        assert_eq!(wv2.engine, Some(EngineKind::WebView2));
        assert_eq!(wv2.remote_debugging_port, Some(0));
        assert_eq!(wv2.worker_exe, Some(PathBuf::from("C:\\w.exe")));
        assert_eq!(wv2.close_after_ms, Some(300));
        assert!(!wv2.headless);

        assert!(parse_cli_args(["--engine=gecko"]).is_err());
        assert!(parse_cli_args(["--remote-debugging-port=abc"]).is_err());
        assert!(parse_cli_args(["--worker-exe="]).is_err());
        assert!(parse_cli_args(["--unknown-flag"]).is_err());
    }

    #[test]
    fn downloadable_filename_matches_binary_and_archive_urls_only() {
        assert_eq!(
            downloadable_filename("https://example.com/releases/FeatherLite-win64.zip?dl=1"),
            Some("FeatherLite-win64.zip".to_owned())
        );
        assert_eq!(
            downloadable_filename("https://example.com/docs/manual.PDF#page=2"),
            Some("manual.PDF".to_owned())
        );
        assert_eq!(
            downloadable_filename("https://example.com/index.html"),
            None
        );
        assert_eq!(downloadable_filename("https://example.com/logo.png"), None);
        assert_eq!(downloadable_filename("https://example.com/"), None);
    }

    struct WsTestClient {
        reader: BufReader<TcpStream>,
        writer: TcpStream,
        next_id: i64,
        queued_events: Vec<JsonValue>,
    }

    impl WsTestClient {
        fn connect(addr: SocketAddr, path: &str) -> Self {
            let mut stream = TcpStream::connect(addr).expect("connect CDP WS");
            stream
                .set_read_timeout(Some(Duration::from_secs(15)))
                .expect("read timeout");
            let req = format!(
                "GET {path} HTTP/1.1\r\nHost: {addr}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n"
            );
            stream.write_all(req.as_bytes()).expect("write handshake");
            stream.flush().expect("flush handshake");

            let writer = stream.try_clone().expect("clone stream");
            let mut reader = BufReader::new(stream);
            let mut status = String::new();
            reader.read_line(&mut status).expect("read status");
            assert!(status.contains("101"), "expected 101, got {status}");
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).expect("read header");
                if line == "\r\n" || line == "\n" || line.is_empty() {
                    break;
                }
            }
            Self {
                reader,
                writer,
                next_id: 1,
                queued_events: Vec::new(),
            }
        }

        fn send_cmd(
            &mut self,
            method: &str,
            params: JsonValue,
            session_id: Option<&str>,
        ) -> JsonValue {
            let id = self.next_id;
            self.next_id += 1;
            let mut req = JsonValue::obj([
                ("id", JsonValue::from(id)),
                ("method", JsonValue::from(method)),
                ("params", params),
            ]);
            if let Some(sid) = session_id {
                req.set("sessionId", JsonValue::from(sid));
            }
            let payload = req.to_json_string();
            write_frame(
                &mut self.writer,
                Opcode::Text,
                true,
                payload.as_bytes(),
                Some([0x12, 0x34, 0x56, 0x78]),
            )
            .expect("write WS text frame");
            self.writer.flush().expect("flush WS");

            loop {
                let msg = read_message(
                    &mut self.reader,
                    false,
                    DEFAULT_MAX_FRAME_BYTES,
                    DEFAULT_MAX_MESSAGE_BYTES,
                    None,
                    |_| Ok(()),
                )
                .expect("read WS message");
                let WsMessage::Text(text) = msg else {
                    continue;
                };
                let parsed = JsonValue::parse(&text).expect("parse CDP JSON");
                if parsed.get("id").and_then(JsonValue::as_i64) == Some(id) {
                    return parsed;
                }
                self.queued_events.push(parsed);
            }
        }

        fn wait_event(&mut self, method: &str) -> JsonValue {
            if let Some(pos) = self
                .queued_events
                .iter()
                .position(|ev| ev.get("method").and_then(JsonValue::as_str) == Some(method))
            {
                return self.queued_events.remove(pos);
            }
            loop {
                let msg = read_message(
                    &mut self.reader,
                    false,
                    DEFAULT_MAX_FRAME_BYTES,
                    DEFAULT_MAX_MESSAGE_BYTES,
                    None,
                    |_| Ok(()),
                )
                .expect("read WS event");
                let WsMessage::Text(text) = msg else {
                    continue;
                };
                let parsed = JsonValue::parse(&text).expect("parse CDP event JSON");
                if parsed.get("method").and_then(JsonValue::as_str) == Some(method) {
                    return parsed;
                }
                self.queued_events.push(parsed);
            }
        }
    }

    fn http_get_json(addr: SocketAddr, path: &str) -> JsonValue {
        let mut stream = TcpStream::connect(addr).expect("connect CDP HTTP");
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .expect("http timeout");
        let req = format!("GET {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n");
        stream.write_all(req.as_bytes()).expect("write HTTP GET");
        let mut raw = Vec::new();
        stream.read_to_end(&mut raw).expect("read HTTP reply");
        let text = String::from_utf8(raw).expect("UTF-8 HTTP reply");
        let (head, body) = text.split_once("\r\n\r\n").expect("HTTP separator");
        assert!(head.starts_with("HTTP/1.1 200 "), "unexpected head: {head}");
        JsonValue::parse(body).expect("parse HTTP JSON")
    }

    #[test]
    fn headless_feather_cdp_playwright_handshake_dom_screenshot_and_clean_exit() {
        let worker_exe = feather_tab::discover_worker_exe(None).expect("locate feather-viewer.exe");

        // Loopback test HTTP server.
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind HTTP test server");
        let site_addr = listener.local_addr().expect("site addr");
        let stop = Arc::new(AtomicBool::new(false));
        let stop_srv = Arc::clone(&stop);
        let srv_thread = std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                if stop_srv.load(Ordering::Acquire) {
                    break;
                }
                let mut stream = stream;
                let mut buf = [0u8; 2048];
                let _ = stream.read(&mut buf);
                let html = r#"<!doctype html>
<html>
<head><title>Headless CDP Test</title>
<style>
  html, body { margin: 0; padding: 0; background: #224488; }
  #btn { display: block; width: 160px; height: 48px; margin: 0; padding: 0; border: 0; background: #eeaa22; }
  #inp { display: block; width: 160px; height: 28px; margin: 0; }
</style>
</head>
<body>
  <button id="btn">Tap</button>
  <input id="inp" type="text">
  <h1 id="heading">Hello Feather CDP</h1>
  <p class="item">one</p>
  <p class="item">two</p>
  <script>
    window.__clicks = 0;
    document.getElementById('btn').addEventListener('click', function() { window.__clicks++; });
  </script>
</body>
</html>"#;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nCache-Control: no-store\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    html.len(),
                    html
                );
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.flush();
            }
        });

        let profile_dir =
            std::env::temp_dir().join(format!("feather-headless-cdp-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&profile_dir);
        let profile = FeatherProfile::open(
            profile_dir.clone(),
            worker_exe,
            true,
            BUILTIN_BLOCKLIST,
            None,
        )
        .expect("open headless profile");

        let cdp = FeatherCdpServer::start_headless(
            Arc::clone(&profile),
            CdpServerConfig::with_port(0),
            &[],
        )
        .expect("start headless FeatherCdpServer");
        let addr = cdp.addr();

        // 1. HTTP discovery (`/json/version` and `/json/list` with zero toolbar exposure).
        let ver = http_get_json(addr, "/json/version");
        let ws_url = ver
            .get("webSocketDebuggerUrl")
            .and_then(JsonValue::as_str)
            .expect("webSocketDebuggerUrl");
        let ws_path = ws_url
            .split_once(&addr.to_string())
            .map(|(_, p)| p)
            .expect("ws path");
        let list = http_get_json(addr, "/json/list");
        let targets = list.as_array().expect("targets array");
        assert_eq!(targets.len(), 1);
        assert_eq!(
            targets[0].get("type").and_then(JsonValue::as_str),
            Some("page")
        );

        // 2. Playwright handshake over Browser WebSocket.
        let mut ws = WsTestClient::connect(addr, ws_path);
        let bv = ws.send_cmd("Browser.getVersion", JsonValue::empty_object(), None);
        assert!(bv.get("error").is_none());
        let ctxs = ws.send_cmd("Target.getBrowserContexts", JsonValue::empty_object(), None);
        assert!(ctxs.get("error").is_none());

        let disc = ws.send_cmd(
            "Target.setDiscoverTargets",
            JsonValue::obj([("discover", JsonValue::Bool(true))]),
            None,
        );
        assert!(disc.get("error").is_none());
        let _created = ws.wait_event("Target.targetCreated");

        let auto = ws.send_cmd(
            "Target.setAutoAttach",
            JsonValue::obj([
                ("autoAttach", JsonValue::Bool(true)),
                ("waitForDebuggerOnStart", JsonValue::Bool(false)),
                ("flatten", JsonValue::Bool(true)),
            ]),
            None,
        );
        assert!(auto.get("error").is_none());
        let attached = ws.wait_event("Target.attachedToTarget");
        let session_id = attached
            .get("params")
            .and_then(|p| p.get("sessionId"))
            .and_then(JsonValue::as_str)
            .expect("sessionId")
            .to_owned();

        // Enable Page + Runtime + DOM + runIfWaitingForDebugger.
        for method in [
            "Page.enable",
            "Runtime.enable",
            "Runtime.runIfWaitingForDebugger",
            "DOM.enable",
        ] {
            let r = ws.send_cmd(method, JsonValue::empty_object(), Some(&session_id));
            assert!(r.get("error").is_none(), "{method} failed: {r:?}");
        }
        let _ctx_created = ws.wait_event("Runtime.executionContextCreated");

        // 3. Page.navigate -> local HTTP page.
        let page_url = format!("http://{site_addr}/");
        let nav = ws.send_cmd(
            "Page.navigate",
            JsonValue::obj([("url", JsonValue::from(page_url.as_str()))]),
            Some(&session_id),
        );
        assert!(nav.get("error").is_none(), "navigate failed: {nav:?}");
        let _loaded = ws.wait_event("Page.loadEventFired");

        // 4. Page.getFrameTree & Page.getNavigationHistory.
        let ft = ws.send_cmd(
            "Page.getFrameTree",
            JsonValue::empty_object(),
            Some(&session_id),
        );
        assert_eq!(
            ft.get("result")
                .and_then(|r| r.get("frameTree"))
                .and_then(|f| f.get("frame"))
                .and_then(|f| f.get("url"))
                .and_then(JsonValue::as_str),
            Some(page_url.as_str())
        );
        let hist = ws.send_cmd(
            "Page.getNavigationHistory",
            JsonValue::empty_object(),
            Some(&session_id),
        );
        assert!(hist.get("error").is_none());

        // 5. Runtime.evaluate.
        let eval = ws.send_cmd(
            "Runtime.evaluate",
            JsonValue::obj([("expression", JsonValue::from("document.title"))]),
            Some(&session_id),
        );
        assert_eq!(
            eval.get("result")
                .and_then(|r| r.get("result"))
                .and_then(|r| r.get("value"))
                .and_then(JsonValue::as_str),
            Some("Headless CDP Test")
        );

        // 6. DOM.getDocument, DOM.querySelector, DOM.querySelectorAll, DOM.getOuterHTML, DOM.getBoxModel.
        let doc = ws.send_cmd(
            "DOM.getDocument",
            JsonValue::obj([("depth", JsonValue::from(4_i64))]),
            Some(&session_id),
        );
        assert!(doc.get("error").is_none(), "DOM.getDocument: {doc:?}");
        let q = ws.send_cmd(
            "DOM.querySelector",
            JsonValue::obj([("selector", JsonValue::from("#heading"))]),
            Some(&session_id),
        );
        let h1_id = q
            .get("result")
            .and_then(|r| r.get("nodeId"))
            .and_then(JsonValue::as_i64)
            .expect("heading nodeId");
        assert!(h1_id > 0);

        let outer = ws.send_cmd(
            "DOM.getOuterHTML",
            JsonValue::obj([("nodeId", JsonValue::from(h1_id))]),
            Some(&session_id),
        );
        assert!(
            outer
                .get("result")
                .and_then(|r| r.get("outerHTML"))
                .and_then(JsonValue::as_str)
                .is_some_and(|s| s.contains("Hello Feather CDP"))
        );

        let q_all = ws.send_cmd(
            "DOM.querySelectorAll",
            JsonValue::obj([("selector", JsonValue::from(".item"))]),
            Some(&session_id),
        );
        let item_ids = q_all
            .get("result")
            .and_then(|r| r.get("nodeIds"))
            .and_then(JsonValue::as_array)
            .expect("item nodeIds");
        assert_eq!(item_ids.len(), 2);

        let q_btn = ws.send_cmd(
            "DOM.querySelector",
            JsonValue::obj([("selector", JsonValue::from("#btn"))]),
            Some(&session_id),
        );
        let btn_id = q_btn
            .get("result")
            .and_then(|r| r.get("nodeId"))
            .and_then(JsonValue::as_i64)
            .expect("btn nodeId");
        let box_model = ws.send_cmd(
            "DOM.getBoxModel",
            JsonValue::obj([("nodeId", JsonValue::from(btn_id))]),
            Some(&session_id),
        );
        assert!(
            box_model.get("error").is_none(),
            "DOM.getBoxModel failed: {box_model:?}"
        );

        // 7. Input.dispatchMouseEvent clicks #btn, Input.dispatchKeyEvent types into #inp.
        for ty in ["mouseMoved", "mousePressed", "mouseReleased"] {
            let click = ws.send_cmd(
                "Input.dispatchMouseEvent",
                JsonValue::obj([
                    ("type", JsonValue::from(ty)),
                    ("x", JsonValue::from(24.0)),
                    ("y", JsonValue::from(24.0)),
                    ("button", JsonValue::from("left")),
                ]),
                Some(&session_id),
            );
            assert!(click.get("error").is_none(), "{ty} failed: {click:?}");
        }
        let clicks = ws.send_cmd(
            "Runtime.evaluate",
            JsonValue::obj([("expression", JsonValue::from("window.__clicks"))]),
            Some(&session_id),
        );
        assert_eq!(
            clicks
                .get("result")
                .and_then(|r| r.get("result"))
                .and_then(|r| r.get("value"))
                .and_then(JsonValue::as_i64),
            Some(1)
        );

        let _ = ws.send_cmd(
            "Runtime.evaluate",
            JsonValue::obj([(
                "expression",
                JsonValue::from("document.getElementById('inp').focus()"),
            )]),
            Some(&session_id),
        );
        let key_ev = ws.send_cmd(
            "Input.dispatchKeyEvent",
            JsonValue::obj([
                ("type", JsonValue::from("keyDown")),
                ("key", JsonValue::from("a")),
                ("text", JsonValue::from("hi")),
            ]),
            Some(&session_id),
        );
        assert!(
            key_ev.get("error").is_none(),
            "dispatchKeyEvent: {key_ev:?}"
        );
        let typed = ws.send_cmd(
            "Runtime.evaluate",
            JsonValue::obj([(
                "expression",
                JsonValue::from("document.getElementById('inp').value"),
            )]),
            Some(&session_id),
        );
        assert_eq!(
            typed
                .get("result")
                .and_then(|r| r.get("result"))
                .and_then(|r| r.get("value"))
                .and_then(JsonValue::as_str),
            Some("hi")
        );

        // 8. Page.reload and Target.createTarget / closeTarget.
        let rel = ws.send_cmd("Page.reload", JsonValue::empty_object(), Some(&session_id));
        assert!(rel.get("error").is_none(), "Page.reload failed: {rel:?}");
        let _reloaded = ws.wait_event("Page.loadEventFired");

        let created_tab = ws.send_cmd(
            "Target.createTarget",
            JsonValue::obj([("url", JsonValue::from("about:blank"))]),
            None,
        );
        assert!(
            created_tab.get("error").is_none(),
            "Target.createTarget failed: {created_tab:?}"
        );
        let new_tid = created_tab
            .get("result")
            .and_then(|r| r.get("targetId"))
            .and_then(JsonValue::as_str)
            .expect("new targetId")
            .to_owned();
        let closed_tab = ws.send_cmd(
            "Target.closeTarget",
            JsonValue::obj([("targetId", JsonValue::from(new_tid.as_str()))]),
            None,
        );
        assert_eq!(
            closed_tab
                .get("result")
                .and_then(|r| r.get("success"))
                .and_then(JsonValue::as_bool),
            Some(true)
        );

        // 9. Page.captureScreenshot returns valid PNG.
        let shot = ws.send_cmd(
            "Page.captureScreenshot",
            JsonValue::obj([("format", JsonValue::from("png"))]),
            Some(&session_id),
        );
        assert!(shot.get("error").is_none(), "screenshot failed: {shot:?}");
        let b64 = shot
            .get("result")
            .and_then(|r| r.get("data"))
            .and_then(JsonValue::as_str)
            .expect("base64 png");
        assert!(b64.starts_with("iVBORw0KGgo"), "expected PNG base64 header");

        // 10. Emulation.setDeviceMetricsOverride.
        let emu = ws.send_cmd(
            "Emulation.setDeviceMetricsOverride",
            JsonValue::obj([
                ("width", JsonValue::from(640_i64)),
                ("height", JsonValue::from(480_i64)),
                ("deviceScaleFactor", JsonValue::from(1.0)),
                ("mobile", JsonValue::Bool(false)),
            ]),
            Some(&session_id),
        );
        assert!(emu.get("error").is_none(), "emulation failed: {emu:?}");

        // 11. Browser.close marks closed cleanly.
        let close = ws.send_cmd("Browser.close", JsonValue::empty_object(), None);
        assert!(close.get("error").is_none());
        assert!(cdp.is_closed());

        drop(ws);
        cdp.shutdown();
        let _ = std::fs::remove_dir_all(&profile_dir);

        stop.store(true, Ordering::Release);
        let _ = TcpStream::connect(site_addr);
        let _ = srv_thread.join();
    }
}
