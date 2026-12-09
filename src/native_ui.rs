//! Safe Rust wrapper around the pure-Win32 native browser toolbar, Start Page,
//! and Settings panel in `native/toolbar_host.cpp`.
//!
//! Used by **Feather Lite** (`--engine feather --native-ui`) so the browser
//! spawns **zero** `msedgewebview2.exe` processes (~2 MiB UI overhead instead
//! of ~84 MiB).

use std::ffi::c_void;
use std::ptr::NonNull;

use tao::event_loop::EventLoopProxy;
use tao::platform::windows::WindowExtWindows;
use tao::window::Window;

use crate::Ev;

mod ffi {
    use std::ffi::c_void;

    #[repr(C)]
    pub struct FeatherToolbarHost {
        _private: [u8; 0],
    }

    #[repr(C)]
    pub struct FeatherToolbarTabDesc {
        pub id: u32,
        pub title_utf8: *const u8,
        pub title_len: usize,
        pub state: i32,
        pub loading: i32,
        pub audible: i32,
    }

    #[repr(C)]
    pub struct FeatherToolbarBookmarkDesc {
        pub title_utf8: *const u8,
        pub title_len: usize,
        pub url_utf8: *const u8,
        pub url_len: usize,
    }

    #[repr(C)]
    pub struct FeatherToolbarStr {
        pub utf8: *const u8,
        pub len: usize,
    }

    #[repr(C)]
    pub struct FeatherToolbarState {
        pub tabs: *const FeatherToolbarTabDesc,
        pub tab_count: usize,
        pub active_tab_id: u32,
        pub url_utf8: *const u8,
        pub url_len: usize,
        pub search_url_utf8: *const u8,
        pub search_url_len: usize,
        pub status_utf8: *const u8,
        pub status_len: usize,
        pub bookmarks: *const FeatherToolbarBookmarkDesc,
        pub bookmark_count: usize,
        pub suggestions: *const FeatherToolbarStr,
        pub suggestion_count: usize,
        pub blank: i32,
        pub settings_open: i32,
        pub find_open: i32,
        pub is_bookmarked: i32,
        pub can_back: i32,
        pub can_forward: i32,
        pub loading: i32,
        pub blocker_enabled: i32,
        pub restore_session: i32,
        pub is_webview2: i32,
        pub find_current: u32,
        pub find_total: u32,
        pub zoom_pct: u32,
        pub blocked_tab: u32,
        pub blocked_total: u64,
        pub memory_mb: f64,
        pub commit_mb: f64,
        pub process_count: u32,
        pub suspend_secs: u64,
        pub discard_secs: u64,
        pub budget_mb: u64,
    }

    pub const FEATHER_TAB_ACTIVE: i32 = 0;
    pub const FEATHER_TAB_BACKGROUND: i32 = 1;
    pub const FEATHER_TAB_SLEEPING: i32 = 2;
    pub const FEATHER_TAB_UNLOADED: i32 = 3;

    pub type FeatherToolbarUiCallback =
        unsafe extern "C" fn(user_data: *mut c_void, utf8_json: *const u8, utf8_len: usize);

    unsafe extern "C" {
        pub fn feather_toolbar_create(
            parent_hwnd: *mut c_void,
            x: i32,
            y: i32,
            width: i32,
            height: i32,
            callback: FeatherToolbarUiCallback,
            user_data: *mut c_void,
        ) -> *mut FeatherToolbarHost;
        pub fn feather_toolbar_destroy(host: *mut FeatherToolbarHost);
        pub fn feather_toolbar_set_bounds(
            host: *mut FeatherToolbarHost,
            x: i32,
            y: i32,
            width: i32,
            height: i32,
        );
        pub fn feather_toolbar_set_visible(host: *mut FeatherToolbarHost, visible: i32);
        pub fn feather_toolbar_focus(host: *mut FeatherToolbarHost);
        pub fn feather_toolbar_focus_address(host: *mut FeatherToolbarHost);
        pub fn feather_toolbar_focus_find(host: *mut FeatherToolbarHost);
        pub fn feather_toolbar_set_state(
            host: *mut FeatherToolbarHost,
            state: *const FeatherToolbarState,
        );
    }
}

pub struct NativeTabSummary<'a> {
    pub id: u32,
    pub title: &'a str,
    pub state: &'a str,
    pub loading: bool,
    pub audible: bool,
}

pub struct NativeBookmarkSummary<'a> {
    pub title: &'a str,
    pub url: &'a str,
}

pub struct NativeToolbarSnapshot<'a> {
    pub tabs: &'a [NativeTabSummary<'a>],
    pub active_tab_id: u32,
    pub url: &'a str,
    pub search_url: &'a str,
    pub status_msg: &'a str,
    pub bookmarks: &'a [NativeBookmarkSummary<'a>],
    pub suggestions: &'a [String],
    pub blank: bool,
    pub settings_open: bool,
    pub find_open: bool,
    pub is_bookmarked: bool,
    pub can_back: bool,
    pub can_forward: bool,
    pub loading: bool,
    pub blocker_enabled: bool,
    pub restore_session: bool,
    pub is_webview2: bool,
    pub find_current: u32,
    pub find_total: u32,
    pub zoom_pct: u32,
    pub blocked_tab: u32,
    pub blocked_total: u64,
    pub memory_mb: f64,
    pub commit_mb: f64,
    pub process_count: u32,
    pub suspend_secs: u64,
    pub discard_secs: u64,
    pub budget_mb: u64,
}

struct CallbackState {
    proxy: EventLoopProxy<Ev>,
}

unsafe extern "C" fn toolbar_ui_trampoline(
    user_data: *mut c_void,
    utf8_json: *const u8,
    utf8_len: usize,
) {
    if user_data.is_null() || utf8_json.is_null() || utf8_len == 0 {
        return;
    }
    // SAFETY: `user_data` points to `Box<CallbackState>` owned by `NativeToolbar`,
    // which destroys the HWND before freeing `CallbackState`.
    let state = unsafe { &*user_data.cast::<CallbackState>() };
    // SAFETY: `utf8_json` points to `utf8_len` readable bytes for this call.
    let slice = unsafe { std::slice::from_raw_parts(utf8_json, utf8_len) };
    if let Ok(msg) = std::str::from_utf8(slice) {
        let _ = state.proxy.send_event(Ev::Ui(msg.to_owned()));
    }
}

fn map_tab_state(state: &str) -> i32 {
    match state {
        "active" => ffi::FEATHER_TAB_ACTIVE,
        "sleeping" => ffi::FEATHER_TAB_SLEEPING,
        "unloaded" => ffi::FEATHER_TAB_UNLOADED,
        _ => ffi::FEATHER_TAB_BACKGROUND,
    }
}

/// Owned Win32 child HWND implementing Feather Lite's zero-WebView2 toolbar,
/// Start Page, and Settings panel.
pub struct NativeToolbar {
    raw: NonNull<ffi::FeatherToolbarHost>,
    // Destroyed strictly AFTER `feather_toolbar_destroy` in `Drop`.
    _callback_state: Box<CallbackState>,
}

impl NativeToolbar {
    pub fn create(
        window: &Window,
        width: u32,
        height: u32,
        proxy: EventLoopProxy<Ev>,
    ) -> Result<Self, String> {
        let mut callback_state = Box::new(CallbackState { proxy });
        let user_data: *mut c_void = (&mut *callback_state as *mut CallbackState).cast();
        let parent_hwnd = window.hwnd() as *mut c_void;
        let w = i32::try_from(width).unwrap_or(i32::MAX);
        let h = i32::try_from(height).unwrap_or(i32::MAX);

        // SAFETY: `parent_hwnd` is a live top-level Win32 HWND and `callback_state`
        // outlives the C++ toolbar host (destroyed first in `Drop`).
        let raw = unsafe {
            ffi::feather_toolbar_create(
                parent_hwnd,
                0,
                0,
                w,
                h,
                toolbar_ui_trampoline,
                user_data,
            )
        };
        let Some(raw) = NonNull::new(raw) else {
            return Err("failed to create native Win32 toolbar window".to_owned());
        };
        Ok(Self {
            raw,
            _callback_state: callback_state,
        })
    }

    pub fn set_bounds(&self, x: i32, y: i32, width: u32, height: u32) {
        let w = i32::try_from(width).unwrap_or(i32::MAX);
        let h = i32::try_from(height).unwrap_or(i32::MAX);
        // SAFETY: `self.raw` is live until `Drop`.
        unsafe { ffi::feather_toolbar_set_bounds(self.raw.as_ptr(), x, y, w, h) };
    }

    pub fn set_visible(&self, visible: bool) {
        // SAFETY: `self.raw` is live until `Drop`.
        unsafe { ffi::feather_toolbar_set_visible(self.raw.as_ptr(), i32::from(visible)) };
    }

    pub fn focus(&self) {
        // SAFETY: `self.raw` is live until `Drop`.
        unsafe { ffi::feather_toolbar_focus(self.raw.as_ptr()) };
    }

    pub fn focus_address(&self) {
        // SAFETY: `self.raw` is live until `Drop`.
        unsafe { ffi::feather_toolbar_focus_address(self.raw.as_ptr()) };
    }

    pub fn focus_find(&self) {
        // SAFETY: `self.raw` is live until `Drop`.
        unsafe { ffi::feather_toolbar_focus_find(self.raw.as_ptr()) };
    }

    pub fn push_state(&self, snap: &NativeToolbarSnapshot<'_>) {
        let descriptors: Vec<ffi::FeatherToolbarTabDesc> = snap
            .tabs
            .iter()
            .map(|t| ffi::FeatherToolbarTabDesc {
                id: t.id,
                title_utf8: t.title.as_ptr(),
                title_len: t.title.len(),
                state: map_tab_state(t.state),
                loading: i32::from(t.loading),
                audible: i32::from(t.audible),
            })
            .collect();
        let bookmark_descs: Vec<ffi::FeatherToolbarBookmarkDesc> = snap
            .bookmarks
            .iter()
            .map(|b| ffi::FeatherToolbarBookmarkDesc {
                title_utf8: b.title.as_ptr(),
                title_len: b.title.len(),
                url_utf8: b.url.as_ptr(),
                url_len: b.url.len(),
            })
            .collect();
        let suggestion_descs: Vec<ffi::FeatherToolbarStr> = snap
            .suggestions
            .iter()
            .map(|s| ffi::FeatherToolbarStr {
                utf8: s.as_ptr(),
                len: s.len(),
            })
            .collect();

        let state = ffi::FeatherToolbarState {
            tabs: descriptors.as_ptr(),
            tab_count: descriptors.len(),
            active_tab_id: snap.active_tab_id,
            url_utf8: snap.url.as_ptr(),
            url_len: snap.url.len(),
            search_url_utf8: snap.search_url.as_ptr(),
            search_url_len: snap.search_url.len(),
            status_utf8: snap.status_msg.as_ptr(),
            status_len: snap.status_msg.len(),
            bookmarks: bookmark_descs.as_ptr(),
            bookmark_count: bookmark_descs.len(),
            suggestions: suggestion_descs.as_ptr(),
            suggestion_count: suggestion_descs.len(),
            blank: i32::from(snap.blank),
            settings_open: i32::from(snap.settings_open),
            find_open: i32::from(snap.find_open),
            is_bookmarked: i32::from(snap.is_bookmarked),
            can_back: i32::from(snap.can_back),
            can_forward: i32::from(snap.can_forward),
            loading: i32::from(snap.loading),
            blocker_enabled: i32::from(snap.blocker_enabled),
            restore_session: i32::from(snap.restore_session),
            is_webview2: i32::from(snap.is_webview2),
            find_current: snap.find_current,
            find_total: snap.find_total,
            zoom_pct: snap.zoom_pct,
            blocked_tab: snap.blocked_tab,
            blocked_total: snap.blocked_total,
            memory_mb: snap.memory_mb,
            commit_mb: snap.commit_mb,
            process_count: snap.process_count,
            suspend_secs: snap.suspend_secs,
            discard_secs: snap.discard_secs,
            budget_mb: snap.budget_mb,
        };
        // SAFETY: `self.raw` is live and all referenced slices stay alive for the call.
        unsafe { ffi::feather_toolbar_set_state(self.raw.as_ptr(), &state) };
    }
}

impl Drop for NativeToolbar {
    fn drop(&mut self) {
        // SAFETY: Destroys HWND before `_callback_state` drops.
        unsafe { ffi::feather_toolbar_destroy(self.raw.as_ptr()) };
    }
}
