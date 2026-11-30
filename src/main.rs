//! Feather: a small tabbed browser built to stay small.
//!
//! The Rust shell owns the window, the tab strip and the memory policy; pages
//! are rendered by the WebView2 runtime that ships with Windows; the C++
//! module in `native/` does process-tree memory accounting and request
//! blocking.
//!
//! Memory is kept down by never holding more engine than is on screen:
//! * an empty tab has no renderer at all (the start page lives in the UI view),
//! * a background tab is put in low-memory mode at once and frozen soon after,
//! * a tab left alone long enough, or any background tab once the whole
//!   browser passes its budget, is unloaded and only its URL is kept.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod config;
mod extensions;
mod input;
mod native;
mod view;

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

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

use config::{Config, SavedTab, Session, WindowPlace};
use extensions::Extensions;
use view::{BlockerShared, TabView};

/// Height of the tab strip plus toolbar, in logical pixels (see ui/index.html).
const CHROME_HEIGHT: f64 = 80.0;
/// WebView2 profile that holds nothing but the toolbar page.
const UI_PROFILE: &str = "FeatherUI";
/// Base Chromium flags passed to every WebView2 environment.
const BASE_BROWSER_ARGS: &str = "--disable-features=msWebOOUI,msPdfOOUI";
const TICK: Duration = Duration::from_secs(2);
/// How long to wait before asking a tab to freeze again after a refusal.
const SUSPEND_RETRY: Duration = Duration::from_secs(30);
const MAX_CLOSED_TABS: usize = 20;
const MB: u64 = 1024 * 1024;

const UI_HTML: &str = include_str!("../ui/index.html");
const BUILTIN_BLOCKLIST: &str = include_str!("../assets/blocklist.txt");

/// Everything that happens outside the event loop is funnelled through it as
/// one of these, so WebView2 callbacks never touch browser state directly.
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
    /// The page called `window.close()`.
    CloseRequested(u32),
    /// The renderer behind a tab died.
    RendererGone(u32),
    Key(Key),
    /// Open a URL in a new foreground tab.
    OpenTab(String),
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

struct App {
    // Field order matters: webviews must be dropped before the window, and
    // before the environments backing them. `ui` owns its own environment ref
    // (isolated under `ui-profile` when CDP is enabled), while `env` keeps the
    // content tabs' environment alive.
    tabs: Vec<Tab>,
    ui: WebView,
    window: Window,

    env: ICoreWebView2Environment,
    proxy: EventLoopProxy<Ev>,
    this: Weak<RefCell<App>>,
    config: Config,
    data_dir: PathBuf,
    blocker: BlockerShared,
    /// `None` while extension support is off.
    extensions: Option<Rc<Extensions>>,

    active: usize,
    next_id: u32,
    closed: Vec<SavedTab>,
    memory: native::MemStats,
    window_fullscreen: bool,
    minimized: bool,
    ui_ready: bool,
    dirty: bool,
    session_dirty: bool,
    next_tick: Instant,
    budget_cooldown: u32,
    exit: bool,
    closed_down: bool,
}

impl App {
    // ---- layout ------------------------------------------------------------

    fn layout(&self) {
        let size = self.window.inner_size();
        if size.width == 0 || size.height == 0 {
            return; // minimised
        }
        let chrome = ((CHROME_HEIGHT * self.window.scale_factor()).round() as u32).min(size.height);
        let full = rect(0, 0, size.width, size.height);
        let active_view = self.tabs.get(self.active).and_then(|tab| tab.view.as_ref());

        match active_view {
            Some(view) if self.window_fullscreen => {
                let _ = self.ui.set_visible(false);
                let _ = view.webview.set_bounds(full);
            }
            Some(view) => {
                let _ = self.ui.set_visible(true);
                let _ = self.ui.set_bounds(rect(0, 0, size.width, chrome));
                let _ = view
                    .webview
                    .set_bounds(rect(0, chrome, size.width, size.height - chrome));
            }
            None => {
                // Nothing loaded: the UI page fills the window with the start page.
                let _ = self.ui.set_visible(true);
                let _ = self.ui.set_bounds(full);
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

    fn tab_mut(&mut self, id: u32) -> Option<&mut Tab> {
        self.tabs.iter_mut().find(|tab| tab.id == id)
    }

    fn create_view(&self, id: u32, url: Option<&str>, visible: bool) -> Option<TabView> {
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
            &self.env,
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
        let view = self.create_view(id, None, false)?;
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
        let now = Instant::now();
        if index != self.active {
            self.hide(self.active, now);
        }
        self.active = index;

        if self.tabs[index].view.is_none() && !self.tabs[index].url.is_empty() {
            let url = self.tabs[index].url.clone();
            self.tabs[index].view = self.create_view(self.tabs[index].id, Some(&url), true);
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
        self.set_fullscreen(fullscreen);
        self.layout();
        match self.tabs[index].view.as_ref() {
            Some(view) => {
                let _ = view.webview.set_visible(true);
                let _ = view.webview.focus();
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
        let Some(tab) = self.tabs.get_mut(index) else {
            return;
        };
        tab.last_active = now;
        tab.hidden_since = Some(now);
        if let Some(view) = tab.view.as_mut() {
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
        let index = self.active;
        let Some(tab) = self.tabs.get_mut(index) else {
            return;
        };
        tab.url = url.clone();
        tab.loading = true;
        match tab.view.as_ref() {
            Some(view) => {
                let _ = view.webview.load_url(&url);
                let _ = view.webview.focus();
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
        let blank = self
            .tabs
            .get(self.active)
            .is_none_or(|tab| tab.view.is_none());
        let _ = self.ui.focus();
        let _ = self.ui.evaluate_script(&format!(
            "window.feather && window.feather.focusAddress({blank})"
        ));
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

    fn sample_memory(&mut self) {
        let ui_pid = view::browser_process_id(&self.ui.webview());
        // When CDP is enabled, tabs live in a separate WebView2 environment
        // with its own browser process tree; include both trees (mem_tree
        // ignores 0 and deduplicates identical roots).
        let tabs_pid = if self.config.remote_debugging_port != 0 {
            self.tabs
                .iter()
                .find_map(|tab| tab.view.as_ref())
                .map(|view| view::browser_process_id(&view.webview.webview()))
                .filter(|&pid| pid != 0)
                .unwrap_or_else(|| view::environment_browser_process_id(&self.env))
        } else {
            0
        };
        if let Some(stats) = native::mem_tree(&[std::process::id(), ui_pid, tabs_pid]) {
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
        let on_screen = if self.minimized {
            usize::MAX
        } else {
            self.active
        };
        let selected = self.active;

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
                continue;
            }
            let view = tab.view.as_mut().expect("checked above");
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

        let before = self.memory.private_working_set;
        self.sample_memory();
        let used = self.memory.private_working_set;

        // Over budget: unload the least recently used tab. A renderer takes
        // several seconds to exit and hand its memory back, so wait for the
        // reading to stop falling before deciding that one more has to go.
        let budget = self.config.memory_budget_mb * MB;
        let still_falling = used < before - before / 50;
        if self.budget_cooldown > 0 {
            self.budget_cooldown -= 1;
        } else if budget > 0
            && used > budget
            && !still_falling
            && let Some(index) = self.unload_candidate()
        {
            self.tabs[index].unload();
            self.budget_cooldown = 2;
        }

        if self.session_dirty {
            self.save_session();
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
                "tab": active.and_then(|tab| tab.view.as_ref()).map_or(0, |view| view.blocked.get()),
                "total": self.blocker.total.get(),
                "domains": native::blocker_count(),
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
        });
        let _ = self.ui.evaluate_script(&format!(
            "window.feather && window.feather.setState({state})"
        ));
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
            "focus_page" => {
                if let Some(view) = self.tabs.get(self.active).and_then(|tab| tab.view.as_ref()) {
                    let _ = view.webview.focus();
                }
            }
            "toggle_blocker" => {
                self.blocker.enabled.set(!self.blocker.enabled.get());
                self.dirty = true;
            }
            "free_memory" => self.unload_background_tabs(),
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
            Key::Back | Key::Forward | Key::Reload | Key::Stop => {
                match self.tabs.get(self.active).map(|tab| tab.view.as_ref()) {
                    Some(Some(view)) => view.command(key),
                    // The page is gone (its renderer crashed): reload brings it back.
                    Some(None) if key == Key::Reload => self.select(self.active),
                    _ => {}
                }
            }
            Key::NextTab | Key::PrevTab => {}
        }
    }

    fn on_event(&mut self, event: Ev) {
        match event {
            Ev::Ui(message) => self.on_ui(&message),
            Ev::Key(key) => self.on_key(key),
            Ev::Wake => self.layout(),
            Ev::OpenTab(url) => {
                let index = self.new_tab(Some(url));
                self.select(index);
            }
            Ev::Title(id, title) => {
                if let Some(tab) = self.tab_mut(id) {
                    tab.title = title;
                    self.update_title();
                    self.dirty = true;
                    self.session_dirty = true;
                }
            }
            Ev::Source(id, url) => {
                if let Some(tab) = self.tab_mut(id) {
                    // A popup starts at about:blank before its real page arrives.
                    if url != "about:blank" || tab.url.is_empty() {
                        tab.url = url;
                    }
                    self.dirty = true;
                    self.session_dirty = true;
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
                if let Some(view) = self.tab_mut(id).and_then(|tab| tab.view.as_mut()) {
                    view.on_suspend_result(ok);
                    self.dirty = true;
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
    /// the privileged toolbar WebView is never exposed on the debugging port.
    tabs_env: Option<TabsEnvironmentPlan>,
}

#[derive(Debug, PartialEq, Eq)]
struct TabsEnvironmentPlan {
    data_dir: PathBuf,
    browser_args: String,
    extensions_enabled: bool,
}

fn environment_plan(data_dir: &Path, config: &Config, extensions_enabled: bool) -> EnvironmentPlan {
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

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let data_dir = config::data_dir();
    std::fs::create_dir_all(&data_dir)?;
    let config = config::load_config(&data_dir);

    native::blocker_load(BUILTIN_BLOCKLIST);
    if let Ok(extra) = std::fs::read_to_string(data_dir.join("blocklist.txt")) {
        native::blocker_load(&extra);
    }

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

    // Extension support is switched on only when `<data dir>\extensions` exists.
    let extensions = Extensions::open(&data_dir);
    // Normal browsing shares one WebView2 environment between the toolbar and
    // every tab (zero extra process overhead). When remote debugging is on,
    // the toolbar is isolated in `ui-profile` without `--remote-debugging-port`
    // or extensions so CDP clients can never inspect or script Feather's UI.
    let env_plan = environment_plan(&data_dir, &config, extensions.is_some());
    let mut context = WebContext::new(Some(env_plan.ui_data_dir));
    let size = window.inner_size();
    let ui_proxy = proxy.clone();
    let ui = WebViewBuilder::new_with_web_context(&mut context)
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
    view::watch_keys(&ui.controller(), &proxy, true)?;
    let env = match env_plan.tabs_env {
        Some(tabs_env) => view::create_environment(
            &tabs_env.data_dir,
            &tabs_env.browser_args,
            tabs_env.extensions_enabled,
        )?,
        None => ui.environment(),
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

    let app = Rc::new_cyclic(|this| {
        RefCell::new(App {
            tabs: Vec::new(),
            ui,
            window,
            env,
            proxy,
            this: this.clone(),
            config,
            data_dir,
            blocker,
            extensions,
            active: usize::MAX,
            next_id: 1,
            closed: Vec::new(),
            memory: native::MemStats::default(),
            window_fullscreen: false,
            minimized: false,
            ui_ready: false,
            dirty: true,
            session_dirty: false,
            next_tick: Instant::now() + TICK,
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
        // Each command-line argument opens in its own tab; the last one is shown.
        let mut from_cli = None;
        for arg in std::env::args().skip(1) {
            if let Some(url) = input::resolve(&arg, &app.config.search_url) {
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
                    match app.tabs.get(app.active).and_then(|tab| tab.view.as_ref()) {
                        Some(view) => {
                            let _ = view.webview.focus();
                        }
                        None => app.focus_address(),
                    }
                }
                WindowEvent::CloseRequested => app.exit = true,
                _ => {}
            },
            Event::MainEventsCleared => {
                if Instant::now() >= app.next_tick {
                    app.next_tick = Instant::now() + TICK;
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
                app.save_session();
                app.save_place();
                app.tabs.clear(); // releases every renderer
            }
            *control_flow = ControlFlow::Exit;
        } else {
            *control_flow = ControlFlow::WaitUntil(app.next_tick);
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
        let plan = environment_plan(data_dir, &config, true);
        assert_eq!(plan.ui_data_dir, data_dir.join("profile"));
        assert_eq!(plan.ui_browser_args, BASE_BROWSER_ARGS);
        assert!(plan.ui_extensions_enabled);
        assert_eq!(plan.tabs_env, None);

        let config_pps = Config {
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
}
