//! One tab's WebView2 instance and the hooks that report what it is doing.
//!
//! Every hook only posts an [`Ev`] to the event loop. The single exception is
//! the request blocker, which has to answer synchronously and therefore only
//! touches its own small shared cells.

use std::cell::{Cell, RefCell};
use std::path::Path;
use std::rc::Rc;
use std::sync::mpsc;

use tao::event_loop::EventLoopProxy;
use tao::window::Window;
use webview2_com::Microsoft::Web::WebView2::Win32::*;
use webview2_com::{
    AcceleratorKeyPressedEventHandler, ContainsFullScreenElementChangedEventHandler,
    CoreWebView2EnvironmentOptions, CreateCoreWebView2EnvironmentCompletedHandler,
    ExecuteScriptCompletedHandler, FaviconChangedEventHandler,
    GetProcessExtendedInfosCompletedHandler, HistoryChangedEventHandler,
    IsDocumentPlayingAudioChangedEventHandler, NavigationStartingEventHandler,
    ProcessFailedEventHandler, SourceChangedEventHandler, TrySuspendCompletedHandler,
    WebResourceRequestedEventHandler, WindowCloseRequestedEventHandler,
};
use windows::Win32::Foundation::{E_POINTER, E_UNEXPECTED};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoTaskMemFree};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, VK_CONTROL, VK_MENU, VK_SHIFT};
use windows::core::{BOOL, HSTRING, Interface, PCWSTR, PWSTR, w};
use wry::{
    MemoryUsageLevel, NewWindowResponse, PageLoadEvent, Rect, WebView, WebViewBuilder,
    WebViewBuilderExtWindows, WebViewExtWindows,
};

use crate::{Ev, Key, native};

type Error = Box<dyn std::error::Error>;

/// Blocker state shared by all tabs.
#[derive(Clone)]
pub struct BlockerShared {
    pub enabled: Rc<Cell<bool>>,
    pub total: Rc<Cell<u64>>,
}

/// Lifecycle of a tab's WebView2 memory controls.
///
/// WebView2 advises against combining `MemoryUsageLevel::Low` with
/// `TrySuspend`/`Resume` (`ICoreWebView2_19::SetMemoryUsageTargetLevel`).
/// This state machine keeps them strictly mutually exclusive:
/// - `Active`: visible tab; `MemoryUsageLevel::Normal`, not suspended.
/// - `LowMemory`: hidden tab; `MemoryUsageLevel::Low`, not suspended.
/// - `Suspending`: hidden tab restored to `Normal` with `TrySuspend` in flight.
/// - `Waking`: tab brought back while `TrySuspend` is still in flight; stays at
///   `Normal` and calls `Resume` if `TrySuspend` reports success.
/// - `Suspended`: hidden tab frozen via `TrySuspend`; never in `Low`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemoryState {
    Active,
    LowMemory,
    Suspending,
    Waking,
    Suspended,
}

/// WebView2 calls required to execute one [`MemoryState`] transition.
///
/// When both `set_level` and `call_try_suspend` are set, `set_level` must be
/// applied first so `TrySuspend` never runs on a `Low`-memory webview.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct MemoryTransition {
    set_level: Option<MemoryUsageLevel>,
    call_try_suspend: bool,
    call_resume: bool,
}

impl MemoryState {
    pub fn is_suspended(self) -> bool {
        self == Self::Suspended
    }

    pub fn can_suspend(self) -> bool {
        self == Self::LowMemory
    }

    fn on_background(&mut self) -> MemoryTransition {
        match *self {
            Self::Active => {
                *self = Self::LowMemory;
                MemoryTransition {
                    set_level: Some(MemoryUsageLevel::Low),
                    ..Default::default()
                }
            }
            Self::Waking => {
                // `TrySuspend` is still in flight at `Normal`; never apply `Low`.
                *self = Self::Suspending;
                MemoryTransition::default()
            }
            Self::LowMemory | Self::Suspending | Self::Suspended => MemoryTransition::default(),
        }
    }

    fn on_wake(&mut self) -> MemoryTransition {
        match *self {
            Self::LowMemory => {
                *self = Self::Active;
                MemoryTransition {
                    set_level: Some(MemoryUsageLevel::Normal),
                    ..Default::default()
                }
            }
            Self::Suspending => {
                // Wait for the in-flight `TrySuspend` callback to know if `Resume` is needed.
                *self = Self::Waking;
                MemoryTransition::default()
            }
            Self::Suspended => {
                *self = Self::Active;
                MemoryTransition {
                    call_resume: true,
                    ..Default::default()
                }
            }
            Self::Active | Self::Waking => MemoryTransition::default(),
        }
    }

    fn begin_suspend(&mut self) -> MemoryTransition {
        match *self {
            Self::LowMemory => {
                *self = Self::Suspending;
                MemoryTransition {
                    set_level: Some(MemoryUsageLevel::Normal),
                    call_try_suspend: true,
                    call_resume: false,
                }
            }
            Self::Active | Self::Suspending | Self::Waking | Self::Suspended => {
                MemoryTransition::default()
            }
        }
    }

    fn on_suspend_result(&mut self, succeeded: bool) -> MemoryTransition {
        match (*self, succeeded) {
            (Self::Suspending, true) => {
                *self = Self::Suspended;
                MemoryTransition::default()
            }
            (Self::Suspending, false) => {
                // Refused while still hidden: return to low-memory trimming.
                *self = Self::LowMemory;
                MemoryTransition {
                    set_level: Some(MemoryUsageLevel::Low),
                    ..Default::default()
                }
            }
            (Self::Waking, true) => {
                // Suspended while the user returned to this tab: resume immediately.
                *self = Self::Active;
                MemoryTransition {
                    call_resume: true,
                    ..Default::default()
                }
            }
            (Self::Waking, false) => {
                *self = Self::Active;
                MemoryTransition::default()
            }
            (Self::Active, true) => MemoryTransition {
                call_resume: true,
                ..Default::default()
            },
            (Self::Active, false) | (Self::LowMemory, _) | (Self::Suspended, _) => {
                MemoryTransition::default()
            }
        }
    }
}

pub struct TabView {
    pub webview: WebView,
    /// Requests blocked on the current page.
    pub blocked: Rc<Cell<u32>>,
    /// Tracks whether WebView2 is active, in low-memory mode, suspending, or frozen.
    memory: MemoryState,
}

/// A string allocated by WebView2, freed when dropped.
pub(crate) struct ComString(pub(crate) PWSTR);

impl ComString {
    fn is_blocklisted(&self) -> bool {
        unsafe { native::blocker_match_url(self.0.0) }
    }

    pub(crate) fn text(&self) -> String {
        if self.0.is_null() {
            return String::new();
        }
        unsafe { self.0.to_string() }.unwrap_or_default()
    }
}

impl Drop for ComString {
    fn drop(&mut self) {
        unsafe { CoTaskMemFree(Some(self.0.0 as *const _)) };
    }
}

fn parse_scroll_pair(raw: &str) -> Option<(i32, i32)> {
    let trimmed = raw.trim();
    if let Ok([x, y]) = serde_json::from_str::<[i32; 2]>(trimmed) {
        return Some((x.max(0), y.max(0)));
    }
    if let Ok(inner) = serde_json::from_str::<String>(trimmed)
        && let Ok([x, y]) = serde_json::from_str::<[i32; 2]>(inner.trim())
    {
        return Some((x.max(0), y.max(0)));
    }
    None
}

fn without_fragment(url: &str) -> &str {
    url.split('#').next().unwrap_or(url)
}

fn source_of(core: &ICoreWebView2) -> ComString {
    let mut uri = PWSTR::null();
    let _ = unsafe { core.Source(&mut uri) };
    ComString(uri)
}

pub fn browser_process_id(core: &ICoreWebView2) -> u32 {
    let mut pid = 0;
    let _ = unsafe { core.BrowserProcessId(&mut pid) };
    pid
}

/// One renderer process and the main frames of the tabs it is working for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Renderer {
    pub pid: u32,
    pub tab_frames: Vec<u32>,
}

/// Renderers that work only for tabs whose main frame is in `frozen`.
pub fn renderers_only_for(renderers: &[Renderer], frozen: &[u32]) -> Vec<u32> {
    renderers
        .iter()
        .filter(|r| !r.tab_frames.is_empty() && r.tab_frames.iter().all(|f| frozen.contains(f)))
        .map(|r| r.pid)
        .collect()
}

/// Looks up which renderer serves which tabs; answers with [`Ev::Renderers`].
/// Does nothing on WebView2 runtimes too old to say.
pub fn request_renderers(env: &ICoreWebView2Environment, proxy: &EventLoopProxy<Ev>) {
    let Ok(env) = env.cast::<ICoreWebView2Environment13>() else {
        return;
    };
    let proxy = proxy.clone();
    let handler =
        GetProcessExtendedInfosCompletedHandler::create(Box::new(move |result, processes| {
            if result.is_ok()
                && let Some(processes) = processes
                && let Some(renderers) = read_renderers(&processes)
            {
                let _ = proxy.send_event(Ev::Renderers(renderers));
            }
            Ok(())
        }));
    let _ = unsafe { env.GetProcessExtendedInfos(&handler) };
}

/// `None` if any part cannot be read: a frame that went missing here could be
/// one the user is looking at.
fn read_renderers(processes: &ICoreWebView2ProcessExtendedInfoCollection) -> Option<Vec<Renderer>> {
    let mut renderers = Vec::new();
    let mut count = 0u32;
    unsafe { processes.Count(&mut count) }.ok()?;
    for index in 0..count {
        let process = unsafe { processes.GetValueAtIndex(index) }.ok()?;
        let info = unsafe { process.ProcessInfo() }.ok()?;
        let mut kind = COREWEBVIEW2_PROCESS_KIND::default();
        unsafe { info.Kind(&mut kind) }.ok()?;
        if kind != COREWEBVIEW2_PROCESS_KIND_RENDERER {
            continue;
        }
        let mut pid = 0i32;
        unsafe { info.ProcessId(&mut pid) }.ok()?;
        let mut tab_frames = Vec::new();
        let frames =
            unsafe { process.AssociatedFrameInfos().and_then(|f| f.GetIterator()) }.ok()?;
        let mut more = BOOL::default();
        unsafe { frames.HasCurrent(&mut more) }.ok()?;
        while more.as_bool() {
            let frame = unsafe { frames.GetCurrent() }.ok()?;
            let id = main_frame_id(frame.cast().ok()?)?;
            if !tab_frames.contains(&id) {
                tab_frames.push(id);
            }
            unsafe { frames.MoveNext(&mut more) }.ok()?;
        }
        renderers.push(Renderer {
            pid: u32::try_from(pid).ok()?,
            tab_frames,
        });
    }
    Some(renderers)
}

/// Follows an embedded frame up to the page it belongs to.
fn main_frame_id(mut frame: ICoreWebView2FrameInfo2) -> Option<u32> {
    while let Ok(parent) = unsafe { frame.ParentFrameInfo() } {
        frame = parent.cast().ok()?;
    }
    let mut id = 0u32;
    unsafe { frame.FrameId(&mut id) }.ok()?;
    Some(id)
}

/// Browser process PID for `env`, or `0` if its browser process is not running yet.
pub fn environment_browser_process_id(env: &ICoreWebView2Environment) -> u32 {
    let Ok(env8) = env.cast::<ICoreWebView2Environment8>() else {
        return 0;
    };
    let Ok(infos) = (unsafe { env8.GetProcessInfos() }) else {
        return 0;
    };
    let mut count = 0u32;
    if unsafe { infos.Count(&mut count) }.is_err() {
        return 0;
    }
    for index in 0..count {
        let Ok(info) = (unsafe { infos.GetValueAtIndex(index) }) else {
            continue;
        };
        let mut kind = COREWEBVIEW2_PROCESS_KIND::default();
        let mut pid = 0i32;
        if unsafe { info.Kind(&mut kind) }.is_ok()
            && kind == COREWEBVIEW2_PROCESS_KIND_BROWSER
            && unsafe { info.ProcessId(&mut pid) }.is_ok()
            && pid > 0
        {
            return pid as u32;
        }
    }
    0
}

/// Creates a standalone WebView2 environment in `data_dir` with the given
/// browser command-line arguments and extension setting.
pub fn create_environment(
    data_dir: &Path,
    browser_args: &str,
    extensions_enabled: bool,
) -> Result<ICoreWebView2Environment, Error> {
    let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    let data_dir = HSTRING::from(data_dir);
    let options = CoreWebView2EnvironmentOptions::default();
    let (tx, rx) = mpsc::channel();
    unsafe {
        options.set_additional_browser_arguments(browser_args.to_string());
        options.set_are_browser_extensions_enabled(extensions_enabled);
        CreateCoreWebView2EnvironmentWithOptions(
            PCWSTR::null(),
            &data_dir,
            &ICoreWebView2EnvironmentOptions::from(options),
            &CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(
                move |error_code, environment| {
                    let result = error_code.and_then(|()| {
                        environment.ok_or_else(|| windows::core::Error::from(E_POINTER))
                    });
                    tx.send(result)
                        .map_err(|_| windows::core::Error::from(E_UNEXPECTED))
                },
            )),
        )?;
    }
    Ok(webview2_com::wait_with_pump(rx)??)
}

impl TabView {
    /// Creates the view as a child of `window`. With `url == None` the view
    /// stays empty, for WebView2 to fill as a `window.open` target.
    ///
    /// `new_window` is called when the page opens a new window: it returns the
    /// webview that should host it, or `None` to refuse.
    #[allow(clippy::too_many_arguments)]
    pub fn create(
        window: &Window,
        env: &ICoreWebView2Environment,
        proxy: &EventLoopProxy<Ev>,
        blocker: &BlockerShared,
        id: u32,
        url: Option<&str>,
        bounds: Rect,
        visible: bool,
        new_window: impl Fn(String) -> Option<ICoreWebView2> + 'static,
    ) -> Result<Self, Error> {
        let title_proxy = proxy.clone();
        let load_proxy = proxy.clone();
        let mut builder = WebViewBuilder::new()
            .with_environment(env.clone())
            .with_bounds(bounds)
            .with_visible(visible)
            .with_focused(visible)
            .with_devtools(true)
            .with_hotkeys_zoom(true)
            .with_document_title_changed_handler(move |title| {
                let _ = title_proxy.send_event(Ev::Title(id, title));
            })
            .with_on_page_load_handler(move |event, _url| {
                let loading = matches!(event, PageLoadEvent::Started);
                let _ = load_proxy.send_event(Ev::Loading(id, loading));
            })
            .with_new_window_req_handler(move |url, _features| match new_window(url) {
                Some(webview) => NewWindowResponse::Create { webview },
                None => NewWindowResponse::Deny,
            });
        if let Some(url) = url {
            builder = builder.with_url(url);
        }
        let webview = builder.build_as_child(window)?;

        let blocked = Rc::new(Cell::new(0));
        unsafe {
            enable_browser_features(&webview.webview());
            hook_page_events(&webview.webview(), proxy, id)?;
            hook_blocker(&webview.webview(), env, blocker, &blocked)?;
        }
        watch_keys(&webview.controller(), proxy, false)?;

        Ok(Self {
            webview,
            blocked,
            memory: MemoryState::Active,
        })
    }

    pub fn is_suspended(&self) -> bool {
        self.memory.is_suspended()
    }

    pub fn can_suspend(&self) -> bool {
        self.memory.can_suspend()
    }

    fn apply_memory_transition(&self, transition: MemoryTransition) {
        if let Some(level) = transition.set_level {
            let _ = self.webview.set_memory_usage_level(level);
        }
        if transition.call_resume
            && let Ok(core) = self.webview.webview().cast::<ICoreWebView2_3>()
        {
            let _ = unsafe { core.Resume() };
        }
    }

    /// The tab left the screen: hide it and let WebView2 give memory back
    /// (unless a freeze is already active or in flight).
    pub fn background(&mut self) {
        let _ = self.webview.set_visible(false);
        let transition = self.memory.on_background();
        self.apply_memory_transition(transition);
    }

    /// The tab is about to be shown again.
    pub fn wake(&mut self) {
        let transition = self.memory.on_wake();
        self.apply_memory_transition(transition);
    }

    /// Unfreezes a hidden tab so a DevTools client can use it. It stays hidden
    /// and returns to the low-memory level.
    pub fn unfreeze(&mut self) {
        if self.memory == MemoryState::Suspended {
            self.wake();
            let transition = self.memory.on_background();
            self.apply_memory_transition(transition);
        }
    }

    /// Asks WebView2 to freeze the (hidden) tab. Restores normal memory usage
    /// level first so `TrySuspend` never runs on a `Low`-memory webview.
    /// The outcome arrives as [`Ev::Suspended`]; WebView2 may refuse, for
    /// example during a download.
    pub fn try_suspend(&mut self, proxy: &EventLoopProxy<Ev>, id: u32) {
        let Ok(core) = self.webview.webview().cast::<ICoreWebView2_3>() else {
            return;
        };
        let transition = self.memory.begin_suspend();
        if !transition.call_try_suspend {
            return;
        }
        self.apply_memory_transition(transition);
        let proxy = proxy.clone();
        let handler = TrySuspendCompletedHandler::create(Box::new(move |result, suspended| {
            let _ = proxy.send_event(Ev::Suspended(id, result.is_ok() && suspended));
            Ok(())
        }));
        if unsafe { core.TrySuspend(&handler) }.is_err() {
            // The completion handler will not fire, so roll back immediately.
            let rollback = self.memory.on_suspend_result(false);
            self.apply_memory_transition(rollback);
        }
    }

    /// Id of the page's main frame, to match it with [`Renderer::tab_frames`].
    pub fn main_frame_id(&self) -> Option<u32> {
        let core = self.webview.webview().cast::<ICoreWebView2_20>().ok()?;
        let mut id = 0u32;
        unsafe { core.FrameId(&mut id) }.ok()?;
        Some(id)
    }

    /// Applies the outcome of an in-flight [`Self::try_suspend`].
    pub fn on_suspend_result(&mut self, succeeded: bool) {
        let transition = self.memory.on_suspend_result(succeeded);
        self.apply_memory_transition(transition);
    }

    /// `(can go back, can go forward)`.
    pub fn history(&self) -> (bool, bool) {
        let core = self.webview.webview();
        let (mut back, mut forward) = (BOOL::default(), BOOL::default());
        unsafe {
            let _ = core.CanGoBack(&mut back);
            let _ = core.CanGoForward(&mut forward);
        }
        (back.as_bool(), forward.as_bool())
    }

    /// Asynchronously reads `(window.scrollX, window.scrollY)` so the shell can
    /// restore the exact reading position if this background tab is unloaded.
    pub fn capture_scroll(&self, proxy: &EventLoopProxy<Ev>, id: u32) {
        let core = self.webview.webview();
        let proxy = proxy.clone();
        let handler = ExecuteScriptCompletedHandler::create(Box::new(move |result, raw| {
            if result.is_ok()
                && let Some((x, y)) = parse_scroll_pair(&raw)
            {
                let _ = proxy.send_event(Ev::ScrollSaved(id, x, y));
            }
            Ok(())
        }));
        let _ = unsafe {
            core.ExecuteScript(
                w!("[Math.round(window.scrollX||0),Math.round(window.scrollY||0)]"),
                &handler,
            )
        };
    }

    /// Restores a previously saved scroll offset after a hibernated tab reloads.
    pub fn restore_scroll(&self, x: i32, y: i32) {
        if x <= 0 && y <= 0 {
            return;
        }
        let script = format!(
            "(function(){{var x={x},y={y};window.scrollTo(x,y);setTimeout(function(){{window.scrollTo(x,y);}},250);}})();"
        );
        let _ = self.webview.evaluate_script(&script);
    }

    pub fn command(&self, key: Key) {
        let core = self.webview.webview();
        let _ = unsafe {
            match key {
                Key::Back => core.GoBack(),
                Key::Forward => core.GoForward(),
                Key::Reload => core.Reload(),
                Key::Stop => core.Stop(),
                _ => Ok(()),
            }
        };
    }
}

/// Turns on what a browser tab needs but an embedded webview has off by
/// default. Best effort: an old runtime just keeps the defaults.
unsafe fn enable_browser_features(core: &ICoreWebView2) {
    unsafe {
        let Ok(settings) = core.Settings() else {
            return;
        };
        // Shows where a link leads while the pointer is over it.
        let _ = settings.SetIsStatusBarEnabled(true);
        if let Ok(settings) = settings.cast::<ICoreWebView2Settings4>() {
            let _ = settings.SetIsPasswordAutosaveEnabled(true);
            let _ = settings.SetIsGeneralAutofillEnabled(true);
        }
    }
}

unsafe fn hook_page_events(
    core: &ICoreWebView2,
    proxy: &EventLoopProxy<Ev>,
    id: u32,
) -> windows::core::Result<()> {
    let mut token = 0i64;
    unsafe {
        let source_proxy = proxy.clone();
        core.add_SourceChanged(
            &SourceChangedEventHandler::create(Box::new(move |sender, _| {
                if let Some(sender) = sender {
                    let _ = source_proxy.send_event(Ev::Source(id, source_of(&sender).text()));
                }
                Ok(())
            })),
            &mut token,
        )?;

        let history_proxy = proxy.clone();
        core.add_HistoryChanged(
            &HistoryChangedEventHandler::create(Box::new(move |_, _| {
                let _ = history_proxy.send_event(Ev::History(id));
                Ok(())
            })),
            &mut token,
        )?;

        let fullscreen_proxy = proxy.clone();
        core.add_ContainsFullScreenElementChanged(
            &ContainsFullScreenElementChangedEventHandler::create(Box::new(move |sender, _| {
                if let Some(sender) = sender {
                    let mut on = BOOL::default();
                    sender.ContainsFullScreenElement(&mut on)?;
                    let _ = fullscreen_proxy.send_event(Ev::Fullscreen(id, on.as_bool()));
                }
                Ok(())
            })),
            &mut token,
        )?;

        let close_proxy = proxy.clone();
        core.add_WindowCloseRequested(
            &WindowCloseRequestedEventHandler::create(Box::new(move |_, _| {
                let _ = close_proxy.send_event(Ev::CloseRequested(id));
                Ok(())
            })),
            &mut token,
        )?;

        let failed_proxy = proxy.clone();
        core.add_ProcessFailed(
            &ProcessFailedEventHandler::create(Box::new(move |_, args| {
                if let Some(args) = args {
                    let mut kind = COREWEBVIEW2_PROCESS_FAILED_KIND::default();
                    args.ProcessFailedKind(&mut kind)?;
                    if kind == COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED {
                        let _ = failed_proxy.send_event(Ev::RendererGone(id));
                    } else if kind == COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED {
                        let _ = failed_proxy.send_event(Ev::BrowserExited);
                    }
                }
                Ok(())
            })),
            &mut token,
        )?;

        // The two below need newer runtimes; without them the tab simply has
        // no favicon / no audio indicator.
        if let Ok(core15) = core.cast::<ICoreWebView2_15>() {
            let favicon_proxy = proxy.clone();
            core15.add_FaviconChanged(
                &FaviconChangedEventHandler::create(Box::new(move |sender, _| {
                    if let Some(sender) = sender.and_then(|s| s.cast::<ICoreWebView2_15>().ok()) {
                        let mut uri = PWSTR::null();
                        sender.FaviconUri(&mut uri)?;
                        let _ = favicon_proxy.send_event(Ev::Favicon(id, ComString(uri).text()));
                    }
                    Ok(())
                })),
                &mut token,
            )?;
        }
        if let Ok(core8) = core.cast::<ICoreWebView2_8>() {
            let audio_proxy = proxy.clone();
            core8.add_IsDocumentPlayingAudioChanged(
                &IsDocumentPlayingAudioChangedEventHandler::create(Box::new(move |sender, _| {
                    if let Some(sender) = sender.and_then(|s| s.cast::<ICoreWebView2_8>().ok()) {
                        let mut playing = BOOL::default();
                        sender.IsDocumentPlayingAudio(&mut playing)?;
                        let _ = audio_proxy.send_event(Ev::Audio(id, playing.as_bool()));
                    }
                    Ok(())
                })),
                &mut token,
            )?;
        }
    }
    Ok(())
}

/// Answers requests to blocklisted hosts with an empty 403 before they reach
/// the network, so their scripts are never downloaded, parsed or run.
unsafe fn hook_blocker(
    core: &ICoreWebView2,
    env: &ICoreWebView2Environment,
    blocker: &BlockerShared,
    blocked: &Rc<Cell<u32>>,
) -> windows::core::Result<()> {
    let mut token = 0i64;
    // The URL the top-level frame is heading to. Following a link *to* a
    // listed site is the user's choice and must not be blocked.
    let navigating_to = Rc::new(RefCell::new(String::new()));
    // Set while the page itself is a listed site, whose own resources
    // would otherwise all be refused.
    let page_listed = Rc::new(Cell::new(false));

    unsafe {
        let nav_target = navigating_to.clone();
        let nav_blocked = blocked.clone();
        core.add_NavigationStarting(
            &NavigationStartingEventHandler::create(Box::new(move |_, args| {
                if let Some(args) = args {
                    let mut uri = PWSTR::null();
                    args.Uri(&mut uri)?;
                    *nav_target.borrow_mut() = without_fragment(&ComString(uri).text()).to_string();
                    let mut redirected = BOOL::default();
                    args.IsRedirected(&mut redirected)?;
                    if !redirected.as_bool() {
                        nav_blocked.set(0);
                    }
                }
                Ok(())
            })),
            &mut token,
        )?;

        let source_listed = page_listed.clone();
        core.add_SourceChanged(
            &SourceChangedEventHandler::create(Box::new(move |sender, _| {
                if let Some(sender) = sender {
                    source_listed.set(source_of(&sender).is_blocklisted());
                }
                Ok(())
            })),
            &mut token,
        )?;

        // The newer filter API also covers requests made by workers.
        match core.cast::<ICoreWebView2_22>() {
            Ok(core22) => core22.AddWebResourceRequestedFilterWithRequestSourceKinds(
                w!("*"),
                COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL,
                COREWEBVIEW2_WEB_RESOURCE_REQUEST_SOURCE_KINDS_ALL,
            )?,
            Err(_) => {
                core.AddWebResourceRequestedFilter(w!("*"), COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL)?
            }
        }

        let env = env.clone();
        let enabled = blocker.enabled.clone();
        let total = blocker.total.clone();
        let blocked = blocked.clone();
        core.add_WebResourceRequested(
            &WebResourceRequestedEventHandler::create(Box::new(move |_, args| {
                let Some(args) = args else {
                    return Ok(());
                };
                if !enabled.get() || page_listed.get() {
                    return Ok(());
                }
                let mut uri = PWSTR::null();
                args.Request()?.Uri(&mut uri)?;
                let uri = ComString(uri);
                if !uri.is_blocklisted() {
                    return Ok(());
                }
                let mut context = COREWEBVIEW2_WEB_RESOURCE_CONTEXT::default();
                args.ResourceContext(&mut context)?;
                if context == COREWEBVIEW2_WEB_RESOURCE_CONTEXT_DOCUMENT
                    && without_fragment(&uri.text()) == navigating_to.borrow().as_str()
                {
                    return Ok(());
                }
                let response = env.CreateWebResourceResponse(None, 403, w!("Blocked"), w!(""))?;
                args.SetResponse(&response)?;
                blocked.set(blocked.get().saturating_add(1));
                total.set(total.get() + 1);
                Ok(())
            })),
            &mut token,
        )?;
    }
    Ok(())
}

/// Reports browser shortcuts pressed while this webview has keyboard focus.
///
/// `in_ui` is set for the toolbar view, where WebView2's own page shortcuts
/// are turned off and reload/back/forward must be redirected to the tab.
pub fn watch_keys(
    controller: &ICoreWebView2Controller,
    proxy: &EventLoopProxy<Ev>,
    in_ui: bool,
) -> windows::core::Result<()> {
    let proxy = proxy.clone();
    let mut token = 0i64;
    let handler = AcceleratorKeyPressedEventHandler::create(Box::new(move |_, args| {
        let Some(args) = args else {
            return Ok(());
        };
        unsafe {
            let mut kind = COREWEBVIEW2_KEY_EVENT_KIND::default();
            args.KeyEventKind(&mut kind)?;
            if kind != COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN
                && kind != COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_DOWN
            {
                return Ok(());
            }
            let mut virtual_key = 0u32;
            args.VirtualKey(&mut virtual_key)?;
            let down = |key: u16| GetKeyState(key as i32) < 0;
            let modifiers = Modifiers {
                ctrl: down(VK_CONTROL.0),
                shift: down(VK_SHIFT.0),
                alt: down(VK_MENU.0),
            };
            let Some(key) = shortcut(virtual_key, modifiers, in_ui) else {
                return Ok(());
            };
            args.SetHandled(true)?;

            // Holding a key down repeats it; only tab cycling should repeat.
            let mut status = COREWEBVIEW2_PHYSICAL_KEY_STATUS::default();
            args.PhysicalKeyStatus(&mut status)?;
            if !status.WasKeyDown.as_bool() || matches!(key, Key::NextTab | Key::PrevTab) {
                let _ = proxy.send_event(Ev::Key(key));
            }
        }
        Ok(())
    }));
    unsafe { controller.add_AcceleratorKeyPressed(&handler, &mut token) }
}

#[derive(Clone, Copy, Default)]
pub(crate) struct Modifiers {
    pub(crate) ctrl: bool,
    pub(crate) shift: bool,
    pub(crate) alt: bool,
}

/// Maps a Windows virtual-key code plus modifiers to a browser shortcut.
pub(crate) fn shortcut(virtual_key: u32, modifiers: Modifiers, in_ui: bool) -> Option<Key> {
    const TAB: u32 = 0x09;
    const PAGE_UP: u32 = 0x21;
    const PAGE_DOWN: u32 = 0x22;
    const LEFT: u32 = 0x25;
    const RIGHT: u32 = 0x27;
    const F4: u32 = 0x73;
    const F5: u32 = 0x74;
    const F6: u32 = 0x75;
    const F11: u32 = 0x7A;
    const OEM_PLUS: u32 = 0xBB;
    const OEM_MINUS: u32 = 0xBD;
    const ADD: u32 = 0x6B;
    const SUBTRACT: u32 = 0x6D;
    const NUMPAD0: u32 = 0x60;
    let letter = |c: char| virtual_key == c as u32;

    match modifiers {
        // Ctrl+Alt is AltGr on many layouts and types characters: never a shortcut.
        Modifiers {
            ctrl: true,
            alt: true,
            ..
        } => None,
        Modifiers {
            ctrl: true, shift, ..
        } => match virtual_key {
            _ if letter('T') => Some(if shift { Key::ReopenTab } else { Key::NewTab }),
            _ if letter('W') && !shift => Some(Key::CloseTab),
            F4 if !shift => Some(Key::CloseTab),
            _ if letter('L') && !shift => Some(Key::FocusAddress),
            _ if letter('D') && !shift => Some(Key::ToggleBookmark),
            _ if letter('F') && !shift && in_ui => Some(Key::FindInPage),
            OEM_PLUS | ADD if !shift && in_ui => Some(Key::ZoomIn),
            OEM_MINUS | SUBTRACT if !shift && in_ui => Some(Key::ZoomOut),
            0x30 | NUMPAD0 if !shift && in_ui => Some(Key::ZoomReset),
            TAB => Some(if shift { Key::PrevTab } else { Key::NextTab }),
            PAGE_DOWN if !shift => Some(Key::NextTab),
            PAGE_UP if !shift => Some(Key::PrevTab),
            0x31..=0x38 if !shift => Some(Key::SelectTab((virtual_key - 0x31) as usize)),
            0x39 if !shift => Some(Key::SelectTab(usize::MAX)),
            _ if letter('R') && in_ui => Some(Key::Reload),
            _ => None,
        },
        Modifiers {
            alt: true,
            shift: false,
            ..
        } => match virtual_key {
            _ if letter('D') => Some(Key::FocusAddress),
            LEFT if in_ui => Some(Key::Back),
            RIGHT if in_ui => Some(Key::Forward),
            _ => None,
        },
        Modifiers {
            alt: false,
            shift: false,
            ..
        } => match virtual_key {
            F6 => Some(Key::FocusAddress),
            F11 => Some(Key::ToggleFullscreen),
            F5 if in_ui => Some(Key::Reload),
            _ => None,
        },
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NONE: Modifiers = Modifiers {
        ctrl: false,
        shift: false,
        alt: false,
    };
    const CTRL: Modifiers = Modifiers {
        ctrl: true,
        shift: false,
        alt: false,
    };
    const CTRL_SHIFT: Modifiers = Modifiers {
        ctrl: true,
        shift: true,
        alt: false,
    };
    const ALT: Modifiers = Modifiers {
        ctrl: false,
        shift: false,
        alt: true,
    };
    const ALT_GR: Modifiers = Modifiers {
        ctrl: true,
        shift: false,
        alt: true,
    };

    #[test]
    fn only_renderers_without_running_tabs_are_trimmed() {
        let renderer = |pid, frames: &[u32]| Renderer {
            pid,
            tab_frames: frames.to_vec(),
        };
        let renderers = [
            renderer(10, &[1]),    // a frozen tab
            renderer(11, &[2]),    // the tab on screen
            renderer(12, &[1, 2]), // shared by both
            renderer(13, &[1, 3]), // two frozen tabs
            renderer(14, &[]),     // a spare process, or one with no page yet
        ];
        assert_eq!(renderers_only_for(&renderers, &[1, 3]), [10, 13]);
        assert!(renderers_only_for(&renderers, &[]).is_empty());
    }

    #[test]
    fn tab_shortcuts() {
        assert_eq!(shortcut('T' as u32, CTRL, false), Some(Key::NewTab));
        assert_eq!(
            shortcut('T' as u32, CTRL_SHIFT, false),
            Some(Key::ReopenTab)
        );
        assert_eq!(shortcut('W' as u32, CTRL, false), Some(Key::CloseTab));
        assert_eq!(shortcut(0x09, CTRL, false), Some(Key::NextTab));
        assert_eq!(shortcut(0x09, CTRL_SHIFT, false), Some(Key::PrevTab));
        assert_eq!(shortcut('1' as u32, CTRL, false), Some(Key::SelectTab(0)));
        assert_eq!(shortcut('8' as u32, CTRL, false), Some(Key::SelectTab(7)));
        assert_eq!(
            shortcut('9' as u32, CTRL, false),
            Some(Key::SelectTab(usize::MAX))
        );
        assert_eq!(shortcut('D' as u32, ALT, false), Some(Key::FocusAddress));
        assert_eq!(shortcut(0x7A, NONE, false), Some(Key::ToggleFullscreen));
    }

    #[test]
    fn typing_is_never_a_shortcut() {
        assert_eq!(shortcut('T' as u32, NONE, false), None);
        assert_eq!(shortcut('T' as u32, ALT_GR, false), None);
        assert_eq!(shortcut('W' as u32, CTRL_SHIFT, false), None);
        assert_eq!(shortcut('C' as u32, CTRL, true), None);
    }

    #[test]
    fn page_shortcuts_are_only_redirected_from_the_toolbar() {
        // In a page WebView2 handles these itself.
        assert_eq!(shortcut(0x74, NONE, false), None);
        assert_eq!(shortcut(0x25, ALT, false), None);
        assert_eq!(shortcut('R' as u32, CTRL, false), None);
        assert_eq!(shortcut(0x74, NONE, true), Some(Key::Reload));
        assert_eq!(shortcut(0x25, ALT, true), Some(Key::Back));
        assert_eq!(shortcut(0x27, ALT, true), Some(Key::Forward));
        assert_eq!(shortcut('R' as u32, CTRL, true), Some(Key::Reload));
    }

    #[test]
    fn fragments_are_ignored_when_comparing_urls() {
        assert_eq!(
            without_fragment("https://a.test/x?y#z"),
            "https://a.test/x?y"
        );
        assert_eq!(without_fragment("https://a.test/"), "https://a.test/");
    }

    #[test]
    fn memory_state_never_mixes_low_memory_and_suspend() {
        let mut state = MemoryState::Active;
        assert!(!state.is_suspended());
        assert!(!state.can_suspend());

        // Background enters LowMemory immediately.
        assert_eq!(
            state.on_background(),
            MemoryTransition {
                set_level: Some(MemoryUsageLevel::Low),
                call_try_suspend: false,
                call_resume: false,
            }
        );
        assert_eq!(state, MemoryState::LowMemory);
        assert!(state.can_suspend());

        // Starting TrySuspend restores Normal first, then calls TrySuspend.
        assert_eq!(
            state.begin_suspend(),
            MemoryTransition {
                set_level: Some(MemoryUsageLevel::Normal),
                call_try_suspend: true,
                call_resume: false,
            }
        );
        assert_eq!(state, MemoryState::Suspending);
        assert!(!state.can_suspend());
        assert!(!state.is_suspended());

        // Duplicate try_suspend while in flight is ignored.
        assert_eq!(state.begin_suspend(), MemoryTransition::default());
        assert_eq!(state, MemoryState::Suspending);

        // Completion marks Suspended without touching MemoryUsageLevel.
        assert_eq!(state.on_suspend_result(true), MemoryTransition::default());
        assert_eq!(state, MemoryState::Suspended);
        assert!(state.is_suspended());
        assert!(!state.can_suspend());

        // Waking a Suspended tab only calls Resume (never SetMemoryUsageLevel).
        assert_eq!(
            state.on_wake(),
            MemoryTransition {
                set_level: None,
                call_try_suspend: false,
                call_resume: true,
            }
        );
        assert_eq!(state, MemoryState::Active);
        assert!(!state.is_suspended());
    }

    #[test]
    fn memory_state_wake_from_low_memory_restores_normal() {
        let mut state = MemoryState::Active;
        assert_eq!(state.on_wake(), MemoryTransition::default());
        assert_eq!(state.begin_suspend(), MemoryTransition::default());

        state.on_background();
        assert_eq!(state, MemoryState::LowMemory);
        assert_eq!(state.on_background(), MemoryTransition::default());

        assert_eq!(
            state.on_wake(),
            MemoryTransition {
                set_level: Some(MemoryUsageLevel::Normal),
                call_try_suspend: false,
                call_resume: false,
            }
        );
        assert_eq!(state, MemoryState::Active);
    }

    #[test]
    fn memory_state_suspend_refusal_returns_to_low_memory() {
        let mut state = MemoryState::Active;
        state.on_background();
        state.begin_suspend();
        assert_eq!(state, MemoryState::Suspending);

        assert_eq!(
            state.on_suspend_result(false),
            MemoryTransition {
                set_level: Some(MemoryUsageLevel::Low),
                call_try_suspend: false,
                call_resume: false,
            }
        );
        assert_eq!(state, MemoryState::LowMemory);
        assert!(state.can_suspend());
        assert!(!state.is_suspended());
    }

    #[test]
    fn memory_state_wake_while_suspend_in_flight() {
        // Case 1: TrySuspend succeeds after user woke the tab -> must call Resume.
        let mut state = MemoryState::Active;
        state.on_background();
        state.begin_suspend();
        assert_eq!(state.on_wake(), MemoryTransition::default());
        assert_eq!(state, MemoryState::Waking);
        assert_eq!(
            state.on_suspend_result(true),
            MemoryTransition {
                set_level: None,
                call_try_suspend: false,
                call_resume: true,
            }
        );
        assert_eq!(state, MemoryState::Active);

        // Case 2: TrySuspend refused after user woke the tab -> stay Active, no calls.
        let mut state = MemoryState::Active;
        state.on_background();
        state.begin_suspend();
        state.on_wake();
        assert_eq!(state.on_suspend_result(false), MemoryTransition::default());
        assert_eq!(state, MemoryState::Active);

        // Case 3: User wakes then re-backgrounds before TrySuspend finishes ->
        // never sets Low while TrySuspend is in flight.
        let mut state = MemoryState::Active;
        state.on_background();
        state.begin_suspend();
        state.on_wake();
        assert_eq!(state.on_background(), MemoryTransition::default());
        assert_eq!(state, MemoryState::Suspending);
        assert_eq!(state.on_suspend_result(true), MemoryTransition::default());
        assert_eq!(state, MemoryState::Suspended);

        // Same, but TrySuspend fails -> cleanly enters LowMemory once finished.
        let mut state = MemoryState::Active;
        state.on_background();
        state.begin_suspend();
        state.on_wake();
        assert_eq!(state.on_background(), MemoryTransition::default());
        assert_eq!(
            state.on_suspend_result(false),
            MemoryTransition {
                set_level: Some(MemoryUsageLevel::Low),
                call_try_suspend: false,
                call_resume: false,
            }
        );
        assert_eq!(state, MemoryState::LowMemory);
    }

    #[test]
    fn memory_state_exhaustive_invariant_check() {
        #[derive(Clone, Copy)]
        struct MockWebView {
            level: MemoryUsageLevel,
            in_flight: bool,
            suspended: bool,
        }

        impl MockWebView {
            fn apply(&mut self, transition: MemoryTransition) {
                if let Some(level) = transition.set_level {
                    assert!(
                        !self.in_flight && !self.suspended,
                        "must never set memory level while TrySuspend is in flight or suspended"
                    );
                    self.level = level;
                }
                if transition.call_try_suspend {
                    assert_eq!(
                        self.level,
                        MemoryUsageLevel::Normal,
                        "TrySuspend must never run while MemoryUsageLevel::Low"
                    );
                    assert!(!self.in_flight, "TrySuspend must never overlap");
                    assert!(!self.suspended, "TrySuspend must never run when suspended");
                    self.in_flight = true;
                }
                if transition.call_resume {
                    assert!(self.suspended, "Resume must only run when suspended");
                    assert!(
                        !self.in_flight,
                        "Resume must not run while TrySuspend is in flight"
                    );
                    self.suspended = false;
                    self.level = MemoryUsageLevel::Normal;
                }
            }
        }

        fn explore(state: MemoryState, view: MockWebView, depth: usize) {
            if depth == 0 {
                return;
            }
            // Background
            {
                let (mut s, mut v) = (state, view);
                let t = s.on_background();
                v.apply(t);
                explore(s, v, depth - 1);
            }
            // Wake
            {
                let (mut s, mut v) = (state, view);
                let t = s.on_wake();
                v.apply(t);
                explore(s, v, depth - 1);
            }
            // Begin suspend
            {
                let (mut s, mut v) = (state, view);
                let t = s.begin_suspend();
                v.apply(t);
                explore(s, v, depth - 1);
            }
            // Suspend result callbacks can only arrive when TrySuspend is in flight.
            if view.in_flight {
                for succeeded in [true, false] {
                    let (mut s, mut v) = (state, view);
                    v.in_flight = false;
                    if succeeded {
                        v.suspended = true;
                    }
                    let t = s.on_suspend_result(succeeded);
                    v.apply(t);
                    explore(s, v, depth - 1);
                }
            }
        }

        explore(
            MemoryState::Active,
            MockWebView {
                level: MemoryUsageLevel::Normal,
                in_flight: false,
                suspended: false,
            },
            7,
        );
    }

    #[test]
    fn parse_scroll_pair_handles_json_array_and_quoted_string() {
        assert_eq!(parse_scroll_pair("[0, 420]"), Some((0, 420)));
        assert_eq!(parse_scroll_pair("\"[12,850]\""), Some((12, 850)));
        assert_eq!(parse_scroll_pair("[-5, 100]"), Some((0, 100)));
        assert_eq!(parse_scroll_pair("null"), None);
        assert_eq!(parse_scroll_pair(""), None);
    }
}
