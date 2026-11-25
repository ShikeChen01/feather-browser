//! A page in a window: the viewer's own top-level window, the wheel and the
//! keys that scroll it, and laying the page out again when its size changes.
//!
//! The window itself is plain Win32 in `native/window.cpp`; this file is
//! the safe wrapper and the loop that shows a page in it.

use std::ptr::NonNull;
use std::time::{Duration, Instant};

use feather_net::Client;

use crate::{LoadError, Page, RenderOptions, Rendered, load, render, title};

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
    }

    pub const DEFAULT_POSITION: i32 = i32::MIN;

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
        pub fn fv_window_set_title(window: *mut FvWindow, title: *const u16);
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
    /// A key went down: the virtual-key code.
    Key(u32),
    /// The window moved to a display with another scale.
    Scale,
    /// The user asked to close the window.
    Close,
}

/// A top-level window that shows one picture. It belongs to the thread
/// that opened it.
pub struct Window {
    raw: NonNull<ffi::FvWindow>,
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16()
        .filter(|&unit| unit != 0)
        .chain(std::iter::once(0))
        .collect()
}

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

    /// Handles the window's pending messages and returns the next event,
    /// waiting up to `wait` for one (`None`: as long as it takes).
    pub fn next_event(&self, wait: Option<Duration>) -> Option<Event> {
        let wait_ms = match wait {
            Some(wait) => i32::try_from(wait.as_millis()).unwrap_or(i32::MAX),
            None => -1,
        };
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
                3 => Event::Wheel(event.a),
                4 => Event::Key(event.a as u32),
                5 => Event::Close,
                6 => Event::Scale,
                // An event this wrapper does not know: look for the next.
                _ => continue,
            });
        }
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        // SAFETY: `raw` came from `fv_window_open` and is closed exactly once.
        unsafe { ffi::fv_window_close(self.raw.as_ptr()) };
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
}

/// CSS pixels the page moves for one notch of the wheel or one arrow key.
const WHEEL_STEP: f32 = 100.0;
const ARROW_STEP: f32 = 40.0;

struct View {
    page: Page,
    drawn: Rendered,
    /// How far the page is scrolled down, in CSS pixels.
    scroll: f32,
}

impl View {
    fn open(client: &Client, address: &str, window: &Window) -> Result<View, String> {
        let page = load(client, address).map_err(|error: LoadError| error.to_string())?;
        let drawn = draw(&page, client, window)?;
        Ok(View {
            page,
            drawn,
            scroll: 0.0,
        })
    }

    /// The window's height in CSS pixels.
    fn height(&self) -> f32 {
        self.drawn.surface.height() as f32 / self.drawn.surface.scale()
    }

    fn scroll_to(&mut self, wanted: f32, window: &Window) -> Result<(), String> {
        let furthest = (self.drawn.layout.size().1 - self.height()).max(0.0);
        let wanted = wanted.clamp(0.0, furthest);
        if wanted != self.scroll {
            self.scroll = wanted;
            self.drawn
                .layout
                .paint(&mut self.drawn.surface, (0.0, self.scroll))
                .map_err(|error| error.to_string())?;
        }
        self.present(window)
    }

    fn present(&self, window: &Window) -> Result<(), String> {
        self.drawn
            .surface
            .present(window.hwnd(), 0, 0)
            .map_err(|error| error.to_string())
    }
}

/// Styles, lays out and paints the page for the window as it is now.
fn draw(page: &Page, client: &Client, window: &Window) -> Result<Rendered, String> {
    let (width, height) = window.client_size();
    let scale = window.scale();
    let options = RenderOptions {
        width: ((width as f32 / scale).ceil() as u32).max(1),
        height: ((height as f32 / scale).ceil() as u32).max(1),
        scale,
    };
    render(page, client, &options).map_err(|error| error.to_string())
}

/// Loads the page at `address` and shows it in a window until the window
/// is closed. The wheel, the arrow keys, Page Up, Page Down, Home, End and
/// the space bar scroll; F5 loads the page again; Escape closes.
pub fn show(client: &Client, address: &str, options: &WindowOptions) -> Result<(), String> {
    let window = Window::open(
        "Feather engine",
        options.position,
        options.width,
        options.height,
        true,
    )
    .ok_or("the window could not be opened")?;
    let mut view = View::open(client, address, &window)?;
    let name = |page: &Page| {
        let title = title(&page.document).filter(|title| !title.is_empty());
        format!(
            "{} - Feather engine",
            title.unwrap_or_else(|| page.url.href().to_string())
        )
    };
    window.set_title(&name(&view.page));
    view.present(&window)?;

    let deadline = options.close_after.map(|after| Instant::now() + after);
    loop {
        let wait = match deadline {
            Some(deadline) => {
                let left = deadline.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    return Ok(());
                }
                Some(left)
            }
            None => None,
        };
        let Some(event) = window.next_event(wait) else {
            continue;
        };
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
                    view.drawn = draw(&view.page, client, &window)?;
                    let scroll = std::mem::take(&mut view.scroll);
                    view.scroll_to(scroll, &window)?;
                }
            }
            Event::Wheel(turned) => {
                let wanted = view.scroll - turned as f32 / 120.0 * WHEEL_STEP;
                view.scroll_to(wanted, &window)?;
            }
            Event::Key(key) => match key {
                0x1B => return Ok(()),
                0x26 => view.scroll_to(view.scroll - ARROW_STEP, &window)?,
                0x28 => view.scroll_to(view.scroll + ARROW_STEP, &window)?,
                0x21 => view.scroll_to(view.scroll - page_step, &window)?,
                0x22 | 0x20 => view.scroll_to(view.scroll + page_step, &window)?,
                0x24 => view.scroll_to(0.0, &window)?,
                0x23 => view.scroll_to(f32::MAX, &window)?,
                0x74 => {
                    let address = view.page.url.href().to_string();
                    view = View::open(client, &address, &window)?;
                    window.set_title(&name(&view.page));
                    view.present(&window)?;
                }
                _ => {}
            },
            Event::Close => return Ok(()),
        }
    }
}
