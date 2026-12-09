//! Single-instance IPC (per profile `data_dir`) and Win32 Save-As file dialog.
//!
//! When a user clicks an external link or launches a second copy of the same
//! Feather edition, [`try_forward_to_existing`] forwards the URLs over
//! `WM_COPYDATA` to the already-running instance so they open cleanly as new
//! tabs instead of racing on `session.json`. Distinct editions (Lite vs Full)
//! and isolated `FEATHER_DATA_DIR` test/benchmark profiles have distinct keys
//! so they run side-by-side without interfering.

use std::ffi::{CString, c_char, c_void};
use std::path::{Path, PathBuf};
use std::ptr::NonNull;

use tao::event_loop::EventLoopProxy;
use tao::platform::windows::WindowExtWindows;
use tao::window::Window;

use crate::Ev;

mod ffi {
    use std::ffi::{c_char, c_void};

    #[repr(C)]
    pub struct FeatherSingleInstance {
        _private: [u8; 0],
    }

    pub type FeatherSingleInstanceCallback =
        unsafe extern "C" fn(user_data: *mut c_void, payload_utf8: *const u8, payload_len: usize);

    unsafe extern "C" {
        pub fn feather_single_instance_try_forward(
            key_utf8: *const c_char,
            payload_utf8: *const c_char,
            payload_len: usize,
        ) -> i32;
        pub fn feather_single_instance_create(
            key_utf8: *const c_char,
            main_hwnd: *mut c_void,
            callback: FeatherSingleInstanceCallback,
            user_data: *mut c_void,
        ) -> *mut FeatherSingleInstance;
        pub fn feather_single_instance_destroy(handle: *mut FeatherSingleInstance);
        pub fn feather_save_file_dialog(
            owner_hwnd: *mut c_void,
            default_name_utf8: *const u8,
            name_len: usize,
            out_path_utf8: *mut u8,
            out_cap: usize,
            out_len: *mut usize,
        ) -> i32;
    }
}

/// Computes a deterministic ASCII IPC key for `data_dir` (case-insensitive on Windows).
pub fn instance_key(data_dir: &Path) -> String {
    let norm = data_dir
        .to_string_lossy()
        .replace('/', "\\")
        .trim_end_matches('\\')
        .to_ascii_lowercase();
    let mut hash: u64 = 14695981039346656037;
    for b in norm.as_bytes() {
        hash ^= u64::from(*b);
        hash = hash.wrapping_mul(1099511628211);
    }
    format!("FeatherIpc_{hash:016x}")
}

/// Encodes CLI URLs as newline-separated UTF-8 for `WM_COPYDATA` transport.
pub fn encode_urls(urls: &[String]) -> String {
    urls.iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

/// Decodes a newline-separated `WM_COPYDATA` URL payload.
pub fn decode_urls(payload: &str) -> Vec<String> {
    payload
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_owned)
        .collect()
}

/// Attempts to forward `urls` to an already-running instance sharing `data_dir`.
/// Returns `true` if forwarded cleanly (caller should exit 0).
pub fn try_forward_to_existing(data_dir: &Path, urls: &[String]) -> bool {
    let key = instance_key(data_dir);
    let Ok(key_c) = CString::new(key) else {
        return false;
    };
    let payload = encode_urls(urls);
    // SAFETY: `key_c` is NUL-terminated and `payload` stays alive for the synchronous call.
    unsafe {
        ffi::feather_single_instance_try_forward(
            key_c.as_ptr(),
            payload.as_ptr().cast::<c_char>(),
            payload.len(),
        ) != 0
    }
}

struct CallbackState {
    proxy: EventLoopProxy<Ev>,
}

unsafe extern "C" fn ipc_trampoline(
    user_data: *mut c_void,
    payload_utf8: *const u8,
    payload_len: usize,
) {
    if user_data.is_null() {
        return;
    }
    // SAFETY: `user_data` points to `Box<CallbackState>` dropped strictly after HWND destruction.
    let state = unsafe { &*user_data.cast::<CallbackState>() };
    if payload_utf8.is_null() || payload_len == 0 {
        let _ = state.proxy.send_event(Ev::Wake);
        return;
    }
    // SAFETY: `payload_utf8` is readable for `payload_len` bytes during `WM_COPYDATA`.
    let bytes = unsafe { std::slice::from_raw_parts(payload_utf8, payload_len) };
    if let Ok(text) = std::str::from_utf8(bytes) {
        let urls = decode_urls(text);
        if urls.is_empty() {
            let _ = state.proxy.send_event(Ev::Wake);
        } else {
            for url in urls {
                let _ = state.proxy.send_event(Ev::OpenTab(url));
            }
        }
    }
}

/// Owned hidden IPC listener that receives forwarded links from second launches.
pub struct SingleInstanceGuard {
    raw: NonNull<ffi::FeatherSingleInstance>,
    _callback_state: Box<CallbackState>,
}

impl SingleInstanceGuard {
    pub fn register(data_dir: &Path, window: &Window, proxy: EventLoopProxy<Ev>) -> Option<Self> {
        let key = instance_key(data_dir);
        let key_c = CString::new(key).ok()?;
        let mut callback_state = Box::new(CallbackState { proxy });
        let user_data: *mut c_void = (&mut *callback_state as *mut CallbackState).cast();
        let main_hwnd = window.hwnd() as *mut c_void;
        // SAFETY: `key_c` is NUL-terminated; `callback_state` outlives `raw` in `Drop`.
        let raw = unsafe {
            ffi::feather_single_instance_create(
                key_c.as_ptr(),
                main_hwnd,
                ipc_trampoline,
                user_data,
            )
        };
        let raw = NonNull::new(raw)?;
        Some(Self {
            raw,
            _callback_state: callback_state,
        })
    }
}

impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        // SAFETY: Destroys IPC window before `_callback_state` drops.
        unsafe { ffi::feather_single_instance_destroy(self.raw.as_ptr()) };
    }
}

/// Prompts the user with a native Windows Save-As dialog pre-filled with
/// `default_name` inside the user's Downloads folder.
pub fn prompt_save_file(window: &Window, default_name: &str) -> Option<PathBuf> {
    let mut out = vec![0u8; 4096];
    let mut out_len: usize = 0;
    let owner = window.hwnd() as *mut c_void;
    // SAFETY: All pointers and lengths are valid for the synchronous Win32 dialog call.
    let ok = unsafe {
        ffi::feather_save_file_dialog(
            owner,
            default_name.as_ptr(),
            default_name.len(),
            out.as_mut_ptr(),
            out.len(),
            &mut out_len,
        )
    };
    if ok == 0 || out_len == 0 || out_len > out.len() {
        return None;
    }
    let path_str = std::str::from_utf8(&out[..out_len]).ok()?;
    Some(PathBuf::from(path_str))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn instance_key_distinguishes_editions_and_normalizes_case() {
        let lite_a = instance_key(Path::new(r"C:\Users\Alice\AppData\Local\Feather Lite"));
        let lite_b = instance_key(Path::new("c:/users/alice/appdata/local/feather lite\\"));
        let full = instance_key(Path::new(r"C:\Users\Alice\AppData\Local\Feather Full"));
        assert_eq!(lite_a, lite_b);
        assert_ne!(lite_a, full);
        assert!(lite_a.starts_with("FeatherIpc_"));
    }

    #[test]
    fn url_payload_round_trips_cleanly() {
        let urls = vec![
            "https://example.com".to_owned(),
            "  ".to_owned(),
            "https://rust-lang.org/learn".to_owned(),
        ];
        let encoded = encode_urls(&urls);
        assert_eq!(
            decode_urls(&encoded),
            vec![
                "https://example.com".to_owned(),
                "https://rust-lang.org/learn".to_owned()
            ]
        );
        assert!(decode_urls("").is_empty());
    }
}
