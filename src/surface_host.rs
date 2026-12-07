//! Safe Rust wrapper around the Win32 child HWND framebuffer host in
//! `native/surface_host.cpp`.
//!
//! In `--engine feather` mode, this lightweight child window sits below
//! Feather's 80px toolbar, receives straight-alpha RGBA8888 frames directly
//! from the active [`crate::feather_tab::FeatherTab`] (zero PNG encoding),
//! paints them via GDI `StretchDIBits`, updates the Win32 cursor from
//! [`feather_viewer::TabCursor`], and forwards mouse, wheel, keyboard, and
//! text-input events to the `tao` event loop.

use std::cell::Cell;
use std::ffi::c_void;
use std::ptr::NonNull;

use feather_viewer::{Modifiers, TabCursor};
use tao::event_loop::EventLoopProxy;
use tao::platform::windows::WindowExtWindows;
use tao::window::Window;

use crate::Ev;

/// CSS pixels scrolled per standard Windows mouse-wheel detent (`WHEEL_DELTA = 120`).
const WHEEL_STEP_CSS: f32 = 100.0;

mod ffi {
    use std::ffi::c_void;

    #[repr(C)]
    pub struct FeatherSurfaceHost {
        _private: [u8; 0],
    }

    #[repr(C)]
    #[derive(Clone, Copy, Debug, Default)]
    pub struct FeatherSurfaceEvent {
        pub kind: u32,
        pub x: i32,
        pub y: i32,
        pub a: i32,
        pub b: i32,
        pub c: i32,
    }

    pub const FEATHER_SURFACE_MOUSE_MOVE: u32 = 1;
    pub const FEATHER_SURFACE_MOUSE_DOWN: u32 = 2;
    pub const FEATHER_SURFACE_MOUSE_UP: u32 = 3;
    pub const FEATHER_SURFACE_WHEEL: u32 = 4;
    pub const FEATHER_SURFACE_KEY_DOWN: u32 = 5;
    pub const FEATHER_SURFACE_KEY_UP: u32 = 6;
    pub const FEATHER_SURFACE_CHAR: u32 = 7;

    pub const FEATHER_MOD_SHIFT: i32 = 1;
    pub const FEATHER_MOD_CTRL: i32 = 2;
    pub const FEATHER_MOD_ALT: i32 = 4;
    pub const FEATHER_MOD_META: i32 = 8;

    pub const FEATHER_CURSOR_DEFAULT: i32 = 0;
    pub const FEATHER_CURSOR_POINTER: i32 = 1;
    pub const FEATHER_CURSOR_TEXT: i32 = 2;

    pub type FeatherSurfaceCallback =
        unsafe extern "C" fn(user_data: *mut c_void, event: *const FeatherSurfaceEvent);

    unsafe extern "C" {
        pub fn feather_surface_create(
            parent_hwnd: *mut c_void,
            x: i32,
            y: i32,
            width: i32,
            height: i32,
            visible: i32,
            callback: FeatherSurfaceCallback,
            user_data: *mut c_void,
        ) -> *mut FeatherSurfaceHost;
        pub fn feather_surface_destroy(host: *mut FeatherSurfaceHost);
        pub fn feather_surface_set_bounds(
            host: *mut FeatherSurfaceHost,
            x: i32,
            y: i32,
            width: i32,
            height: i32,
        );
        pub fn feather_surface_set_visible(host: *mut FeatherSurfaceHost, visible: i32);
        pub fn feather_surface_focus(host: *mut FeatherSurfaceHost);
        pub fn feather_surface_set_cursor(host: *mut FeatherSurfaceHost, cursor: i32);
        pub fn feather_surface_upload_rgba(
            host: *mut FeatherSurfaceHost,
            width: u32,
            height: u32,
            rgba: *const u8,
            rgba_len: usize,
        ) -> i32;
        pub fn feather_surface_clear(host: *mut FeatherSurfaceHost);
    }
}

/// Input event forwarded from [`SurfaceHost`]'s Win32 child window to `App`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SurfaceEvent {
    MouseMove {
        x: i32,
        y: i32,
        modifiers: Modifiers,
    },
    MouseDown {
        x: i32,
        y: i32,
        button: u16,
        modifiers: Modifiers,
    },
    MouseUp {
        x: i32,
        y: i32,
        button: u16,
        modifiers: Modifiers,
    },
    Wheel {
        x: i32,
        y: i32,
        delta_x: f32,
        delta_y: f32,
        modifiers: Modifiers,
    },
    KeyDown {
        vk: u32,
        modifiers: Modifiers,
        repeat: bool,
    },
    KeyUp {
        vk: u32,
        modifiers: Modifiers,
    },
    Char {
        ch: char,
        modifiers: Modifiers,
    },
}

struct CallbackState {
    proxy: EventLoopProxy<Ev>,
    pending_high_surrogate: Cell<Option<u16>>,
}

fn decode_modifiers(bits: i32) -> Modifiers {
    Modifiers {
        shift: bits & ffi::FEATHER_MOD_SHIFT != 0,
        ctrl: bits & ffi::FEATHER_MOD_CTRL != 0,
        alt: bits & ffi::FEATHER_MOD_ALT != 0,
        meta: bits & ffi::FEATHER_MOD_META != 0,
    }
}

fn decode_utf16_unit(pending: &Cell<Option<u16>>, unit: u16) -> Option<char> {
    if (0xD800..0xDC00).contains(&unit) {
        pending.set(Some(unit));
        return None;
    }
    let decoded = match pending.take() {
        Some(high) if (0xDC00..0xE000).contains(&unit) => char::decode_utf16([high, unit]).next(),
        _ => char::decode_utf16([unit]).next(),
    };
    match decoded {
        Some(Ok(ch)) => Some(ch),
        _ => None,
    }
}

unsafe extern "C" fn surface_event_trampoline(
    user_data: *mut c_void,
    raw: *const ffi::FeatherSurfaceEvent,
) {
    if user_data.is_null() || raw.is_null() {
        return;
    }
    // SAFETY: `user_data` points to the live `Box<CallbackState>` owned by
    // `SurfaceHost`, which destroys the HWND before freeing `CallbackState`.
    let state = unsafe { &*user_data.cast::<CallbackState>() };
    // SAFETY: `raw` is a valid stack-allocated event passed by `surface_host.cpp`.
    let ev = unsafe { *raw };
    let modifiers = decode_modifiers(ev.b);

    let mapped = match ev.kind {
        ffi::FEATHER_SURFACE_MOUSE_MOVE => SurfaceEvent::MouseMove {
            x: ev.x,
            y: ev.y,
            modifiers,
        },
        ffi::FEATHER_SURFACE_MOUSE_DOWN => SurfaceEvent::MouseDown {
            x: ev.x,
            y: ev.y,
            button: ev.a.max(0) as u16,
            modifiers,
        },
        ffi::FEATHER_SURFACE_MOUSE_UP => SurfaceEvent::MouseUp {
            x: ev.x,
            y: ev.y,
            button: ev.a.max(0) as u16,
            modifiers,
        },
        ffi::FEATHER_SURFACE_WHEEL => {
            let steps = ev.a as f32 / 120.0 * WHEEL_STEP_CSS;
            let (delta_x, delta_y) = if ev.c != 0 {
                (steps, 0.0)
            } else {
                (0.0, -steps)
            };
            SurfaceEvent::Wheel {
                x: ev.x,
                y: ev.y,
                delta_x,
                delta_y,
                modifiers,
            }
        }
        ffi::FEATHER_SURFACE_KEY_DOWN => SurfaceEvent::KeyDown {
            vk: ev.a.max(0) as u32,
            modifiers,
            repeat: ev.c != 0,
        },
        ffi::FEATHER_SURFACE_KEY_UP => SurfaceEvent::KeyUp {
            vk: ev.a.max(0) as u32,
            modifiers,
        },
        ffi::FEATHER_SURFACE_CHAR => {
            let unit = (ev.a & 0xFFFF) as u16;
            let Some(ch) = decode_utf16_unit(&state.pending_high_surrogate, unit) else {
                return;
            };
            SurfaceEvent::Char { ch, modifiers }
        }
        _ => return,
    };

    let _ = state.proxy.send_event(Ev::Surface(mapped));
}

/// Owned Win32 child HWND hosting Feather engine RGBA8888 frames.
pub struct SurfaceHost {
    raw: NonNull<ffi::FeatherSurfaceHost>,
    // Kept alive until after `feather_surface_destroy` finishes in `Drop`.
    _callback_state: Box<CallbackState>,
}

impl SurfaceHost {
    /// Creates a child framebuffer window inside `window` at physical bounds
    /// `(x, y, width, height)`.
    pub fn create(
        window: &Window,
        x: i32,
        y: i32,
        width: u32,
        height: u32,
        visible: bool,
        proxy: EventLoopProxy<Ev>,
    ) -> Result<Self, String> {
        let mut callback_state = Box::new(CallbackState {
            proxy,
            pending_high_surrogate: Cell::new(None),
        });
        let user_data: *mut c_void = (&mut *callback_state as *mut CallbackState).cast();
        let parent_hwnd = window.hwnd() as *mut c_void;
        let w = i32::try_from(width).unwrap_or(i32::MAX);
        let h = i32::try_from(height).unwrap_or(i32::MAX);

        // SAFETY: `parent_hwnd` is a live top-level Win32 HWND, and `user_data`
        // points into `callback_state` which outlives `raw` (destroyed first in `Drop`).
        let raw = unsafe {
            ffi::feather_surface_create(
                parent_hwnd,
                x,
                y,
                w,
                h,
                i32::from(visible),
                surface_event_trampoline,
                user_data,
            )
        };
        let Some(raw) = NonNull::new(raw) else {
            return Err("failed to create Win32 framebuffer surface child window".to_owned());
        };
        Ok(Self {
            raw,
            _callback_state: callback_state,
        })
    }

    /// Repositions and resizes the child window in physical pixels.
    pub fn set_bounds(&self, x: i32, y: i32, width: u32, height: u32) {
        let w = i32::try_from(width).unwrap_or(i32::MAX);
        let h = i32::try_from(height).unwrap_or(i32::MAX);
        // SAFETY: `self.raw` is live until `Drop`.
        unsafe { ffi::feather_surface_set_bounds(self.raw.as_ptr(), x, y, w, h) };
    }

    /// Shows or hides the child window.
    pub fn set_visible(&self, visible: bool) {
        // SAFETY: `self.raw` is live until `Drop`.
        unsafe { ffi::feather_surface_set_visible(self.raw.as_ptr(), i32::from(visible)) };
    }

    /// Gives Win32 keyboard focus to the child window.
    pub fn focus(&self) {
        // SAFETY: `self.raw` is live until `Drop`.
        unsafe { ffi::feather_surface_focus(self.raw.as_ptr()) };
    }

    /// Updates the Win32 mouse cursor displayed over the content area.
    pub fn set_cursor(&self, cursor: TabCursor) {
        let code = match cursor {
            TabCursor::Default => ffi::FEATHER_CURSOR_DEFAULT,
            TabCursor::Pointer => ffi::FEATHER_CURSOR_POINTER,
            TabCursor::Text => ffi::FEATHER_CURSOR_TEXT,
        };
        // SAFETY: `self.raw` is live until `Drop`.
        unsafe { ffi::feather_surface_set_cursor(self.raw.as_ptr(), code) };
    }

    /// Uploads a tightly packed RGBA8888 framebuffer (`rgba.len() == width * height * 4`)
    /// directly into the surface's top-down BGRA32 buffer and schedules repaint.
    pub fn upload_rgba(&self, width: u32, height: u32, rgba: &[u8]) -> bool {
        // SAFETY: `self.raw` is live and `rgba` is readable for `rgba.len()` bytes.
        unsafe {
            ffi::feather_surface_upload_rgba(
                self.raw.as_ptr(),
                width,
                height,
                rgba.as_ptr(),
                rgba.len(),
            ) != 0
        }
    }

    /// Clears the current framebuffer (showing a clean blank background).
    pub fn clear(&self) {
        // SAFETY: `self.raw` is live until `Drop`.
        unsafe { ffi::feather_surface_clear(self.raw.as_ptr()) };
    }
}

impl Drop for SurfaceHost {
    fn drop(&mut self) {
        // Destroy the Win32 HWND first so no WndProc callback can touch
        // `_callback_state` while or after it is freed.
        // SAFETY: `self.raw` came from `feather_surface_create` and is destroyed once.
        unsafe { ffi::feather_surface_destroy(self.raw.as_ptr()) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_utf16_bmp_and_surrogate_pairs() {
        let pending = Cell::new(None);
        assert_eq!(decode_utf16_unit(&pending, 'A' as u16), Some('A'));
        // U+1F600 (😀) = D83D DE00
        assert_eq!(decode_utf16_unit(&pending, 0xD83D), None);
        assert_eq!(decode_utf16_unit(&pending, 0xDE00), Some('\u{1F600}'));
        // Lone low surrogate is safely ignored.
        assert_eq!(decode_utf16_unit(&pending, 0xDE00), None);
    }

    #[test]
    fn decodes_modifier_bitmask() {
        let mods = decode_modifiers(ffi::FEATHER_MOD_CTRL | ffi::FEATHER_MOD_SHIFT);
        assert!(mods.ctrl);
        assert!(mods.shift);
        assert!(!mods.alt);
        assert!(!mods.meta);
    }
}
