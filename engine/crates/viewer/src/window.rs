//! A page in a window: the viewer's own top-level window, interactive mouse
//! navigation, container and page scrolling, Back/Forward history, and laying
//! the page out again when its size changes.
//!
//! The window itself is plain Win32 in `native/window.cpp`; this file is
//! the safe wrapper and the loop that shows a page in it.

use std::collections::HashMap;
#[cfg(windows)]
use std::ptr::NonNull;
use std::time::{Duration, Instant};

use feather_dom::NodeId;
use feather_net::Client;

use crate::interact::{
    Action, Interaction, Key, Modifiers, Outcome, Pointer, PointerKind, fragment_scroll_target,
    hit_at,
};
use crate::{BrowserSession, Page, RenderCache, RenderOptions, Rendered, find_link_at, title};

const DEFAULT_USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/134.0.0.0 Safari/537.36 Feather/0.1";

#[cfg(windows)]
mod ffi {
    use std::ffi::c_void;

    #[repr(C)]
    pub struct FvWindow {
        _private: [u8; 0],
    }

    #[repr(C)]
    #[derive(Default)]
    pub struct FvEvent {
        pub kind: u32,
        pub a: i32,
        pub b: i32,
        pub c: i32,
    }

    pub const DEFAULT_POSITION: i32 = i32::MIN;
    pub const FV_MOD_SHIFT: i32 = 1;
    pub const FV_MOD_CTRL: i32 = 2;
    pub const FV_MOD_ALT: i32 = 4;
    pub const FV_MOD_META: i32 = 8;
    pub const FV_CURSOR_ARROW: i32 = 0;
    pub const FV_CURSOR_HAND: i32 = 1;

    unsafe extern "C" {
        pub fn fv_window_open(
            title: *const u16,
            x: i32,
            y: i32,
            width: i32,
            height: i32,
            visible: i32,
        ) -> *mut FvWindow;
        pub fn fv_window_close(window: *mut FvWindow);
        pub fn fv_window_hwnd(window: *mut FvWindow) -> *mut c_void;
        pub fn fv_window_client_size(window: *mut FvWindow, width: *mut i32, height: *mut i32);
        pub fn fv_window_dpi(window: *mut FvWindow) -> u32;
        pub fn fv_window_hidden(window: *mut FvWindow) -> i32;
        pub fn fv_window_set_title(window: *mut FvWindow, title: *const u16);
        pub fn fv_window_set_cursor(window: *mut FvWindow, cursor: i32);
        pub fn fv_window_next_event(window: *mut FvWindow, out: *mut FvEvent, wait_ms: i32) -> i32;
    }
}

/// What happened to a window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    /// The picture must be shown again.
    Paint,
    /// The content area has a new size, in device pixels.
    Resize { width: u32, height: u32 },
    /// The wheel turned: 120 per notch, positive away from the user.
    Wheel(i32),
    /// The wheel turned at client coordinates `(x, y)` in device pixels.
    WheelAt { delta: i32, x: i32, y: i32 },
    /// A key went down: the virtual-key code, whether Shift, Ctrl or the
    /// Windows key was held, and whether it is the key repeating.
    Key {
        key: u32,
        shift: bool,
        ctrl: bool,
        meta: bool,
        repeat: bool,
    },
    /// A key came up: the virtual-key code and the modifiers held.
    KeyUp { key: u32, modifiers: Modifiers },
    /// A character was typed (after the keyboard layout and dead keys).
    Char(char),
    /// A key went down while Alt was held: the virtual-key code.
    KeyAlt { key: u32 },
    /// The mouse moved to client coordinates `(x, y)` in device pixels.
    MouseMove { x: i32, y: i32 },
    /// A mouse button went down at client coordinates `(x, y)` in device pixels
    /// (`button`: 0 = left, 1 = middle, 2 = right, 3 = back, 4 = forward).
    MouseDown {
        x: i32,
        y: i32,
        button: u8,
        modifiers: Modifiers,
    },
    /// A mouse button came up at client coordinates `(x, y)`.
    MouseUp {
        x: i32,
        y: i32,
        button: u8,
        modifiers: Modifiers,
    },
    /// The window moved to a display with another scale.
    Scale,
    /// The user asked to close the window.
    Close,
}

/// A top-level window that shows one picture. It belongs to the thread
/// that opened it.
#[cfg(windows)]
pub struct Window {
    raw: NonNull<ffi::FvWindow>,
}

/// Top-level window handle stub on non-Windows targets (interactive `--window`
/// mode is currently supported on Windows; headless `--remote-debugging-port`
/// and `--png` run natively on Unix).
#[cfg(not(windows))]
pub struct Window {
    _private: (),
}

/// A modifier mask from the native side (`FV_MOD_*`).
#[cfg(windows)]
fn modifiers(bits: i32) -> Modifiers {
    Modifiers {
        shift: bits & ffi::FV_MOD_SHIFT != 0,
        ctrl: bits & ffi::FV_MOD_CTRL != 0,
        alt: bits & ffi::FV_MOD_ALT != 0,
        meta: bits & ffi::FV_MOD_META != 0,
    }
}

#[cfg(windows)]
fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16()
        .filter(|&unit| unit != 0)
        .chain(std::iter::once(0))
        .collect()
}

#[cfg(windows)]
impl Window {
    /// Opens a window whose content area is `width` by `height` CSS pixels
    /// (more device pixels on a scaled display), at `position` on the
    /// desktop or where Windows puts it.
    pub fn open(
        title: &str,
        position: Option<(i32, i32)>,
        width: u32,
        height: u32,
        visible: bool,
    ) -> Option<Window> {
        let title = wide(title);
        let (x, y) = position.unwrap_or((ffi::DEFAULT_POSITION, ffi::DEFAULT_POSITION));
        let width = i32::try_from(width).ok()?;
        let height = i32::try_from(height).ok()?;
        // SAFETY: `title` is a NUL-terminated UTF-16 string that outlives the call.
        let raw =
            unsafe { ffi::fv_window_open(title.as_ptr(), x, y, width, height, i32::from(visible)) };
        NonNull::new(raw).map(|raw| Window { raw })
    }

    /// The window's `HWND` as an integer, for [`feather_gfx::Surface::present`].
    pub fn hwnd(&self) -> isize {
        // SAFETY: `raw` is a live window made by `fv_window_open`.
        unsafe { ffi::fv_window_hwnd(self.raw.as_ptr()) as isize }
    }

    /// The content area in device pixels.
    pub fn client_size(&self) -> (u32, u32) {
        let (mut width, mut height) = (0i32, 0i32);
        // SAFETY: `raw` is a live window; both pointers are valid for a write.
        unsafe { ffi::fv_window_client_size(self.raw.as_ptr(), &mut width, &mut height) };
        (width.max(0) as u32, height.max(0) as u32)
    }

    /// Whether the window cannot be seen: minimized, hidden, or cloaked
    /// (on another virtual desktop).
    pub fn is_hidden(&self) -> bool {
        // SAFETY: `raw` is a live window made by `fv_window_open`.
        unsafe { ffi::fv_window_hidden(self.raw.as_ptr()) != 0 }
    }

    /// Device pixels per CSS pixel on the window's display.
    pub fn scale(&self) -> f32 {
        // SAFETY: `raw` is a live window.
        let dpi = unsafe { ffi::fv_window_dpi(self.raw.as_ptr()) };
        dpi as f32 / 96.0
    }

    pub fn set_title(&self, title: &str) {
        let title = wide(title);
        // SAFETY: `raw` is a live window; `title` is NUL-terminated and outlives the call.
        unsafe { ffi::fv_window_set_title(self.raw.as_ptr(), title.as_ptr()) };
    }

    /// Switches the client-area mouse cursor between pointing hand (`hand = true`)
    /// and standard arrow (`hand = false`).
    pub fn set_hand_cursor(&self, hand: bool) {
        let cursor = if hand {
            ffi::FV_CURSOR_HAND
        } else {
            ffi::FV_CURSOR_ARROW
        };
        // SAFETY: `raw` is a live window.
        unsafe { ffi::fv_window_set_cursor(self.raw.as_ptr(), cursor) };
    }

    /// Handles the window's pending messages and returns the next event,
    /// waiting up to `wait` for one (`None`: as long as it takes).
    pub fn next_event(&self, wait: Option<Duration>) -> Option<Event> {
        let wait_ms = match wait {
            Some(wait) => i32::try_from(wait.as_millis()).unwrap_or(i32::MAX),
            None => -1,
        };
        // The first half of a surrogate pair typed, waiting for the second.
        let mut high: Option<u16> = None;
        loop {
            let mut event = ffi::FvEvent::default();
            // SAFETY: `raw` is a live window; `event` is valid for a write.
            let got = unsafe { ffi::fv_window_next_event(self.raw.as_ptr(), &mut event, wait_ms) };
            if got == 0 {
                return None;
            }
            return Some(match event.kind {
                1 => Event::Paint,
                2 => Event::Resize {
                    width: event.a.max(0) as u32,
                    height: event.b.max(0) as u32,
                },
                3 => Event::WheelAt {
                    delta: event.a,
                    x: event.b,
                    y: event.c,
                },
                4 => {
                    if event.b & ffi::FV_MOD_ALT != 0 {
                        Event::KeyAlt {
                            key: event.a as u32,
                        }
                    } else {
                        Event::Key {
                            key: event.a as u32,
                            shift: event.b & ffi::FV_MOD_SHIFT != 0,
                            ctrl: event.b & ffi::FV_MOD_CTRL != 0,
                            meta: event.b & ffi::FV_MOD_META != 0,
                            repeat: event.c != 0,
                        }
                    }
                }
                5 => Event::Close,
                6 => Event::Scale,
                7 => Event::MouseMove {
                    x: event.a,
                    y: event.b,
                },
                8 => Event::MouseDown {
                    x: event.a,
                    y: event.b,
                    button: (event.c & 0xFF) as u8,
                    modifiers: modifiers(event.c >> 8),
                },
                9 => Event::MouseUp {
                    x: event.a,
                    y: event.b,
                    button: (event.c & 0xFF) as u8,
                    modifiers: modifiers(event.c >> 8),
                },
                11 => Event::KeyUp {
                    key: event.a as u32,
                    modifiers: modifiers(event.b),
                },
                10 => {
                    let unit = (event.a & 0xFFFF) as u16;
                    let decoded = match high.take() {
                        Some(first) => char::decode_utf16([first, unit]).next(),
                        None if (0xD800..0xDC00).contains(&unit) => {
                            high = Some(unit);
                            continue;
                        }
                        None => char::decode_utf16([unit]).next(),
                    };
                    match decoded {
                        Some(Ok(ch)) => Event::Char(ch),
                        _ => continue,
                    }
                }
                // An event this wrapper does not know: look for the next.
                _ => continue,
            });
        }
    }
}

#[cfg(windows)]
impl Drop for Window {
    fn drop(&mut self) {
        // SAFETY: `raw` came from `fv_window_open` and is closed exactly once.
        unsafe { ffi::fv_window_close(self.raw.as_ptr()) };
    }
}

#[cfg(not(windows))]
impl Window {
    /// Opens a top-level window. Returns `None` on Unix where interactive
    /// `--window` mode is not available.
    pub fn open(
        _title: &str,
        _position: Option<(i32, i32)>,
        _width: u32,
        _height: u32,
        _visible: bool,
    ) -> Option<Window> {
        None
    }

    pub fn hwnd(&self) -> isize {
        0
    }

    pub fn client_size(&self) -> (u32, u32) {
        (0, 0)
    }

    pub fn is_hidden(&self) -> bool {
        true
    }

    pub fn scale(&self) -> f32 {
        1.0
    }

    pub fn set_title(&self, _title: &str) {}

    pub fn set_hand_cursor(&self, _hand: bool) {}

    pub fn next_event(&self, _wait: Option<Duration>) -> Option<Event> {
        None
    }
}

/// How [`show`] opens its window.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WindowOptions {
    /// Content width in CSS pixels.
    pub width: u32,
    /// Content height in CSS pixels.
    pub height: u32,
    /// Where on the desktop, or wherever Windows puts it.
    pub position: Option<(i32, i32)>,
    /// Close by itself after this long. For tests.
    pub close_after: Option<Duration>,
    /// Pages run their scripts ([`show`]; `--no-script` turns it off).
    pub scripting: bool,
}

/// How long the window waits with nothing happening before it gives back
/// memory it can do without ([`trim_idle_memory`]).
const IDLE_TRIM_AFTER: Duration = Duration::from_millis(1500);

/// Gives back what an idle page can do without: Direct2D's glyph cache
/// (built again at the next drawing), font files and faces no page uses,
/// and the heap's free pages (`HeapOptimizeResources`).
fn trim_idle_memory() {
    // Always: the cache's own estimate can be near 0 while the factory
    // holds megabytes (wikipedia-article: 3.5 MB of private bytes back).
    if let Ok(context) = feather_gfx::Context::acquire() {
        let estimate = context.glyph_stats().map_or(0, |glyphs| glyphs.estimate);
        let _ = context.trim_glyph_cache();
        mem_step(&format!("  glyph cache (estimated {} KB)", estimate / 1024));
    }
    feather_gfx::trim_font_cache();
    mem_step("  font cache");
    crate::memory::trim_heaps();
}

/// CSS pixels the page moves for one notch of the wheel or one arrow key.
const WHEEL_STEP: f32 = 100.0;
const ARROW_STEP: f32 = 40.0;

struct View {
    page: Page,
    cache: RenderCache,
    drawn: Rendered,
    /// How far the page is scrolled down, in CSS pixels.
    scroll: f32,
    /// Per-container `(scroll_x, scroll_y)` offsets in CSS pixels.
    container_scrolls: HashMap<NodeId, (f32, f32)>,
    /// Hover, press, focus and what was typed into the page's forms.
    interaction: Interaction,
    /// Times script changed the page and it was drawn again.
    script_frames: u64,
}

impl View {
    fn from_page(
        page: Page,
        session: &mut BrowserSession,
        window: &Window,
    ) -> Result<View, String> {
        let mut page = page;
        let mut cache = RenderCache::new();
        cache.start_animation_clock();
        let interaction = Interaction::for_page(&page);
        let drawn = draw(&page, session, window, &mut cache, &interaction)?;
        let options = window_options(window);
        if let Some(script) = page.script.as_mut() {
            script.sync_rendered(&page.document, &drawn);
            script.set_viewport((options.width, options.height));
            script.set_history_length(session.history().len());
            script.mark_drawn(&page.document);
        }
        let initial_fragment = page.url.hash().to_owned();
        let mut view = View {
            page,
            cache,
            drawn,
            scroll: 0.0,
            container_scrolls: HashMap::new(),
            interaction,
            script_frames: 0,
        };
        let mut scrolled = view.sync_script_scrolls();
        if !scrolled
            && !initial_fragment.is_empty()
            && let Some((_, y)) =
                fragment_scroll_target(&view.page.document, &view.drawn.layout, &initial_fragment)
        {
            let furthest = (view.drawn.layout.size().1 - view.height()).max(0.0);
            view.scroll = y.clamp(0.0, furthest);
            if view.scroll > 0.0 {
                if let Some(script) = view.page.script.as_mut() {
                    script.set_scroll_silent(None, (0.0, f64::from(view.scroll)));
                }
                scrolled = true;
            }
        }
        if scrolled {
            let scrolls = view.container_scroll_pairs();
            let _ = view.drawn.layout.paint_document_with_scrolls(
                &view.page.document,
                &mut view.drawn.surface,
                (0.0, view.scroll),
                &scrolls,
            );
        }
        Ok(view)
    }

    fn sync_script_scrolls(&mut self) -> bool {
        let (vp_req, el_reqs) = match self.page.script.as_mut() {
            Some(script) => (
                script.take_scroll_request(),
                script.take_element_scroll_requests(),
            ),
            None => return false,
        };
        if vp_req.is_none() && el_reqs.is_empty() {
            return false;
        }
        let prev_scroll = self.scroll;
        let prev_containers = self.container_scrolls.clone();
        if let Some((_, y)) = vp_req {
            let furthest = (self.drawn.layout.size().1 - self.height()).max(0.0);
            self.scroll = (y as f32).clamp(0.0, furthest);
        }
        for (node, (sx, sy)) in &el_reqs {
            let off = (*sx as f32, *sy as f32);
            if off.0 <= 0.0 && off.1 <= 0.0 {
                self.container_scrolls.remove(node);
            } else {
                self.container_scrolls.insert(*node, off);
            }
        }
        self.clamp_container_scrolls();
        if let Some(script) = self.page.script.as_mut() {
            if vp_req.is_some() {
                script.set_scroll_silent(None, (0.0, f64::from(self.scroll)));
            }
            for (node, _) in &el_reqs {
                let clamped = self
                    .container_scrolls
                    .get(node)
                    .copied()
                    .unwrap_or((0.0, 0.0));
                script.set_scroll_silent(Some(*node), (f64::from(clamped.0), f64::from(clamped.1)));
            }
        }
        (self.scroll - prev_scroll).abs() > 0.001 || self.container_scrolls != prev_containers
    }

    fn handle_history_delta(&self, delta: i32, session: &mut BrowserSession) -> Option<Page> {
        if delta == 0 {
            return session.reload().and_then(Result::ok);
        }
        let current = session.history_index()?;
        let target = usize::try_from((current as isize).saturating_add(delta as isize)).ok()?;
        session.go_to(target).and_then(Result::ok)
    }

    /// A pointer at device coordinates `(x, y)`.
    fn pointer(&self, x: i32, y: i32, button: u8, modifiers: Modifiers) -> Pointer {
        let (css_x, css_y) = self.css_coords(x, y);
        Pointer {
            hit: self.hit(x, y),
            x: css_x,
            y: css_y,
            button: u16::from(button),
            modifiers,
        }
    }

    fn hit(&self, x: i32, y: i32) -> crate::Hit {
        let (css_x, css_y) = self.css_coords(x, y);
        let scrolls = self.container_scroll_pairs();
        hit_at(
            &self.page.document,
            &self.drawn.layout,
            css_x,
            css_y,
            (0.0, self.scroll),
            &scrolls,
        )
    }

    /// Draws the page again if `outcome` changed how it looks, and hands
    /// back the page a link or a form led to.
    fn apply(
        &mut self,
        outcome: Outcome,
        session: &mut BrowserSession,
        window: &Window,
    ) -> Result<Option<Page>, String> {
        let options = window_options(window);
        let redrawn = session
            .refresh(
                &self.page,
                &mut self.drawn,
                &options,
                &mut self.cache,
                &self.interaction,
                outcome.changes,
            )
            .map_err(|error| error.to_string())?;
        if redrawn {
            if let Some(script) = self.page.script.as_mut() {
                script.sync_rendered(&self.page.document, &self.drawn);
                script.mark_drawn(&self.page.document);
            }
            self.clamp_container_scrolls();
            let furthest = (self.drawn.layout.size().1 - self.height()).max(0.0);
            self.scroll = self.scroll.clamp(0.0, furthest);
            let _ = self.sync_script_scrolls();
            self.repaint(window)?;
        } else if self.sync_script_scrolls() {
            self.repaint(window)?;
        }
        let history_req = self
            .page
            .script
            .as_mut()
            .and_then(crate::PageScript::take_history_request);
        Ok(match outcome.action {
            Action::None => history_req.and_then(|d| self.handle_history_delta(d, session)),
            Action::Navigate(url) => {
                if !url.hash().is_empty()
                    && url.href_without_fragment() == self.page.url.href_without_fragment()
                {
                    if let Some((_, y)) =
                        fragment_scroll_target(&self.page.document, &self.drawn.layout, url.hash())
                    {
                        self.page.url = url;
                        self.scroll_to(y, window)?;
                    }
                    None
                } else {
                    session.navigate(url.href()).ok()
                }
            }
            Action::Submit(submission) => session.submit(&submission).ok(),
        })
    }

    /// The window's height in CSS pixels.
    fn height(&self) -> f32 {
        self.drawn.surface.height() as f32 / self.drawn.surface.scale()
    }

    fn css_coords(&self, x: i32, y: i32) -> (f32, f32) {
        let scale = self.drawn.surface.scale();
        let scale = if scale.is_finite() && scale > 0.0 {
            scale
        } else {
            1.0
        };
        (x as f32 / scale, y as f32 / scale)
    }

    fn container_scroll_pairs(&self) -> Vec<(NodeId, (f32, f32))> {
        self.container_scrolls
            .iter()
            .map(|(&node, &offset)| (node, offset))
            .collect()
    }

    fn repaint(&mut self, window: &Window) -> Result<(), String> {
        let scrolls = self.container_scroll_pairs();
        self.drawn
            .layout
            .paint_document_with_scrolls(
                &self.page.document,
                &mut self.drawn.surface,
                (0.0, self.scroll),
                &scrolls,
            )
            .map_err(|error| error.to_string())?;
        self.present(window)
    }

    fn scroll_to(&mut self, wanted: f32, window: &Window) -> Result<(), String> {
        let furthest = (self.drawn.layout.size().1 - self.height()).max(0.0);
        let wanted = wanted.clamp(0.0, furthest);
        if wanted != self.scroll {
            self.scroll = wanted;
            self.interaction
                .scrolled(&mut self.page, None, (0.0, wanted));
            return self.repaint(window);
        }
        self.present(window)
    }

    /// Scrolls the innermost scrollable container under device coordinates
    /// `(x, y)` if it has room to scroll vertically in `delta_y`'s direction;
    /// otherwise scrolls the main page.
    fn wheel_at(
        &mut self,
        delta: i32,
        x: i32,
        y: i32,
        session: &mut BrowserSession,
        window: &Window,
    ) -> Result<Option<Page>, String> {
        let delta_y = -(delta as f32) / 120.0 * WHEEL_STEP;
        // A script may cancel the wheel (`wheel` listeners that are not
        // passive): then nothing scrolls.
        let pointer = self.pointer(x, y, 0, Modifiers::default());
        let (outcome, prevented) = self
            .interaction
            .wheel(&mut self.page, &pointer, (0.0, delta_y));
        if let Some(next) = self.apply(outcome, session, window)? {
            return Ok(Some(next));
        }
        if prevented {
            return Ok(None);
        }
        self.scroll_by_wheel(delta_y, x, y, window).map(|()| None)
    }

    /// Scrolls for a wheel turn of `delta_y` CSS pixels at `(x, y)`.
    fn scroll_by_wheel(
        &mut self,
        delta_y: f32,
        x: i32,
        y: i32,
        window: &Window,
    ) -> Result<(), String> {
        let (css_x, css_y) = self.css_coords(x, y);
        let scrolls = self.container_scroll_pairs();
        if let Some(sc_node) =
            self.drawn
                .layout
                .scroll_container_at(css_x, css_y, (0.0, self.scroll), &scrolls)
            && let Some(sc) = self
                .drawn
                .layout
                .scroll_containers()
                .iter()
                .find(|c| c.node == sc_node)
        {
            let max_y = (sc.content_size.1 - sc.viewport[3]).max(0.0);
            let (cur_x, cur_y) = self
                .container_scrolls
                .get(&sc_node)
                .copied()
                .unwrap_or((0.0, 0.0));
            let next_y = (cur_y + delta_y).clamp(0.0, max_y);
            if (next_y - cur_y).abs() > 0.001 {
                self.container_scrolls.insert(sc_node, (cur_x, next_y));
                self.interaction
                    .scrolled(&mut self.page, Some(sc_node), (cur_x, next_y));
                return self.repaint(window);
            }
        }
        self.scroll_to(self.scroll + delta_y, window)
    }

    fn update_hover_cursor(&self, x: i32, y: i32, window: &Window) {
        let (css_x, css_y) = self.css_coords(x, y);
        let scrolls = self.container_scroll_pairs();
        let over_link = find_link_at(
            &self.page,
            &self.drawn.layout,
            css_x,
            css_y,
            (0.0, self.scroll),
            &scrolls,
        )
        .is_some();
        window.set_hand_cursor(over_link);
    }

    fn clamp_container_scrolls(&mut self) {
        let containers = self.drawn.layout.scroll_containers();
        self.container_scrolls.retain(|&node, offset| {
            let Some(sc) = containers.iter().find(|c| c.node == node) else {
                return false;
            };
            let max_x = (sc.content_size.0 - sc.viewport[2]).max(0.0);
            let max_y = (sc.content_size.1 - sc.viewport[3]).max(0.0);
            offset.0 = offset.0.clamp(0.0, max_x);
            offset.1 = offset.1.clamp(0.0, max_y);
            true
        });
    }

    /// Runs the page's due timers, tasks and animation frame; draws the
    /// page again if script changed it. Returns where script asked to go.
    fn run_scripts(
        &mut self,
        session: &mut BrowserSession,
        window: &Window,
    ) -> Result<Option<Page>, String> {
        let (changed, navigation, submission, history_req) = {
            let page = &mut self.page;
            let Some(script) = page.script.as_mut() else {
                return Ok(None);
            };
            let changed = script.run_due(&mut page.document, true);
            let navigation = script.take_navigation_request();
            let submission = script.take_submission();
            let history_req = script.take_history_request();
            (changed, navigation, submission, history_req)
        };
        if changed {
            self.script_frames += 1;
            session.refresh_sheets(&mut self.page);
            self.interaction.sync(&self.page);
            self.drawn = session
                .render_interactive(
                    &self.page,
                    &window_options(window),
                    &mut self.cache,
                    &self.interaction,
                    None,
                )
                .map_err(|error| error.to_string())?;
            if let Some(script) = self.page.script.as_mut() {
                script.sync_rendered(&self.page.document, &self.drawn);
                script.mark_drawn(&self.page.document);
            }
            self.clamp_container_scrolls();
            let furthest = (self.drawn.layout.size().1 - self.height()).max(0.0);
            self.scroll = self.scroll.clamp(0.0, furthest);
            let _ = self.sync_script_scrolls();
            self.repaint(window)?;
            window.set_title(&window_title(&self.page));
        } else if self.sync_script_scrolls() {
            self.repaint(window)?;
        }
        if let Some(sub) = submission
            && crate::may_navigate(&self.page.url, &sub.url)
        {
            return Ok(session.submit(&sub).ok());
        }
        if let Some(address) = navigation
            && let Ok(target) = self.page.base.join(&address)
            && crate::may_navigate(&self.page.url, &target)
        {
            if !target.hash().is_empty()
                && target.href_without_fragment() == self.page.url.href_without_fragment()
            {
                if let Some((_, y)) =
                    fragment_scroll_target(&self.page.document, &self.drawn.layout, target.hash())
                {
                    self.page.url = target;
                    self.scroll_to(y, window)?;
                }
                return Ok(None);
            }
            return Ok(session.navigate(target.href()).ok());
        }
        if let Some(delta) = history_req {
            return Ok(self.handle_history_delta(delta, session));
        }
        Ok(None)
    }

    /// Draws the page again if its CSS animations moved on.
    fn run_animations(
        &mut self,
        session: &mut BrowserSession,
        window: &Window,
    ) -> Result<(), String> {
        if self
            .cache
            .animation_wakeup()
            .is_none_or(|wait| wait > Duration::from_millis(16))
            || !self.cache.tick_animations()
        {
            return Ok(());
        }
        if let Some(script) = self.page.script.as_mut() {
            script.tick_animations();
        }
        let options = window_options(window);
        self.drawn = session
            .render_interactive(
                &self.page,
                &options,
                &mut self.cache,
                &self.interaction,
                None,
            )
            .map_err(|error| error.to_string())?;
        self.repaint(window)
    }

    /// Gives script the events of the animations the last renderings ran.
    fn send_animation_events(&mut self) {
        let events = self.cache.animations.take_events();
        if let Some(script) = self.page.script.as_mut() {
            script.dispatch_animation_events(&mut self.page.document, events);
        }
    }

    /// How long until the page's scripts have something to do.
    fn script_wakeup(&self) -> Option<Duration> {
        self.page.script.as_ref().and_then(|script| script.wakeup())
    }

    fn present(&self, window: &Window) -> Result<(), String> {
        self.drawn
            .surface
            .present(window.hwnd(), 0, 0)
            .map_err(|error| error.to_string())
    }
}

/// `FEATHER_MEM_REPORT=1`: the window prints what the process holds after
/// each step of showing the first page (to standard error), and when it
/// closes by itself (`--close-after-ms`), what the open page is made of
/// and what letting go of each part gives back.
fn mem_report_on() -> bool {
    std::env::var_os("FEATHER_MEM_REPORT").is_some()
}

#[derive(Clone, Copy, Default)]
struct MemReading {
    private: usize,
    heap_allocated: usize,
    heap_committed: usize,
}

fn mem_reading() -> MemReading {
    let (heap_allocated, heap_committed) = crate::memory::process_heap().unwrap_or((0, 0));
    MemReading {
        private: crate::process_memory().map_or(0, |memory| memory.private_bytes),
        heap_allocated,
        heap_committed,
    }
}

fn kb(bytes: usize) -> usize {
    bytes / 1024
}

fn mem_step(what: &str) {
    if mem_report_on() {
        let now = mem_reading();
        eprintln!(
            "[mem] {what:<22} private {:>7} KB, process heap {:>7} KB allocated / {:>7} KB committed",
            kb(now.private),
            kb(now.heap_allocated),
            kb(now.heap_committed)
        );
    }
}

/// The report at the end: the parts of the open page, then each let go of
/// in turn with the private bytes and process-heap bytes that gave back.
fn mem_release_report(view: View, session: &BrowserSession) {
    let View {
        mut page,
        cache,
        drawn,
        interaction,
        ..
    } = view;
    mem_step("idle, page open");
    let style_memory = drawn.styles.memory();
    let layout_memory = drawn.layout.memory();
    let ((files, file_bytes), (decoded, decoded_bytes)) = cache.held();
    eprintln!(
        "[mem] page: {} nodes ({} KB reported), styles {} KB, layout {} KB ({} boxes), pictures {} ({} KB files, {} KB decoded pixels), render cache {files} files ({} KB), {decoded} bitmaps ({} KB), web fonts {} KB, sheets {}, session HTTP cache {} entries ({} KB)",
        page.document.node_count(),
        kb(page.document.heap_bytes()),
        kb(style_memory.total()),
        kb(layout_memory.bytes),
        layout_memory.boxes,
        drawn.images.len(),
        kb(drawn.images.file_bytes),
        kb(drawn.images.decoded_pixel_bytes()),
        kb(file_bytes),
        kb(decoded_bytes),
        kb(page.fonts.iter().map(|font| font.bytes.len()).sum()),
        page.sheets.len(),
        session.fetcher().cache().len(),
        kb(session.fetcher().cache().bytes_used()),
    );
    let fonts = feather_gfx::font_cache_stats();
    let glyphs = feather_gfx::Context::acquire()
        .and_then(|context| context.glyph_stats())
        .unwrap_or_default();
    eprintln!("[mem] fonts: {fonts:?}; glyph cache: {glyphs:?}");
    if let Some(script) = page.script.as_ref() {
        let stats = script.stats();
        eprintln!(
            "[mem] script: {} run, {} wrappers, {} listeners, {} timers, {} KB JS heap reported, {} collections",
            stats.scripts_run,
            stats.wrappers,
            stats.listeners,
            stats.timers,
            kb(stats.heap_bytes),
            stats.gc_count
        );
    }
    let mut last = mem_reading();
    let mut freed = |what: &str| {
        let now = mem_reading();
        eprintln!(
            "[mem] freed {what:<16} private {:>7} KB, process heap {:>7} KB",
            (last.private as isize - now.private as isize) / 1024,
            (last.heap_allocated as isize - now.heap_allocated as isize) / 1024
        );
        last = now;
    };
    drop(page.script.take());
    freed("script runtime");
    drop(interaction);
    freed("interaction");
    let Rendered {
        surface,
        styles,
        layout,
        images,
        ..
    } = drawn;
    drop(surface);
    freed("surface");
    drop(layout);
    freed("layout");
    drop(images);
    freed("page images");
    drop(styles);
    freed("styles");
    drop(cache);
    freed("render cache");
    drop(std::mem::take(&mut page.sheets));
    freed("sheets");
    drop(std::mem::take(&mut page.fonts));
    freed("web fonts");
    drop(page);
    freed("dom and the rest");
    mem_step("all let go of");
}

/// The window's content area as a page is drawn for it.
fn window_options(window: &Window) -> RenderOptions {
    let (width, height) = window.client_size();
    let scale = window.scale();
    RenderOptions {
        width: ((width as f32 / scale).ceil() as u32).max(1),
        height: ((height as f32 / scale).ceil() as u32).max(1),
        scale,
        media: crate::EmulatedMedia::DEFAULT,
    }
}

/// Styles, lays out and paints the page for the window as it is now.
fn draw(
    page: &Page,
    session: &mut BrowserSession,
    window: &Window,
    cache: &mut RenderCache,
    interaction: &Interaction,
) -> Result<Rendered, String> {
    // Drawn as a page somebody may use: the styles say which pseudo-classes
    // of user action they depend on.
    session
        .render_interactive(page, &window_options(window), cache, interaction, None)
        .map_err(|error| error.to_string())
}

fn window_title(page: &Page) -> String {
    let page_title = title(&page.document).filter(|t| !t.is_empty());
    format!(
        "{} - Feather engine",
        page_title.unwrap_or_else(|| page.url.href().to_string())
    )
}

/// Shows `page`, just loaded, in `window`: a fresh view at the top.
fn show_page(page: Page, session: &mut BrowserSession, window: &Window) -> Result<View, String> {
    let view = View::from_page(page, session, window)?;
    window.set_title(&window_title(&view.page));
    window.set_hand_cursor(false);
    view.present(window)?;
    Ok(view)
}

/// Loads the page at `address` and shows it in an interactive window until
/// closed. Supports clickable `<a href>` links, scrollable containers,
/// `Alt+Left`/`Alt+Right` Back/Forward history, `F5` reload, keyboard/wheel
/// scrolling, and `Escape` to close.
pub fn show(_client: &Client, address: &str, options: &WindowOptions) -> Result<(), String> {
    if cfg!(not(windows)) {
        return Err(
            "interactive --window mode is currently supported on Windows; use --remote-debugging-port or --png on Unix".into(),
        );
    }
    let mut session = BrowserSession::new(DEFAULT_USER_AGENT).map_err(|e| e.to_string())?;
    session.set_scripting(options.scripting.then(|| crate::Scripting {
        user_agent: DEFAULT_USER_AGENT.into(),
        viewport: (options.width, options.height),
        ..crate::Scripting::default()
    }));
    show_session(&mut session, address, options)
}

/// Like [`show`], using the caller's [`BrowserSession`] so HTTP cache entries,
/// cookies, and navigation history persist in `session`.
pub fn show_session(
    session: &mut BrowserSession,
    address: &str,
    options: &WindowOptions,
) -> Result<(), String> {
    if cfg!(not(windows)) {
        return Err(
            "interactive --window mode is currently supported on Windows; use --remote-debugging-port or --png on Unix".into(),
        );
    }
    mem_step("session");
    let window = Window::open(
        "Feather engine",
        options.position,
        options.width,
        options.height,
        true,
    )
    .ok_or("the window could not be opened")?;
    mem_step("window");
    let initial_page = session.navigate(address).map_err(|e| e.to_string())?;
    mem_step("loaded");
    let mut view = View::from_page(initial_page, session, &window)?;
    mem_step("drawn");
    window.set_title(&window_title(&view.page));
    view.present(&window)?;
    mem_step("presented");

    let mut last_cursor: (i32, i32) = (0, 0);
    let deadline = options.close_after.map(|after| Instant::now() + after);
    // When something last happened, and whether memory was trimmed since.
    let mut active = Instant::now();
    let mut trimmed = false;
    // Whether the page is in the background (the window minimized or
    // hidden): its videos stop decoding.
    let mut hidden = false;
    loop {
        let now_hidden = window.is_hidden();
        if now_hidden != hidden {
            hidden = now_hidden;
            if let Some(script) = view.page.script.as_mut() {
                script.set_hidden(hidden);
            }
        }
        let frames = view.script_frames;
        view.run_animations(session, &window)?;
        view.send_animation_events();
        if let Some(next) = view.run_scripts(session, &window)? {
            view = show_page(next, session, &window)?;
            active = Instant::now();
            trimmed = false;
        } else if view.script_frames != frames {
            active = Instant::now();
            trimmed = false;
        }
        if !trimmed && active.elapsed() >= IDLE_TRIM_AFTER {
            mem_step("idle, before trim");
            if let Some(script) = view.page.script.as_ref() {
                script.release_compile_state();
                mem_step("  compile state");
            }
            trim_idle_memory();
            trimmed = true;
            mem_step("trimmed when idle");
        }
        let wait = match deadline {
            Some(deadline) => {
                let left = deadline.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    if mem_report_on() {
                        mem_release_report(view, session);
                    }
                    return Ok(());
                }
                Some(left)
            }
            None => None,
        };
        // Script's next timer or animation frame wakes the loop too, and
        // so does the time to trim memory.
        let idle = (!trimmed).then(|| IDLE_TRIM_AFTER.saturating_sub(active.elapsed()));
        let animation = view.cache.animation_wakeup();
        let wait = [wait, view.script_wakeup(), idle, animation]
            .into_iter()
            .flatten()
            .min();
        let Some(event) = window.next_event(wait) else {
            continue;
        };
        // Painting the same picture again is not activity.
        if event != Event::Paint {
            active = Instant::now();
            trimmed = false;
        }
        let page_step = view.height() * 0.875;
        match event {
            Event::Paint => view.present(&window)?,
            Event::Resize { .. } | Event::Scale => {
                let (width, height) = window.client_size();
                let scale = window.scale();
                let surface = &view.drawn.surface;
                let unchanged = (surface.width(), surface.height()) == (width, height)
                    && surface.scale() == scale;
                if width > 0 && height > 0 && !unchanged {
                    let opts = window_options(&window);
                    if let Some(script) = view.page.script.as_mut() {
                        script.set_viewport((opts.width, opts.height));
                    }
                    view.drawn = session
                        .render_interactive(
                            &view.page,
                            &opts,
                            &mut view.cache,
                            &view.interaction,
                            None,
                        )
                        .map_err(|error| error.to_string())?;
                    if let Some(script) = view.page.script.as_mut() {
                        script.sync_rendered(&view.page.document, &view.drawn);
                    }
                    view.clamp_container_scrolls();
                    let furthest = (view.drawn.layout.size().1 - view.height()).max(0.0);
                    view.scroll = view.scroll.clamp(0.0, furthest);
                    view.repaint(&window)?;
                }
            }
            Event::MouseMove { x, y } => {
                last_cursor = (x, y);
                view.update_hover_cursor(x, y, &window);
                let pointer = view.pointer(x, y, 0, Modifiers::default());
                let outcome = view
                    .interaction
                    .pointer(&mut view.page, PointerKind::Move, &pointer);
                if let Some(next) = view.apply(outcome, session, &window)? {
                    view = show_page(next, session, &window)?;
                }
            }
            Event::MouseDown {
                x,
                y,
                button,
                modifiers,
            } => {
                last_cursor = (x, y);
                let pointer = view.pointer(x, y, button, modifiers);
                let outcome = view
                    .interaction
                    .pointer(&mut view.page, PointerKind::Down, &pointer);
                if let Some(next) = view.apply(outcome, session, &window)? {
                    view = show_page(next, session, &window)?;
                }
            }
            Event::MouseUp {
                x,
                y,
                button,
                modifiers,
            } => {
                last_cursor = (x, y);
                let pointer = view.pointer(x, y, button, modifiers);
                let outcome = view
                    .interaction
                    .pointer(&mut view.page, PointerKind::Up, &pointer);
                if let Some(next) = view.apply(outcome, session, &window)? {
                    view = show_page(next, session, &window)?;
                }
            }
            Event::Char(ch) => {
                let mut buffer = [0u8; 4];
                let text = ch.encode_utf8(&mut buffer);
                let outcome = view
                    .interaction
                    .typed(&mut view.page, text, Modifiers::default());
                if let Some(next) = view.apply(outcome, session, &window)? {
                    view = show_page(next, session, &window)?;
                }
            }
            Event::KeyUp { key, modifiers } => {
                let key = Key {
                    vk: key,
                    modifiers,
                    ..Key::default()
                };
                let outcome = view.interaction.key_up(&mut view.page, &key);
                if let Some(next) = view.apply(outcome, session, &window)? {
                    view = show_page(next, session, &window)?;
                }
            }
            Event::Wheel(turned) => {
                if let Some(next) =
                    view.wheel_at(turned, last_cursor.0, last_cursor.1, session, &window)?
                {
                    view = show_page(next, session, &window)?;
                    continue;
                }
                view.update_hover_cursor(last_cursor.0, last_cursor.1, &window);
            }
            Event::WheelAt { delta, x, y } => {
                last_cursor = (x, y);
                if let Some(next) = view.wheel_at(delta, x, y, session, &window)? {
                    view = show_page(next, session, &window)?;
                    continue;
                }
                view.update_hover_cursor(x, y, &window);
            }
            Event::KeyAlt { key } => match key {
                // Alt+Left: Back
                0x25 => {
                    if let Some(Ok(prev_page)) = session.go_back()
                        && let Ok(prev_view) = View::from_page(prev_page, session, &window)
                    {
                        view = prev_view;
                        window.set_title(&window_title(&view.page));
                        window.set_hand_cursor(false);
                        view.present(&window)?;
                    }
                }
                // Alt+Right: Forward
                0x27 => {
                    if let Some(Ok(next_page)) = session.go_forward()
                        && let Ok(next_view) = View::from_page(next_page, session, &window)
                    {
                        view = next_view;
                        window.set_title(&window_title(&view.page));
                        window.set_hand_cursor(false);
                        view.present(&window)?;
                    }
                }
                _ => {}
            },
            Event::Key {
                key,
                shift,
                ctrl,
                meta,
                repeat,
            } => {
                let input = Key {
                    vk: key,
                    repeat,
                    modifiers: Modifiers {
                        shift,
                        ctrl,
                        alt: false,
                        meta,
                    },
                    ..Key::default()
                };
                let (outcome, handled) = view.interaction.key(&mut view.page, &input);
                if let Some(next) = view.apply(outcome, session, &window)? {
                    view = show_page(next, session, &window)?;
                    continue;
                }
                if handled {
                    continue;
                }
                match key {
                    0x1B => return Ok(()),
                    0x26 => view.scroll_to(view.scroll - ARROW_STEP, &window)?,
                    0x28 => view.scroll_to(view.scroll + ARROW_STEP, &window)?,
                    0x21 => view.scroll_to(view.scroll - page_step, &window)?,
                    0x22 | 0x20 => view.scroll_to(view.scroll + page_step, &window)?,
                    0x24 => view.scroll_to(0.0, &window)?,
                    0x23 => view.scroll_to(f32::MAX, &window)?,
                    0x74 => {
                        if let Some(Ok(reloaded_page)) = session.reload() {
                            view = View::from_page(reloaded_page, session, &window)?;
                            window.set_title(&window_title(&view.page));
                            window.set_hand_cursor(false);
                            view.present(&window)?;
                        }
                    }
                    _ => {}
                }
            }
            Event::Close => return Ok(()),
        }
    }
}
