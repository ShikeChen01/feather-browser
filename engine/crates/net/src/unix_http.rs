//! Native Linux and macOS HTTP/HTTPS backend over dynamically loaded `libcurl`.
//!
//! `libcurl` is resolved at runtime via `dlopen` (`libcurl.so.4` on Linux,
//! `/usr/lib/libcurl.4.dylib` on macOS) with zero compile-time `-dev` headers
//! and zero extra Cargo runtime dependencies. TLS, the OS certificate store,
//! proxy settings, HTTP/2, redirects, and gzip/deflate decompression come from
//! the system's `libcurl`.
//!
//! Each request or [`StreamingResponse`](crate::StreamingResponse) drives its
//! own `CURLM` multi handle on the caller's thread with `curl_multi_poll`, and
//! [`CancelToken::cancel`](crate::CancelToken::cancel) unblocks any in-flight
//! wait immediately via `curl_multi_wakeup` plus `CURLOPT_XFERINFOFUNCTION`.

use std::collections::VecDeque;
use std::ffi::{CStr, CString, c_char, c_int, c_long, c_uint, c_void};
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use crate::{
    BodySink, DEFAULT_ACCEPT_HEADER, Error, FEATHER_NET_MEMORY, FEATHER_NET_OK,
    FEATHER_NET_TOO_LARGE, Redirects, Request, Response, find_header, is_redirect_status,
    is_valid_header_value, is_valid_http_token, parse_charset, parse_content_length, parse_headers,
    parse_media_type, status_text,
};

/// Upper bound on captured response header block size (512 KiB) to prevent OOM
/// on hostile servers sending unbounded headers.
const MAX_HEADER_BLOCK: usize = 512 * 1024;

/// High-water mark for buffered streaming body bytes before asking `libcurl`
/// to pause receiving (`CURL_WRITEFUNC_PAUSE`) for TCP backpressure.
const STREAM_BUFFER_HIGH_WATER: usize = 256 * 1024;

/// Default connect timeout in milliseconds (matches WinHTTP's 15s connect timeout).
const CONNECT_TIMEOUT_MS: c_long = 15_000;

/// Maximum redirects when `Redirects::Follow` is selected.
const MAX_REDIRECTS: c_long = 20;

/// Portable POSIX ENOMEM fallback code used when allocation fails.
const ERRNO_ENOMEM: u32 = 12;

// ----- dlopen / dlsym FFI -----

const RTLD_NOW: c_int = 2;
#[cfg(target_os = "macos")]
const RTLD_LOCAL: c_int = 4;
#[cfg(not(target_os = "macos"))]
const RTLD_LOCAL: c_int = 0;

unsafe extern "C" {
    fn dlopen(filename: *const c_char, flag: c_int) -> *mut c_void;
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
    fn dlclose(handle: *mut c_void) -> c_int;
}

// ----- libcurl ABI definitions (stable across libcurl 7.x and 8.x) -----

#[repr(C)]
pub(crate) struct Curl {
    _private: [u8; 0],
}

#[repr(C)]
struct CurlM {
    _private: [u8; 0],
}

#[repr(C)]
struct CurlSlist {
    _private: [u8; 0],
}

#[repr(C)]
union CurlMsgData {
    whatever: *mut c_void,
    result: c_int,
}

#[repr(C)]
struct CurlMsg {
    msg: c_int,
    easy_handle: *mut Curl,
    data: CurlMsgData,
}

const CURL_GLOBAL_DEFAULT: c_long = 3;

const CURLE_OK: c_int = 0;
const CURLE_UNSUPPORTED_PROTOCOL: c_int = 1;
const CURLE_URL_MALFORMAT: c_int = 3;
const CURLE_COULDNT_RESOLVE_PROXY: c_int = 5;
const CURLE_COULDNT_RESOLVE_HOST: c_int = 6;
const CURLE_COULDNT_CONNECT: c_int = 7;
const CURLE_OUT_OF_MEMORY: c_int = 27;
const CURLE_OPERATION_TIMEDOUT: c_int = 28;
const CURLE_SSL_CONNECT_ERROR: c_int = 35;
const CURLE_ABORTED_BY_CALLBACK: c_int = 42;
const CURLE_UNKNOWN_OPTION: c_int = 48;
const CURLE_SSL_ENGINE_NOTFOUND: c_int = 53;
const CURLE_SSL_ENGINE_SETFAILED: c_int = 54;
const CURLE_SSL_CERTPROBLEM: c_int = 58;
const CURLE_SSL_CIPHER: c_int = 59;
const CURLE_PEER_FAILED_VERIFICATION: c_int = 60;
const CURLE_AGAIN: c_int = 81;
const CURLE_SSL_ISSUER_ERROR: c_int = 83;
const CURLE_SSL_PINNEDPUBKEYNOTMATCH: c_int = 90;
const CURLE_SSL_INVALIDCERTSTATUS: c_int = 91;
const CURLE_SSL_CLIENTCERT: c_int = 98;

const CURLM_OK: c_int = 0;
const CURLMSG_DONE: c_int = 1;

const CURL_WRITEFUNC_PAUSE: usize = 0x1000_0001;
const CURLPAUSE_CONT: c_int = 0;

const CURLPROTO_HTTP: c_long = 1 << 0;
const CURLPROTO_HTTPS: c_long = 1 << 1;

const CURL_HTTP_VERSION_1_1: c_long = 2;

const CURLOPT_WRITEDATA: c_int = 10_001;
const CURLOPT_URL: c_int = 10_002;
const CURLOPT_POSTFIELDS: c_int = 10_015;
const CURLOPT_USERAGENT: c_int = 10_018;
const CURLOPT_HTTPHEADER: c_int = 10_023;
const CURLOPT_HEADERDATA: c_int = 10_029;
const CURLOPT_CUSTOMREQUEST: c_int = 10_036;
const CURLOPT_XFERINFODATA: c_int = 10_057;
const CURLOPT_ACCEPT_ENCODING: c_int = 10_102;
const CURLOPT_PROTOCOLS_STR: c_int = 10_318;
const CURLOPT_REDIR_PROTOCOLS_STR: c_int = 10_319;

const CURLOPT_NOPROGRESS: c_int = 43;
const CURLOPT_NOBODY: c_int = 44;
const CURLOPT_POST: c_int = 47;
const CURLOPT_FOLLOWLOCATION: c_int = 52;
const CURLOPT_SSL_VERIFYPEER: c_int = 64;
const CURLOPT_MAXREDIRS: c_int = 68;
const CURLOPT_SSL_VERIFYHOST: c_int = 81;
const CURLOPT_HTTP_VERSION: c_int = 84;
const CURLOPT_NOSIGNAL: c_int = 99;
const CURLOPT_UNRESTRICTED_AUTH: c_int = 105;
const CURLOPT_CONNECT_ONLY: c_int = 141;
const CURLOPT_CONNECTTIMEOUT_MS: c_int = 156;
const CURLOPT_PROTOCOLS: c_int = 181;
const CURLOPT_REDIR_PROTOCOLS: c_int = 182;

const CURLOPT_WRITEFUNCTION: c_int = 20_011;
const CURLOPT_HEADERFUNCTION: c_int = 20_079;
const CURLOPT_XFERINFOFUNCTION: c_int = 20_219;

const CURLOPT_POSTFIELDSIZE_LARGE: c_int = 30_120;

const CURLINFO_EFFECTIVE_URL: c_int = 0x10_0001;
const CURLINFO_RESPONSE_CODE: c_int = 0x20_0002;
const CURLINFO_ACTIVESOCKET: c_int = 0x50_002c;

type CurlGlobalInitFn = unsafe extern "C" fn(c_long) -> c_int;
type CurlEasyInitFn = unsafe extern "C" fn() -> *mut Curl;
type CurlEasyCleanupFn = unsafe extern "C" fn(*mut Curl);
// Variadic signatures are required by C ABI (especially macOS aarch64).
type CurlEasySetoptFn = unsafe extern "C" fn(*mut Curl, c_int, ...) -> c_int;
type CurlEasyGetinfoFn = unsafe extern "C" fn(*mut Curl, c_int, ...) -> c_int;
type CurlEasyPerformFn = unsafe extern "C" fn(*mut Curl) -> c_int;
type CurlEasyPauseFn = unsafe extern "C" fn(*mut Curl, c_int) -> c_int;
type CurlEasySendFn = unsafe extern "C" fn(*mut Curl, *const c_void, usize, *mut usize) -> c_int;
type CurlEasyRecvFn = unsafe extern "C" fn(*mut Curl, *mut c_void, usize, *mut usize) -> c_int;

type CurlMultiInitFn = unsafe extern "C" fn() -> *mut CurlM;
type CurlMultiCleanupFn = unsafe extern "C" fn(*mut CurlM) -> c_int;
type CurlMultiAddHandleFn = unsafe extern "C" fn(*mut CurlM, *mut Curl) -> c_int;
type CurlMultiRemoveHandleFn = unsafe extern "C" fn(*mut CurlM, *mut Curl) -> c_int;
type CurlMultiPerformFn = unsafe extern "C" fn(*mut CurlM, *mut c_int) -> c_int;
type CurlMultiWaitFn =
    unsafe extern "C" fn(*mut CurlM, *mut c_void, c_uint, c_int, *mut c_int) -> c_int;
type CurlMultiPollFn =
    unsafe extern "C" fn(*mut CurlM, *mut c_void, c_uint, c_int, *mut c_int) -> c_int;
type CurlMultiWakeupFn = unsafe extern "C" fn(*mut CurlM) -> c_int;
type CurlMultiInfoReadFn = unsafe extern "C" fn(*mut CurlM, *mut c_int) -> *mut CurlMsg;

type CurlSlistAppendFn = unsafe extern "C" fn(*mut CurlSlist, *const c_char) -> *mut CurlSlist;
type CurlSlistFreeAllFn = unsafe extern "C" fn(*mut CurlSlist);

type WriteCallbackFn = unsafe extern "C" fn(*const u8, usize, usize, *mut c_void) -> usize;
type XferInfoCallbackFn = unsafe extern "C" fn(*mut c_void, i64, i64, i64, i64) -> c_int;

pub(crate) struct CurlApi {
    _dl_handle: *mut c_void,
    easy_init: CurlEasyInitFn,
    easy_cleanup: CurlEasyCleanupFn,
    easy_setopt: CurlEasySetoptFn,
    easy_getinfo: CurlEasyGetinfoFn,
    easy_perform: CurlEasyPerformFn,
    easy_pause: CurlEasyPauseFn,
    easy_send: CurlEasySendFn,
    easy_recv: CurlEasyRecvFn,
    multi_init: CurlMultiInitFn,
    multi_cleanup: CurlMultiCleanupFn,
    multi_add_handle: CurlMultiAddHandleFn,
    multi_remove_handle: CurlMultiRemoveHandleFn,
    multi_perform: CurlMultiPerformFn,
    multi_wait: CurlMultiWaitFn,
    multi_poll: Option<CurlMultiPollFn>,
    multi_wakeup: Option<CurlMultiWakeupFn>,
    multi_info_read: CurlMultiInfoReadFn,
    slist_append: CurlSlistAppendFn,
    slist_free_all: CurlSlistFreeAllFn,
}

// SAFETY: `CurlApi` only holds immutable function pointers loaded from `libcurl`
// after `curl_global_init`, which is safe to share across threads.
unsafe impl Send for CurlApi {}
// SAFETY: all fields are immutable function pointers and a process-lifetime handle.
unsafe impl Sync for CurlApi {}

/// Resolves a symbol from `handle` and transmutes it to function pointer `T`.
///
/// # Safety
/// `T` must be a function pointer type matching the exact C ABI of `name` in `libcurl`.
unsafe fn load_sym<T>(handle: *mut c_void, name: &[u8]) -> Option<T> {
    debug_assert_eq!(name.last(), Some(&0));
    // SAFETY: `handle` is a valid `dlopen` handle and `name` is NUL-terminated.
    let ptr = unsafe { dlsym(handle, name.as_ptr().cast::<c_char>()) };
    if ptr.is_null() {
        return None;
    }
    // SAFETY: caller guarantees `T` matches the exact C function signature of `name`,
    // and POSIX guarantees `dlsym` function pointers round-trip through `*mut c_void`.
    Some(unsafe { std::mem::transmute_copy(&ptr) })
}

fn load_curl_api() -> Result<CurlApi, u32> {
    #[cfg(target_os = "macos")]
    const CANDIDATES: &[&[u8]] = &[
        b"/usr/lib/libcurl.4.dylib\0",
        b"libcurl.4.dylib\0",
        b"libcurl.dylib\0",
    ];
    #[cfg(not(target_os = "macos"))]
    const CANDIDATES: &[&[u8]] = &[b"libcurl.so.4\0", b"libcurl.so\0", b"libcurl-gnutls.so.4\0"];

    let mut handle = ptr::null_mut();
    for &soname in CANDIDATES {
        // SAFETY: `soname` is a static NUL-terminated string.
        handle = unsafe { dlopen(soname.as_ptr().cast::<c_char>(), RTLD_NOW | RTLD_LOCAL) };
        if !handle.is_null() {
            break;
        }
    }
    if handle.is_null() {
        return Err(1);
    }

    // SAFETY: every symbol signature below matches libcurl's public C ABI.
    let loaded = unsafe {
        let global_init: Option<CurlGlobalInitFn> = load_sym(handle, b"curl_global_init\0");
        let easy_init: Option<CurlEasyInitFn> = load_sym(handle, b"curl_easy_init\0");
        let easy_cleanup: Option<CurlEasyCleanupFn> = load_sym(handle, b"curl_easy_cleanup\0");
        let easy_setopt: Option<CurlEasySetoptFn> = load_sym(handle, b"curl_easy_setopt\0");
        let easy_getinfo: Option<CurlEasyGetinfoFn> = load_sym(handle, b"curl_easy_getinfo\0");
        let easy_perform: Option<CurlEasyPerformFn> = load_sym(handle, b"curl_easy_perform\0");
        let easy_pause: Option<CurlEasyPauseFn> = load_sym(handle, b"curl_easy_pause\0");
        let easy_send: Option<CurlEasySendFn> = load_sym(handle, b"curl_easy_send\0");
        let easy_recv: Option<CurlEasyRecvFn> = load_sym(handle, b"curl_easy_recv\0");
        let multi_init: Option<CurlMultiInitFn> = load_sym(handle, b"curl_multi_init\0");
        let multi_cleanup: Option<CurlMultiCleanupFn> = load_sym(handle, b"curl_multi_cleanup\0");
        let multi_add_handle: Option<CurlMultiAddHandleFn> =
            load_sym(handle, b"curl_multi_add_handle\0");
        let multi_remove_handle: Option<CurlMultiRemoveHandleFn> =
            load_sym(handle, b"curl_multi_remove_handle\0");
        let multi_perform: Option<CurlMultiPerformFn> = load_sym(handle, b"curl_multi_perform\0");
        let multi_wait: Option<CurlMultiWaitFn> = load_sym(handle, b"curl_multi_wait\0");
        let multi_poll: Option<CurlMultiPollFn> = load_sym(handle, b"curl_multi_poll\0");
        let multi_wakeup: Option<CurlMultiWakeupFn> = load_sym(handle, b"curl_multi_wakeup\0");
        let multi_info_read: Option<CurlMultiInfoReadFn> =
            load_sym(handle, b"curl_multi_info_read\0");
        let slist_append: Option<CurlSlistAppendFn> = load_sym(handle, b"curl_slist_append\0");
        let slist_free_all: Option<CurlSlistFreeAllFn> = load_sym(handle, b"curl_slist_free_all\0");

        match (
            global_init,
            easy_init,
            easy_cleanup,
            easy_setopt,
            easy_getinfo,
            easy_perform,
            easy_pause,
            easy_send,
            easy_recv,
            multi_init,
            multi_cleanup,
            multi_add_handle,
            multi_remove_handle,
            multi_perform,
            multi_wait,
            multi_info_read,
            slist_append,
            slist_free_all,
        ) {
            (
                Some(global_init),
                Some(easy_init),
                Some(easy_cleanup),
                Some(easy_setopt),
                Some(easy_getinfo),
                Some(easy_perform),
                Some(easy_pause),
                Some(easy_send),
                Some(easy_recv),
                Some(multi_init),
                Some(multi_cleanup),
                Some(multi_add_handle),
                Some(multi_remove_handle),
                Some(multi_perform),
                Some(multi_wait),
                Some(multi_info_read),
                Some(slist_append),
                Some(slist_free_all),
            ) => Some((
                global_init,
                CurlApi {
                    _dl_handle: handle,
                    easy_init,
                    easy_cleanup,
                    easy_setopt,
                    easy_getinfo,
                    easy_perform,
                    easy_pause,
                    easy_send,
                    easy_recv,
                    multi_init,
                    multi_cleanup,
                    multi_add_handle,
                    multi_remove_handle,
                    multi_perform,
                    multi_wait,
                    multi_poll,
                    multi_wakeup,
                    multi_info_read,
                    slist_append,
                    slist_free_all,
                },
            )),
            _ => None,
        }
    };

    let Some((global_init, api)) = loaded else {
        // SAFETY: `handle` came from `dlopen` and has not been closed yet.
        unsafe { dlclose(handle) };
        return Err(2);
    };

    // SAFETY: invoked once inside `OnceLock` initialization before any curl handle is created.
    let rc = unsafe { global_init(CURL_GLOBAL_DEFAULT) };
    if rc != CURLE_OK {
        // SAFETY: `handle` came from `dlopen` and failed global initialization.
        unsafe { dlclose(handle) };
        return Err(rc as u32);
    }

    Ok(api)
}

pub(crate) fn curl_api() -> Result<&'static CurlApi, u32> {
    static API: OnceLock<Result<CurlApi, u32>> = OnceLock::new();
    match API.get_or_init(load_curl_api) {
        Ok(api) => Ok(api),
        Err(code) => Err(*code),
    }
}

// ----- Cancellation token -----

static NEXT_OP_ID: AtomicU64 = AtomicU64::new(1);

struct ActiveMulti {
    id: u64,
    multi: *mut CurlM,
    wakeup: Option<CurlMultiWakeupFn>,
}

// SAFETY: `curl_multi_wakeup` is explicitly documented by libcurl as thread-safe
// to call from any thread while the `CURLM*` handle is alive; `CancelRegistration`
// always removes the entry under `CancelInner::active` before cleaning up `multi`.
unsafe impl Send for ActiveMulti {}

struct CancelInner {
    canceled: AtomicBool,
    active: Mutex<Vec<ActiveMulti>>,
}

#[derive(Clone)]
pub(crate) struct UnixCancelToken {
    inner: Arc<CancelInner>,
}

impl UnixCancelToken {
    pub(crate) fn new() -> Self {
        Self {
            inner: Arc::new(CancelInner {
                canceled: AtomicBool::new(false),
                active: Mutex::new(Vec::new()),
            }),
        }
    }

    pub(crate) fn cancel(&self) {
        let mut active = self
            .inner
            .active
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        self.inner.canceled.store(true, Ordering::Release);
        for entry in active.drain(..) {
            if let Some(wakeup) = entry.wakeup {
                // SAFETY: `entry.multi` is live while stored in `active` because
                // `CancelRegistration::drop` acquires `active` and removes the entry
                // before `curl_multi_cleanup` is ever called.
                unsafe {
                    let _ = wakeup(entry.multi);
                }
            }
        }
    }

    pub(crate) fn is_canceled(&self) -> bool {
        self.inner.canceled.load(Ordering::Acquire)
    }

    fn attach(
        &self,
        multi: *mut CurlM,
        api: &'static CurlApi,
    ) -> Result<CancelRegistration, Error> {
        let mut active = self
            .inner
            .active
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if self.inner.canceled.load(Ordering::Acquire) {
            return Err(Error::Canceled);
        }
        let id = NEXT_OP_ID.fetch_add(1, Ordering::Relaxed);
        active.push(ActiveMulti {
            id,
            multi,
            wakeup: api.multi_wakeup,
        });
        Ok(CancelRegistration {
            inner: Arc::clone(&self.inner),
            id,
        })
    }
}

struct CancelRegistration {
    inner: Arc<CancelInner>,
    id: u64,
}

impl Drop for CancelRegistration {
    fn drop(&mut self) {
        let mut active = self
            .inner
            .active
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(pos) = active.iter().position(|entry| entry.id == self.id) {
            active.swap_remove(pos);
        }
    }
}

// ----- URL & header helpers -----

/// Validates that `url` is a syntactically well-formed `http:` or `https:` URL
/// with a non-empty host and no control characters, stripping any `#fragment`.
fn validate_and_normalize_http_url(url: &str) -> Result<String, Error> {
    if url.is_empty()
        || url.contains('\0')
        || url.contains('\r')
        || url.contains('\n')
        || url.bytes().any(|b| b < 0x20 || b == 0x7F)
    {
        return Err(Error::InvalidUrl);
    }

    let without_fragment = url.split('#').next().unwrap_or(url);
    let (scheme, rest) = without_fragment
        .split_once("://")
        .ok_or(Error::InvalidUrl)?;
    if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
        return Err(Error::InvalidUrl);
    }

    let authority_end = rest.find(['/', '?']).unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    if authority.is_empty() || authority.bytes().any(|b| b.is_ascii_whitespace()) {
        return Err(Error::InvalidUrl);
    }

    // Strip optional userinfo (`user:pass@`).
    let hostport = authority.rsplit_once('@').map_or(authority, |(_, hp)| hp);
    if hostport.is_empty() {
        return Err(Error::InvalidUrl);
    }

    if let Some(after_bracket) = hostport.strip_prefix('[') {
        let (ipv6, tail) = after_bracket.split_once(']').ok_or(Error::InvalidUrl)?;
        if ipv6.is_empty() {
            return Err(Error::InvalidUrl);
        }
        if !tail.is_empty() {
            let port_str = tail.strip_prefix(':').ok_or(Error::InvalidUrl)?;
            if port_str.is_empty() || port_str.parse::<u16>().is_err() {
                return Err(Error::InvalidUrl);
            }
        }
    } else if let Some((host, port_str)) = hostport.rsplit_once(':')
        && (host.is_empty() || port_str.is_empty() || port_str.parse::<u16>().is_err())
    {
        return Err(Error::InvalidUrl);
    }

    Ok(without_fragment.to_string())
}

fn map_curl_error(code: c_int, headers_arrived: bool) -> Error {
    let code_u32 = code as u32;
    match code {
        CURLE_UNSUPPORTED_PROTOCOL | CURLE_URL_MALFORMAT => Error::InvalidUrl,
        CURLE_SSL_CONNECT_ERROR
        | CURLE_SSL_ENGINE_NOTFOUND
        | CURLE_SSL_ENGINE_SETFAILED
        | CURLE_SSL_CERTPROBLEM
        | CURLE_SSL_CIPHER
        | CURLE_PEER_FAILED_VERIFICATION
        | CURLE_SSL_ISSUER_ERROR
        | CURLE_SSL_PINNEDPUBKEYNOTMATCH
        | CURLE_SSL_INVALIDCERTSTATUS
        | CURLE_SSL_CLIENTCERT => Error::Insecure { code: code_u32 },
        CURLE_COULDNT_RESOLVE_PROXY | CURLE_COULDNT_RESOLVE_HOST | CURLE_COULDNT_CONNECT => {
            Error::Connect { code: code_u32 }
        }
        CURLE_OPERATION_TIMEDOUT => {
            if headers_arrived {
                Error::Transfer { code: code_u32 }
            } else {
                Error::Connect { code: code_u32 }
            }
        }
        CURLE_OUT_OF_MEMORY => Error::System { code: code_u32 },
        _ => Error::Transfer { code: code_u32 },
    }
}

// ----- Per-transfer callback state -----

enum BodyMode {
    Buffered(BodySink),
    Streaming {
        pending: VecDeque<u8>,
        total_received: u64,
        max_body: u64,
        paused: bool,
    },
}

struct TransferState {
    mode: BodyMode,
    follow_redirects: bool,
    headers_block: String,
    current_status: u16,
    saw_location: bool,
    headers_ready: bool,
    skipping_redirect_body: bool,
    exceeded_max_body: bool,
    oom: bool,
    cancel: Option<Arc<CancelInner>>,
}

impl TransferState {
    fn is_canceled(&self) -> bool {
        self.cancel
            .as_ref()
            .is_some_and(|c| c.canceled.load(Ordering::Acquire))
    }

    fn on_header_line(&mut self, bytes: &[u8]) -> bool {
        if self.is_canceled() {
            return false;
        }
        let line = String::from_utf8_lossy(bytes);
        if line.starts_with("HTTP/") {
            self.headers_block.clear();
            self.current_status = line
                .split_whitespace()
                .nth(1)
                .and_then(|s| s.parse::<u16>().ok())
                .unwrap_or(0);
            self.saw_location = false;
            self.headers_ready = false;
            self.skipping_redirect_body = false;
            let normalized_len = line.len() + usize::from(!line.ends_with("\r\n"));
            if self.headers_block.len() + normalized_len > MAX_HEADER_BLOCK
                || self.headers_block.try_reserve(normalized_len).is_err()
            {
                self.oom = true;
                return false;
            }
            if line.ends_with("\r\n") {
                self.headers_block.push_str(&line);
            } else {
                self.headers_block
                    .push_str(line.trim_end_matches(['\r', '\n']));
                self.headers_block.push_str("\r\n");
            }
            return true;
        }

        if line == "\r\n" || line == "\n" {
            if (100..200).contains(&self.current_status) {
                // Interim 1xx response: wait for the next status line.
                return true;
            }
            if self.follow_redirects && is_redirect_status(self.current_status) && self.saw_location
            {
                self.skipping_redirect_body = true;
            } else {
                self.headers_ready = true;
                self.skipping_redirect_body = false;
            }
            return true;
        }

        if let Some((name, _)) = line.split_once(':')
            && name.trim().eq_ignore_ascii_case("location")
        {
            self.saw_location = true;
        }

        // Normalize bare LF to CRLF so `parse_headers` splits uniformly.
        let normalized_len = line.len() + usize::from(!line.ends_with("\r\n"));
        if self.headers_block.len() + normalized_len > MAX_HEADER_BLOCK
            || self.headers_block.try_reserve(normalized_len).is_err()
        {
            self.oom = true;
            return false;
        }
        if line.ends_with("\r\n") {
            self.headers_block.push_str(&line);
        } else {
            self.headers_block
                .push_str(line.trim_end_matches(['\r', '\n']));
            self.headers_block.push_str("\r\n");
        }
        true
    }

    fn on_body_chunk(&mut self, chunk: &[u8]) -> usize {
        if self.is_canceled() {
            return 0;
        }
        if chunk.is_empty() {
            return 0;
        }
        if self.skipping_redirect_body {
            // Discard 3xx redirect response bodies before libcurl follows Location.
            return chunk.len();
        }
        self.headers_ready = true;

        match &mut self.mode {
            BodyMode::Buffered(sink) => match sink.push_chunk(chunk) {
                FEATHER_NET_OK => chunk.len(),
                code if code == FEATHER_NET_TOO_LARGE as i32 => {
                    self.exceeded_max_body = true;
                    0
                }
                code if code == FEATHER_NET_MEMORY as i32 => {
                    self.oom = true;
                    0
                }
                _ => {
                    self.oom = true;
                    0
                }
            },
            BodyMode::Streaming {
                pending,
                total_received,
                max_body,
                paused,
            } => {
                if pending.len() >= STREAM_BUFFER_HIGH_WATER {
                    *paused = true;
                    return CURL_WRITEFUNC_PAUSE;
                }
                let remaining = max_body.saturating_sub(*total_received);
                let chunk_len_u64 = chunk.len() as u64;
                let to_copy = chunk_len_u64.min(remaining) as usize;
                if to_copy > 0 {
                    if pending.try_reserve(to_copy).is_err() {
                        self.oom = true;
                        return 0;
                    }
                    pending.extend(&chunk[..to_copy]);
                    *total_received = total_received.saturating_add(to_copy as u64);
                }
                if chunk_len_u64 > remaining {
                    self.exceeded_max_body = true;
                    // Return 0 (not equal to chunk.len()) to abort curl immediately.
                    return 0;
                }
                chunk.len()
            }
        }
    }
}

unsafe extern "C" fn curl_header_cb(
    ptr: *const u8,
    size: usize,
    nmemb: usize,
    userdata: *mut c_void,
) -> usize {
    let Some(total) = size.checked_mul(nmemb) else {
        return 0;
    };
    if total == 0 {
        return 0;
    }
    if ptr.is_null() || userdata.is_null() {
        return 0;
    }
    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        // SAFETY: `userdata` is a valid `*mut TransferState` owned by `TransferHandle`
        // for the lifetime of the curl easy handle, and `ptr` is valid for `total` bytes.
        let state = unsafe { &mut *userdata.cast::<TransferState>() };
        let slice = unsafe { std::slice::from_raw_parts(ptr, total) };
        if state.on_header_line(slice) {
            total
        } else {
            0
        }
    }));
    res.unwrap_or(0)
}

unsafe extern "C" fn curl_write_cb(
    ptr: *const u8,
    size: usize,
    nmemb: usize,
    userdata: *mut c_void,
) -> usize {
    let Some(total) = size.checked_mul(nmemb) else {
        return 0;
    };
    if total == 0 {
        return 0;
    }
    if ptr.is_null() || userdata.is_null() {
        return 0;
    }
    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        // SAFETY: `userdata` is a valid `*mut TransferState` owned by `TransferHandle`
        // for the lifetime of the curl easy handle, and `ptr` is valid for `total` bytes.
        let state = unsafe { &mut *userdata.cast::<TransferState>() };
        let slice = unsafe { std::slice::from_raw_parts(ptr, total) };
        state.on_body_chunk(slice)
    }));
    res.unwrap_or(0)
}

unsafe extern "C" fn curl_xferinfo_cb(
    clientp: *mut c_void,
    _dltotal: i64,
    _dlnow: i64,
    _ultotal: i64,
    _ulnow: i64,
) -> c_int {
    if clientp.is_null() {
        return 0;
    }
    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        // SAFETY: `clientp` is a valid `*const TransferState` for the lifetime of the
        // curl easy handle.
        let state = unsafe { &*clientp.cast::<TransferState>() };
        i32::from(state.is_canceled())
    }));
    res.unwrap_or(1)
}

// ----- Owned curl transfer handle -----

struct TransferHandle {
    api: &'static CurlApi,
    multi: *mut CurlM,
    easy: *mut Curl,
    headers_slist: *mut CurlSlist,
    state_ptr: *mut TransferState,
    _request_body: Vec<u8>,
    cancel_reg: Option<CancelRegistration>,
    transfer_done: bool,
    curl_result: Option<c_int>,
}

// SAFETY: `TransferHandle` uniquely owns its `CURLM*`, `CURL*`, `curl_slist*`,
// and heap-allocated `TransferState`. The only cross-thread touch on `multi` is
// `curl_multi_wakeup` synchronized via `CancelInner::active`, which is detached
// in `close_handles` before `multi` is cleaned up.
unsafe impl Send for TransferHandle {}

impl TransferHandle {
    fn open(
        api: &'static CurlApi,
        user_agent: &str,
        request: &Request<'_>,
        redirects: Redirects,
        cancel: Option<&UnixCancelToken>,
        body_mode: BodyMode,
    ) -> Result<Self, Error> {
        if let Some(tok) = cancel
            && tok.is_canceled()
        {
            return Err(Error::Canceled);
        }

        let normalized_url = validate_and_normalize_http_url(request.url)?;
        if !is_valid_http_token(request.method) {
            return Err(Error::InvalidRequest);
        }

        let mut has_accept = false;
        let mut has_expect = false;
        let mut has_content_type = false;
        let mut has_user_agent = false;
        for &(name, value) in &request.headers {
            if !is_valid_http_token(name) || !is_valid_header_value(value) {
                return Err(Error::InvalidRequest);
            }
            if name.eq_ignore_ascii_case("accept") {
                has_accept = true;
            } else if name.eq_ignore_ascii_case("expect") {
                has_expect = true;
            } else if name.eq_ignore_ascii_case("content-type") {
                has_content_type = true;
            } else if name.eq_ignore_ascii_case("user-agent") {
                has_user_agent = true;
            }
        }

        let req_body = request.body.unwrap_or(&[]);
        if req_body.len() >= u32::MAX as usize {
            return Err(Error::InvalidRequest);
        }

        let url_cstr = CString::new(normalized_url).map_err(|_| Error::InvalidUrl)?;
        let ua_cstr = CString::new(user_agent).map_err(|_| Error::InvalidRequest)?;
        let method_cstr = CString::new(request.method).map_err(|_| Error::InvalidRequest)?;

        // Build `curl_slist` of request headers.
        let mut slist: *mut CurlSlist = ptr::null_mut();
        let append_header = |list: &mut *mut CurlSlist, line: &str| -> Result<(), Error> {
            let cstr = CString::new(line).map_err(|_| Error::InvalidRequest)?;
            // SAFETY: `cstr` is a valid NUL-terminated string; `*list` is NULL or a valid slist.
            let next = unsafe { (api.slist_append)(*list, cstr.as_ptr()) };
            if next.is_null() {
                if !(*list).is_null() {
                    // SAFETY: `*list` was returned by `curl_slist_append`.
                    unsafe { (api.slist_free_all)(*list) };
                    *list = ptr::null_mut();
                }
                return Err(Error::System { code: ERRNO_ENOMEM });
            }
            *list = next;
            Ok(())
        };

        if !has_accept {
            let default_accept = DEFAULT_ACCEPT_HEADER.trim_end_matches("\r\n");
            append_header(&mut slist, default_accept)?;
        }
        if !has_expect {
            // Suppress libcurl's automatic `Expect: 100-continue` on large bodies.
            append_header(&mut slist, "Expect:")?;
        }
        if !has_content_type && (!req_body.is_empty() || request.method == "POST") {
            // Suppress libcurl's default `application/x-www-form-urlencoded` when unspecified.
            append_header(&mut slist, "Content-Type:")?;
        }
        for &(name, value) in &request.headers {
            // In libcurl, `"Name: "` deletes a header while `"Name;"` sends an empty header.
            let line = if value.trim().is_empty() {
                format!("{name};")
            } else {
                format!("{name}: {value}")
            };
            append_header(&mut slist, &line)?;
        }

        // SAFETY: `curl_multi_init` and `curl_easy_init` require prior `curl_global_init`,
        // guaranteed by `curl_api()`.
        let multi = unsafe { (api.multi_init)() };
        let easy = unsafe { (api.easy_init)() };
        if multi.is_null() || easy.is_null() {
            if !easy.is_null() {
                // SAFETY: `easy` came from `curl_easy_init`.
                unsafe { (api.easy_cleanup)(easy) };
            }
            if !multi.is_null() {
                // SAFETY: `multi` came from `curl_multi_init`.
                unsafe { (api.multi_cleanup)(multi) };
            }
            if !slist.is_null() {
                // SAFETY: `slist` came from `curl_slist_append`.
                unsafe { (api.slist_free_all)(slist) };
            }
            return Err(Error::System { code: ERRNO_ENOMEM });
        }

        let mut owned_body = Vec::new();
        if !req_body.is_empty() {
            if owned_body.try_reserve_exact(req_body.len()).is_err() {
                // SAFETY: handles were just created and are not attached yet.
                unsafe {
                    (api.easy_cleanup)(easy);
                    (api.multi_cleanup)(multi);
                    if !slist.is_null() {
                        (api.slist_free_all)(slist);
                    }
                }
                return Err(Error::System { code: ERRNO_ENOMEM });
            }
            owned_body.extend_from_slice(req_body);
        }

        let state = Box::new(TransferState {
            mode: body_mode,
            follow_redirects: redirects == Redirects::Follow,
            headers_block: String::new(),
            current_status: 0,
            saw_location: false,
            headers_ready: false,
            skipping_redirect_body: false,
            exceeded_max_body: false,
            oom: false,
            cancel: cancel.map(|tok| Arc::clone(&tok.inner)),
        });
        let state_ptr = Box::into_raw(state);

        let mut handle = Self {
            api,
            multi,
            easy,
            headers_slist: slist,
            state_ptr,
            _request_body: owned_body,
            cancel_reg: None,
            transfer_done: false,
            curl_result: None,
        };

        // Configure `CURL*` options.
        // SAFETY: every option value type matches libcurl's documented C variadic ABI,
        // and all borrowed buffers (`_request_body`, `headers_slist`, `state_ptr`)
        // outlive `easy` (dropped after `curl_easy_cleanup` in `TransferHandle::drop`).
        unsafe {
            let setopt = api.easy_setopt;
            let check = |rc: c_int| -> Result<(), Error> {
                if rc == CURLE_OK {
                    Ok(())
                } else {
                    Err(map_curl_error(rc, false))
                }
            };

            check(setopt(easy, CURLOPT_URL, url_cstr.as_ptr()))?;
            if !has_user_agent {
                check(setopt(easy, CURLOPT_USERAGENT, ua_cstr.as_ptr()))?;
            }
            check(setopt(easy, CURLOPT_NOSIGNAL, 1 as c_long))?;
            check(setopt(easy, CURLOPT_CONNECTTIMEOUT_MS, CONNECT_TIMEOUT_MS))?;
            check(setopt(easy, CURLOPT_SSL_VERIFYPEER, 1 as c_long))?;
            check(setopt(easy, CURLOPT_SSL_VERIFYHOST, 2 as c_long))?;
            // Empty string enables all supported encodings (gzip, deflate, etc.).
            check(setopt(easy, CURLOPT_ACCEPT_ENCODING, c"".as_ptr()))?;
            // Restrict initial and redirect protocols to http/https only.
            // Prefer modern `CURLOPT_*_STR` (libcurl >= 7.85), falling back to legacy bitmask.
            if setopt(easy, CURLOPT_PROTOCOLS_STR, c"http,https".as_ptr()) == CURLE_UNKNOWN_OPTION {
                let _ = setopt(easy, CURLOPT_PROTOCOLS, CURLPROTO_HTTP | CURLPROTO_HTTPS);
            }
            if setopt(easy, CURLOPT_REDIR_PROTOCOLS_STR, c"http,https".as_ptr())
                == CURLE_UNKNOWN_OPTION
            {
                let _ = setopt(
                    easy,
                    CURLOPT_REDIR_PROTOCOLS,
                    CURLPROTO_HTTP | CURLPROTO_HTTPS,
                );
            }

            if redirects == Redirects::Follow {
                check(setopt(easy, CURLOPT_FOLLOWLOCATION, 1 as c_long))?;
                check(setopt(easy, CURLOPT_MAXREDIRS, MAX_REDIRECTS))?;
                // Match WinHTTP's documented behavior: re-send caller headers on redirects.
                check(setopt(easy, CURLOPT_UNRESTRICTED_AUTH, 1 as c_long))?;
            } else {
                check(setopt(easy, CURLOPT_FOLLOWLOCATION, 0 as c_long))?;
            }

            if !handle.headers_slist.is_null() {
                check(setopt(easy, CURLOPT_HTTPHEADER, handle.headers_slist))?;
            }

            // Configure HTTP method and optional request body.
            if request.method == "HEAD" && handle._request_body.is_empty() {
                check(setopt(easy, CURLOPT_NOBODY, 1 as c_long))?;
            } else if request.method == "GET" && handle._request_body.is_empty() {
                // Default libcurl GET.
            } else if !handle._request_body.is_empty() || request.method == "POST" {
                check(setopt(easy, CURLOPT_POST, 1 as c_long))?;
                let body_ptr = if handle._request_body.is_empty() {
                    c"".as_ptr().cast::<u8>()
                } else {
                    handle._request_body.as_ptr()
                };
                check(setopt(easy, CURLOPT_POSTFIELDS, body_ptr))?;
                check(setopt(
                    easy,
                    CURLOPT_POSTFIELDSIZE_LARGE,
                    handle._request_body.len() as i64,
                ))?;
                if request.method != "POST" {
                    check(setopt(easy, CURLOPT_CUSTOMREQUEST, method_cstr.as_ptr()))?;
                }
            } else {
                check(setopt(easy, CURLOPT_CUSTOMREQUEST, method_cstr.as_ptr()))?;
            }

            // Install header, body, and progress/cancellation callbacks.
            let write_fn: WriteCallbackFn = curl_write_cb;
            let header_fn: WriteCallbackFn = curl_header_cb;
            let xfer_fn: XferInfoCallbackFn = curl_xferinfo_cb;
            check(setopt(easy, CURLOPT_WRITEFUNCTION, write_fn))?;
            check(setopt(
                easy,
                CURLOPT_WRITEDATA,
                handle.state_ptr.cast::<c_void>(),
            ))?;
            check(setopt(easy, CURLOPT_HEADERFUNCTION, header_fn))?;
            check(setopt(
                easy,
                CURLOPT_HEADERDATA,
                handle.state_ptr.cast::<c_void>(),
            ))?;
            check(setopt(easy, CURLOPT_NOPROGRESS, 0 as c_long))?;
            check(setopt(easy, CURLOPT_XFERINFOFUNCTION, xfer_fn))?;
            check(setopt(
                easy,
                CURLOPT_XFERINFODATA,
                handle.state_ptr.cast::<c_void>(),
            ))?;

            let mrc = (api.multi_add_handle)(multi, easy);
            if mrc != CURLM_OK {
                return Err(Error::System { code: mrc as u32 });
            }
        }

        if let Some(tok) = cancel {
            handle.cancel_reg = Some(tok.attach(handle.multi, api)?);
        }

        Ok(handle)
    }

    fn is_canceled(&self) -> bool {
        // SAFETY: `self.state_ptr` is non-null and live while `self` exists, and no
        // curl call is currently running on this handle.
        unsafe { (*self.state_ptr).is_canceled() }
    }

    fn step_multi(&mut self) -> Result<c_int, Error> {
        let mut running: c_int = 0;
        // SAFETY: `self.multi` is live and uniquely owned by `&mut self`; no Rust
        // references into `self.state_ptr` are held during this C call.
        let mrc = unsafe { (self.api.multi_perform)(self.multi, &mut running) };
        if self.is_canceled() {
            return Err(Error::Canceled);
        }
        if mrc != CURLM_OK {
            return Err(Error::Transfer { code: mrc as u32 });
        }

        // Drain completed transfer messages from the multi handle.
        loop {
            let mut msgs_left: c_int = 0;
            // SAFETY: `self.multi` is live and uniquely owned by `&mut self`.
            let msg = unsafe { (self.api.multi_info_read)(self.multi, &mut msgs_left) };
            if msg.is_null() {
                break;
            }
            // SAFETY: `msg` is non-null and valid until the next `curl_multi_*` call.
            let (kind, result) = unsafe { ((*msg).msg, (*msg).data.result) };
            if kind == CURLMSG_DONE {
                self.transfer_done = true;
                self.curl_result = Some(result);
            }
        }

        if running == 0 {
            self.transfer_done = true;
        }
        Ok(running)
    }

    fn poll_multi(&mut self) -> Result<(), Error> {
        if self.is_canceled() {
            return Err(Error::Canceled);
        }
        let mut numfds: c_int = 0;
        // SAFETY: `self.multi` is live; passing NULL/0 for extra_fds is valid per libcurl API.
        let mrc = unsafe {
            if let Some(poll_fn) = self.api.multi_poll {
                // `curl_multi_wakeup` interrupts this wait immediately upon cancel.
                poll_fn(self.multi, ptr::null_mut(), 0, 1000, &mut numfds)
            } else {
                // Fallback for ancient libcurl without `curl_multi_poll`/`wakeup`.
                (self.api.multi_wait)(self.multi, ptr::null_mut(), 0, 10, &mut numfds)
            }
        };
        if self.is_canceled() {
            return Err(Error::Canceled);
        }
        if mrc != CURLM_OK {
            return Err(Error::Transfer { code: mrc as u32 });
        }
        Ok(())
    }

    fn extract_response_meta(&self, fallback_url: &str) -> (u16, String, String) {
        let mut status_long: c_long = 0;
        let mut eff_url_ptr: *const c_char = ptr::null();
        // SAFETY: `self.easy` is live; output pointers match `CURLINFO_RESPONSE_CODE`
        // (`long*`) and `CURLINFO_EFFECTIVE_URL` (`char**`).
        unsafe {
            let _ = (self.api.easy_getinfo)(
                self.easy,
                CURLINFO_RESPONSE_CODE,
                &mut status_long as *mut c_long,
            );
            let _ = (self.api.easy_getinfo)(
                self.easy,
                CURLINFO_EFFECTIVE_URL,
                &mut eff_url_ptr as *mut *const c_char,
            );
        }
        let final_url = if eff_url_ptr.is_null() {
            fallback_url.to_string()
        } else {
            // SAFETY: `eff_url_ptr` is a NUL-terminated string owned by `self.easy`.
            unsafe { CStr::from_ptr(eff_url_ptr) }
                .to_string_lossy()
                .into_owned()
        };

        // SAFETY: no curl call is active; `self.state_ptr` is valid and owned by `self`.
        let (headers_block, parsed_status) = unsafe {
            let st = &*self.state_ptr;
            (st.headers_block.clone(), st.current_status)
        };
        let status = if status_long > 0 {
            status_long as u16
        } else {
            parsed_status
        };
        (status, headers_block, final_url)
    }

    fn close_handles(&mut self) {
        // Detach from CancelToken BEFORE cleaning up `multi` so no concurrent
        // `curl_multi_wakeup` can race with `curl_multi_cleanup`.
        self.cancel_reg.take();
        if !self.multi.is_null() && !self.easy.is_null() {
            // SAFETY: both handles are valid and paired.
            unsafe {
                let _ = (self.api.multi_remove_handle)(self.multi, self.easy);
            }
        }
        if !self.easy.is_null() {
            // SAFETY: `easy` came from `curl_easy_init` and has been removed from `multi`.
            unsafe { (self.api.easy_cleanup)(self.easy) };
            self.easy = ptr::null_mut();
        }
        if !self.multi.is_null() {
            // SAFETY: `multi` came from `curl_multi_init` and is detached from cancel token.
            unsafe { (self.api.multi_cleanup)(self.multi) };
            self.multi = ptr::null_mut();
        }
        if !self.headers_slist.is_null() {
            // SAFETY: `headers_slist` came from `curl_slist_append` and `easy` is cleaned up.
            unsafe { (self.api.slist_free_all)(self.headers_slist) };
            self.headers_slist = ptr::null_mut();
        }
    }
}

impl Drop for TransferHandle {
    fn drop(&mut self) {
        self.close_handles();
        if !self.state_ptr.is_null() {
            // SAFETY: `easy` and `multi` are already destroyed above, so no curl
            // callback can access `state_ptr` again; `state_ptr` came from `Box::into_raw`.
            unsafe {
                drop(Box::from_raw(self.state_ptr));
            }
            self.state_ptr = ptr::null_mut();
        }
    }
}

// ----- Unix Client & StreamingResponse backend -----

pub(crate) struct UnixClient {
    api: &'static CurlApi,
    user_agent: Arc<str>,
}

impl UnixClient {
    pub(crate) fn new(user_agent: &str) -> Result<Self, Error> {
        let api = curl_api().map_err(|code| Error::System { code })?;
        Ok(Self {
            api,
            user_agent: Arc::from(user_agent),
        })
    }

    pub(crate) fn send_internal(
        &self,
        request: &Request<'_>,
        max_body: usize,
        redirects: Redirects,
        cancel: Option<&UnixCancelToken>,
    ) -> Result<Response, Error> {
        let mut handle = TransferHandle::open(
            self.api,
            &self.user_agent,
            request,
            redirects,
            cancel,
            BodyMode::Buffered(BodySink::new(max_body)),
        )?;

        loop {
            let running = handle.step_multi()?;
            if handle.transfer_done || running == 0 {
                break;
            }
            handle.poll_multi()?;
        }

        if handle.is_canceled() {
            return Err(Error::Canceled);
        }

        // SAFETY: transfer is complete and no curl callback is running.
        let (exceeded, oom, headers_ready) = unsafe {
            let st = &*handle.state_ptr;
            (st.exceeded_max_body, st.oom, st.headers_ready)
        };
        if exceeded {
            return Err(Error::TooLarge);
        }
        if oom {
            return Err(Error::System { code: ERRNO_ENOMEM });
        }

        let curl_code = handle.curl_result.unwrap_or(CURLE_OK);
        if curl_code != CURLE_OK {
            if curl_code == CURLE_ABORTED_BY_CALLBACK && handle.is_canceled() {
                return Err(Error::Canceled);
            }
            return Err(map_curl_error(curl_code, headers_ready));
        }

        let (status, headers_block, final_url) = handle.extract_response_meta(request.url);
        handle.close_handles();

        // SAFETY: handles are closed and no curl callback can run.
        let body = unsafe {
            let st = &mut *handle.state_ptr;
            match &mut st.mode {
                BodyMode::Buffered(sink) => std::mem::take(&mut sink.body),
                BodyMode::Streaming { .. } => Vec::new(),
            }
        };

        Ok(Response {
            url: final_url,
            status,
            status_text: status_text(&headers_block),
            headers: parse_headers(&headers_block),
            body,
        })
    }

    pub(crate) fn send_stream(
        &self,
        request: &Request<'_>,
        max_body: usize,
        redirects: Redirects,
        cancel: Option<&UnixCancelToken>,
    ) -> Result<OpenedStream, Error> {
        let mut handle = TransferHandle::open(
            self.api,
            &self.user_agent,
            request,
            redirects,
            cancel,
            BodyMode::Streaming {
                pending: VecDeque::new(),
                total_received: 0,
                max_body: max_body as u64,
                paused: false,
            },
        )?;

        loop {
            let running = handle.step_multi()?;
            // SAFETY: no curl callback is active between `step_multi` and `poll_multi`.
            let headers_ready = unsafe { (*handle.state_ptr).headers_ready };
            if headers_ready || handle.transfer_done || running == 0 {
                break;
            }
            handle.poll_multi()?;
        }

        if handle.is_canceled() {
            return Err(Error::Canceled);
        }

        // SAFETY: no curl callback is active.
        let (headers_ready, exceeded, oom) = unsafe {
            let st = &*handle.state_ptr;
            (st.headers_ready, st.exceeded_max_body, st.oom)
        };

        if !headers_ready {
            if oom {
                return Err(Error::System { code: ERRNO_ENOMEM });
            }
            let code = handle.curl_result.unwrap_or(CURLE_COULDNT_CONNECT);
            if code == CURLE_ABORTED_BY_CALLBACK && handle.is_canceled() {
                return Err(Error::Canceled);
            }
            return Err(map_curl_error(code, false));
        }

        let (status, headers_block, final_url) = handle.extract_response_meta(request.url);
        if exceeded || handle.transfer_done {
            handle.transfer_done = true;
            handle.close_handles();
        }

        let headers = parse_headers(&headers_block);
        let content_type = find_header(&headers, "content-type");
        let media_type = content_type.and_then(parse_media_type);
        let charset = content_type.and_then(parse_charset);
        let content_length = find_header(&headers, "content-length").and_then(parse_content_length);

        Ok(OpenedStream {
            stream: UnixStream {
                handle,
                failed: None,
            },
            url: final_url,
            status,
            status_text: status_text(&headers_block),
            headers,
            media_type,
            charset,
            content_length,
        })
    }
}

pub(crate) struct OpenedStream {
    pub(crate) stream: UnixStream,
    pub(crate) url: String,
    pub(crate) status: u16,
    pub(crate) status_text: String,
    pub(crate) headers: Vec<(String, String)>,
    pub(crate) media_type: Option<String>,
    pub(crate) charset: Option<String>,
    pub(crate) content_length: Option<u64>,
}

pub(crate) struct UnixStream {
    handle: TransferHandle,
    failed: Option<Error>,
}

impl UnixStream {
    pub(crate) fn read_chunk(&mut self, buf: &mut [u8]) -> Result<usize, Error> {
        if self.handle.is_canceled() {
            return Err(self.fail(Error::Canceled));
        }
        if let Some(err) = &self.failed {
            return Err(err.clone());
        }
        if buf.is_empty() {
            return Ok(0);
        }

        loop {
            // 1. Drain any already-buffered bytes first.
            let copied = self.drain_pending(buf);
            if copied > 0 {
                return Ok(copied);
            }

            // 2. Check cancellation or sticky callback errors now that pending is empty.
            if self.handle.is_canceled() {
                return Err(self.fail(Error::Canceled));
            }
            // SAFETY: no curl call is active.
            let (exceeded, oom, was_paused) = unsafe {
                let st = &mut *self.handle.state_ptr;
                let paused = match &mut st.mode {
                    BodyMode::Streaming { paused, .. } => {
                        let p = *paused;
                        *paused = false;
                        p
                    }
                    BodyMode::Buffered(_) => false,
                };
                (st.exceeded_max_body, st.oom, paused)
            };

            if exceeded {
                return Err(self.fail(Error::TooLarge));
            }
            if oom {
                return Err(self.fail(Error::System { code: ERRNO_ENOMEM }));
            }

            // 3. If transfer already finished, report final error or clean EOF.
            if self.handle.transfer_done {
                self.handle.close_handles();
                let rc = self.handle.curl_result.unwrap_or(CURLE_OK);
                if rc != CURLE_OK {
                    return Err(self.fail(map_curl_error(rc, true)));
                }
                return Ok(0);
            }

            // 4. Unpause libcurl if we paused for backpressure.
            // Note: `curl_easy_pause` may synchronously invoke `write_cb`, so re-check
            // pending bytes before polling.
            if was_paused && !self.handle.easy.is_null() {
                // SAFETY: `self.handle.easy` is live and no Rust refs to `state_ptr` are held.
                let rc = unsafe { (self.handle.api.easy_pause)(self.handle.easy, CURLPAUSE_CONT) };
                if self.handle.is_canceled() {
                    return Err(self.fail(Error::Canceled));
                }
                if rc != CURLE_OK {
                    // `curl_easy_pause` can synchronously invoke `write_cb`, which may
                    // have buffered bytes up to `max_body` and set `exceeded_max_body`/`oom`.
                    // SAFETY: no curl call is active now.
                    let (exceeded, oom) = unsafe {
                        let st = &*self.handle.state_ptr;
                        (st.exceeded_max_body, st.oom)
                    };
                    if exceeded || oom {
                        self.handle.transfer_done = true;
                        self.handle.close_handles();
                        continue;
                    }
                    return Err(self.fail(map_curl_error(rc, true)));
                }
                continue;
            }

            // 5. Pump the multi handle to receive more data.
            if let Err(err) = self.handle.step_multi() {
                return Err(self.fail(err));
            }
            if self.has_pending_or_terminal() {
                continue;
            }
            if let Err(err) = self.handle.poll_multi() {
                return Err(self.fail(err));
            }
        }
    }

    fn drain_pending(&mut self, buf: &mut [u8]) -> usize {
        // SAFETY: no curl call is active while draining `pending`.
        unsafe {
            let st = &mut *self.handle.state_ptr;
            let BodyMode::Streaming { pending, .. } = &mut st.mode else {
                return 0;
            };
            if pending.is_empty() {
                return 0;
            }
            let (first, second) = pending.as_slices();
            let n1 = first.len().min(buf.len());
            buf[..n1].copy_from_slice(&first[..n1]);
            let remaining = buf.len() - n1;
            let n2 = if remaining > 0 {
                let take = second.len().min(remaining);
                buf[n1..n1 + take].copy_from_slice(&second[..take]);
                take
            } else {
                0
            };
            let total = n1 + n2;
            pending.drain(..total);
            total
        }
    }

    fn has_pending_or_terminal(&self) -> bool {
        if self.handle.transfer_done || self.handle.is_canceled() {
            return true;
        }
        // SAFETY: no curl call is active.
        unsafe {
            let st = &*self.handle.state_ptr;
            if st.exceeded_max_body || st.oom {
                return true;
            }
            match &st.mode {
                BodyMode::Streaming { pending, .. } => !pending.is_empty(),
                BodyMode::Buffered(_) => true,
            }
        }
    }

    fn fail(&mut self, err: Error) -> Error {
        self.handle.transfer_done = true;
        self.handle.close_handles();
        self.failed = Some(err.clone());
        err
    }
}

// ----- Raw TLS transport helper for `wss://` (`CURLOPT_CONNECT_ONLY`) -----

pub(crate) enum CurlIoError {
    Again,
    Failed(u32),
}

pub(crate) struct CurlConnectOnly {
    api: &'static CurlApi,
    easy: *mut Curl,
    sockfd: c_int,
}

// SAFETY: `CurlConnectOnly` uniquely owns its `CURL*` handle; callers synchronize
// `send` and `recv` behind a mutex so concurrent OpenSSL access never happens.
unsafe impl Send for CurlConnectOnly {}

impl CurlConnectOnly {
    pub(crate) fn connect(https_url: &str, user_agent: &str) -> Result<Self, u32> {
        let api = curl_api()?;
        let url_cstr = CString::new(https_url).map_err(|_| 3u32)?;
        let ua_cstr = CString::new(user_agent).map_err(|_| 3u32)?;

        // SAFETY: `curl_api()` guarantees `curl_global_init` succeeded.
        let easy = unsafe { (api.easy_init)() };
        if easy.is_null() {
            return Err(ERRNO_ENOMEM);
        }

        // SAFETY: all option value types match libcurl's C variadic ABI; strings outlive
        // `curl_easy_perform`.
        let rc = unsafe {
            let setopt = api.easy_setopt;
            let mut rc = setopt(easy, CURLOPT_URL, url_cstr.as_ptr());
            if rc == CURLE_OK && !user_agent.is_empty() {
                rc = setopt(easy, CURLOPT_USERAGENT, ua_cstr.as_ptr());
            }
            if rc == CURLE_OK {
                rc = setopt(easy, CURLOPT_CONNECT_ONLY, 1 as c_long);
            }
            if rc == CURLE_OK {
                // Negotiate HTTP/1.1 over ALPN so RFC 6455 HTTP/1.1 Upgrade works.
                rc = setopt(easy, CURLOPT_HTTP_VERSION, CURL_HTTP_VERSION_1_1);
            }
            if rc == CURLE_OK {
                rc = setopt(easy, CURLOPT_NOSIGNAL, 1 as c_long);
            }
            if rc == CURLE_OK {
                rc = setopt(easy, CURLOPT_CONNECTTIMEOUT_MS, 10_000 as c_long);
            }
            if rc == CURLE_OK {
                rc = setopt(easy, CURLOPT_SSL_VERIFYPEER, 1 as c_long);
            }
            if rc == CURLE_OK {
                rc = setopt(easy, CURLOPT_SSL_VERIFYHOST, 2 as c_long);
            }
            if rc == CURLE_OK {
                rc = (api.easy_perform)(easy);
            }
            rc
        };

        if rc != CURLE_OK {
            // SAFETY: `easy` came from `curl_easy_init`.
            unsafe { (api.easy_cleanup)(easy) };
            return Err(rc as u32);
        }

        let mut sockfd: c_int = -1;
        // SAFETY: `CURLINFO_ACTIVESOCKET` expects `*mut curl_socket_t` (`*mut c_int` on Unix).
        let irc =
            unsafe { (api.easy_getinfo)(easy, CURLINFO_ACTIVESOCKET, &mut sockfd as *mut c_int) };
        if irc != CURLE_OK || sockfd < 0 {
            // SAFETY: `easy` came from `curl_easy_init`.
            unsafe { (api.easy_cleanup)(easy) };
            return Err(if irc != CURLE_OK { irc as u32 } else { 7 });
        }

        Ok(Self { api, easy, sockfd })
    }

    pub(crate) fn sockfd(&self) -> c_int {
        self.sockfd
    }

    pub(crate) fn send(&mut self, data: &[u8]) -> Result<usize, CurlIoError> {
        let mut sent = 0usize;
        // SAFETY: `self.easy` is connected and `data` is valid for `data.len()` bytes.
        let rc = unsafe {
            (self.api.easy_send)(
                self.easy,
                data.as_ptr().cast::<c_void>(),
                data.len(),
                &mut sent,
            )
        };
        if rc == CURLE_OK {
            Ok(sent)
        } else if rc == CURLE_AGAIN {
            Err(CurlIoError::Again)
        } else {
            Err(CurlIoError::Failed(rc as u32))
        }
    }

    pub(crate) fn recv(&mut self, buf: &mut [u8]) -> Result<usize, CurlIoError> {
        let mut recvd = 0usize;
        // SAFETY: `self.easy` is connected and `buf` is writable for `buf.len()` bytes.
        let rc = unsafe {
            (self.api.easy_recv)(
                self.easy,
                buf.as_mut_ptr().cast::<c_void>(),
                buf.len(),
                &mut recvd,
            )
        };
        if rc == CURLE_OK {
            Ok(recvd)
        } else if rc == CURLE_AGAIN {
            Err(CurlIoError::Again)
        } else {
            Err(CurlIoError::Failed(rc as u32))
        }
    }
}

impl Drop for CurlConnectOnly {
    fn drop(&mut self) {
        if !self.easy.is_null() {
            // SAFETY: `self.easy` came from `curl_easy_init` and is freed once here.
            unsafe { (self.api.easy_cleanup)(self.easy) };
            self.easy = ptr::null_mut();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn url_validation_accepts_http_and_https_and_strips_fragment() {
        assert_eq!(
            validate_and_normalize_http_url("http://127.0.0.1:8080/echo#frag").unwrap(),
            "http://127.0.0.1:8080/echo"
        );
        assert_eq!(
            validate_and_normalize_http_url("https://[::1]:443/path?a=1#sec").unwrap(),
            "https://[::1]:443/path?a=1"
        );
        assert_eq!(
            validate_and_normalize_http_url("HTTP://example.com").unwrap(),
            "HTTP://example.com"
        );
        for bad in [
            "",
            "not a url",
            "ftp://example.com/",
            "file:///etc/hosts",
            "http://",
            "https://",
            "http://[::1",
            "http://host:notaport/",
            "http://example.com/\r\nX-Inject: 1",
            "http://example.com/\0",
        ] {
            assert_eq!(
                validate_and_normalize_http_url(bad),
                Err(Error::InvalidUrl),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn curl_error_mapping_classifies_tls_connect_and_transfer() {
        assert!(matches!(
            map_curl_error(CURLE_PEER_FAILED_VERIFICATION, false),
            Error::Insecure { code: 60 }
        ));
        assert!(matches!(
            map_curl_error(CURLE_SSL_CONNECT_ERROR, false),
            Error::Insecure { code: 35 }
        ));
        assert!(matches!(
            map_curl_error(CURLE_COULDNT_CONNECT, false),
            Error::Connect { code: 7 }
        ));
        assert!(matches!(
            map_curl_error(CURLE_COULDNT_RESOLVE_HOST, false),
            Error::Connect { code: 6 }
        ));
        assert!(matches!(
            map_curl_error(CURLE_OPERATION_TIMEDOUT, false),
            Error::Connect { code: 28 }
        ));
        assert!(matches!(
            map_curl_error(CURLE_OPERATION_TIMEDOUT, true),
            Error::Transfer { code: 28 }
        ));
    }
}
