//! One tab's WebView2 instance and the hooks that report what it is doing.
//!
//! Every hook only posts an [`Ev`] to the event loop. The single exception is
//! the request blocker, which has to answer synchronously and therefore only
//! touches its own small shared cells.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use tao::event_loop::EventLoopProxy;
use tao::window::Window;
use webview2_com::Microsoft::Web::WebView2::Win32::*;
use webview2_com::{
    AcceleratorKeyPressedEventHandler, ContainsFullScreenElementChangedEventHandler,
    FaviconChangedEventHandler, HistoryChangedEventHandler,
    IsDocumentPlayingAudioChangedEventHandler, NavigationStartingEventHandler,
    ProcessFailedEventHandler, SourceChangedEventHandler, TrySuspendCompletedHandler,
    WebResourceRequestedEventHandler, WindowCloseRequestedEventHandler,
};
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, VK_CONTROL, VK_MENU, VK_SHIFT};
use windows::core::{BOOL, Interface, PWSTR, w};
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

pub struct TabView {
    pub webview: WebView,
    /// Requests blocked on the current page.
    pub blocked: Rc<Cell<u32>>,
    /// Frozen by WebView2: scripts and timers are stopped, memory is released.
    pub suspended: bool,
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
            suspended: false,
        })
    }

    /// The tab left the screen: hide it and let WebView2 give memory back.
    pub fn background(&self) {
        let _ = self.webview.set_visible(false);
        let _ = self.webview.set_memory_usage_level(MemoryUsageLevel::Low);
    }

    /// The tab is about to be shown again.
    pub fn wake(&mut self) {
        if self.suspended {
            if let Ok(core) = self.webview.webview().cast::<ICoreWebView2_3>() {
                let _ = unsafe { core.Resume() };
            }
            self.suspended = false;
        }
        let _ = self
            .webview
            .set_memory_usage_level(MemoryUsageLevel::Normal);
    }

    /// Asks WebView2 to freeze the (hidden) tab. The outcome arrives as
    /// [`Ev::Suspended`]; WebView2 may refuse, for example during a download.
    pub fn try_suspend(&self, proxy: &EventLoopProxy<Ev>, id: u32) {
        let Ok(core) = self.webview.webview().cast::<ICoreWebView2_3>() else {
            return;
        };
        let proxy = proxy.clone();
        let handler = TrySuspendCompletedHandler::create(Box::new(move |result, suspended| {
            let _ = proxy.send_event(Ev::Suspended(id, result.is_ok() && suspended));
            Ok(())
        }));
        let _ = unsafe { core.TrySuspend(&handler) };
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
struct Modifiers {
    ctrl: bool,
    shift: bool,
    alt: bool,
}

/// Maps a Windows virtual-key code plus modifiers to a browser shortcut.
fn shortcut(virtual_key: u32, modifiers: Modifiers, in_ui: bool) -> Option<Key> {
    const TAB: u32 = 0x09;
    const PAGE_UP: u32 = 0x21;
    const PAGE_DOWN: u32 = 0x22;
    const LEFT: u32 = 0x25;
    const RIGHT: u32 = 0x27;
    const F4: u32 = 0x73;
    const F5: u32 = 0x74;
    const F6: u32 = 0x75;
    const F11: u32 = 0x7A;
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
}
