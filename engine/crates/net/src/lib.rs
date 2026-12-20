//! Fetching over HTTP and HTTPS.
//!
//! The work is done by WinHTTP, so this engine carries no network stack of
//! its own: the user's proxy settings, the Windows certificate store, TLS,
//! HTTP/2, redirects and gzip/deflate all come from the operating system.
//!
//! Calls block until headers (for [`Client::send_stream`]) or the whole
//! response (for [`Client::get`], [`Client::send`], [`Client::send_with_redirects`],
//! and [`Client::send_cancellable`]) have arrived. Run them off the thread that
//! draws.
//!
//! [`Client::send`] lets WinHTTP follow redirects. A browser follows them
//! itself, hop by hop (cookies, CORS and referrer are decided per URL), so
//! [`Client::send_with_redirects`] (or [`Client::send_cancellable`] /
//! [`Client::send_stream`]) with [`Redirects::Manual`] returns every 3xx as
//! the response, with its `Location` ([`Response::location`]).
//!
//! ```no_run
//! let client = feather_net::Client::new("Feather/0.1").unwrap();
//! let response = client.get("https://example.com/").unwrap();
//! assert_eq!(response.status, 200);
//! println!("{}", response.text_lossy());
//!
//! let posted = client
//!     .send(
//!         &feather_net::Request::post("https://example.com/submit")
//!             .header("Content-Type", "text/plain")
//!             .body(b"hello"),
//!     )
//!     .unwrap();
//! assert_eq!(posted.status, 200);
//! ```

#[cfg(unix)]
mod unix_http;
#[cfg(unix)]
mod unix_ws;
mod websocket;
pub use websocket::{MAX_MESSAGE, Message, WebSocket, WebSocketError};

use std::collections::TryReserveError;
#[cfg(windows)]
use std::ffi::c_void;
use std::fmt;
use std::io;
#[cfg(windows)]
use std::sync::Arc;

/// WinHTTP's code for a certificate or TLS failure.
#[cfg(windows)]
const ERROR_WINHTTP_SECURE_FAILURE: u32 = 12175;
/// OS error code for out-of-memory (`ERROR_NOT_ENOUGH_MEMORY` on Windows, `ENOMEM` on Unix).
#[cfg(windows)]
const ERROR_NOT_ENOUGH_MEMORY: u32 = 8;
#[cfg(not(windows))]
const ERROR_NOT_ENOUGH_MEMORY: u32 = 12;

/// Default `Accept` header sent when the caller does not specify one.
const DEFAULT_ACCEPT_HEADER: &str = "Accept: text/html,application/xhtml+xml,*/*;q=0.8\r\n";

/// Largest body [`Client::get`], [`Client::send`], and [`Client::send_stream`]
/// accept unless told otherwise.
pub const DEFAULT_MAX_BODY: usize = 64 * 1024 * 1024;

const FEATHER_NET_OK: i32 = 0;
#[cfg(windows)]
const FEATHER_NET_URL: u32 = 1;
#[cfg(windows)]
const FEATHER_NET_CONNECT: u32 = 2;
#[cfg(windows)]
const FEATHER_NET_SEND: u32 = 3;
#[cfg(windows)]
const FEATHER_NET_RESPONSE: u32 = 4;
#[cfg(windows)]
const FEATHER_NET_BODY: u32 = 5;
const FEATHER_NET_TOO_LARGE: u32 = 6;
const FEATHER_NET_MEMORY: u32 = 7;
#[cfg(windows)]
const FEATHER_NET_REQUEST: u32 = 8;
#[cfg(windows)]
const FEATHER_NET_CANCELED: u32 = 9;

#[cfg(windows)]
type BodySinkFn = unsafe extern "C" fn(ctx: *mut c_void, data: *const u8, len: usize) -> i32;

#[cfg(windows)]
#[repr(C)]
struct RawRequest {
    method: *const u16,
    url: *const u16,
    headers: *const u16,
    headers_len: usize,
    body: *const u8,
    body_len: usize,
    max_body: usize,
    body_sink: Option<BodySinkFn>,
    body_sink_ctx: *mut c_void,
    follow_redirects: u32,
}

#[cfg(windows)]
#[repr(C)]
struct RawResponse {
    stage: u32,
    error: u32,
    status: u32,
    headers: *mut u16,
    headers_len: usize,
    final_url: *mut u16,
    final_url_len: usize,
}

#[cfg(windows)]
struct RawResponseGuard(RawResponse);

#[cfg(windows)]
impl RawResponseGuard {
    fn new() -> Self {
        Self(RawResponse {
            stage: 0,
            error: 0,
            status: 0,
            headers: std::ptr::null_mut(),
            headers_len: 0,
            final_url: std::ptr::null_mut(),
            final_url_len: 0,
        })
    }
}

#[cfg(windows)]
impl Drop for RawResponseGuard {
    fn drop(&mut self) {
        // SAFETY: `self.0` was initialized to null pointers and either filled by
        // the native layer or already freed; `free(NULL)` is a safe no-op.
        unsafe { feather_net_response_free(&mut self.0) };
    }
}

struct BodySink {
    body: Vec<u8>,
    max_body: usize,
}

impl BodySink {
    fn new(max_body: usize) -> Self {
        Self {
            body: Vec::new(),
            max_body,
        }
    }

    fn reserve_for(&mut self, len: usize) -> Result<(), TryReserveError> {
        let Some(needed) = self.body.len().checked_add(len) else {
            return self.body.try_reserve(len);
        };
        if self.body.capacity() >= needed {
            return Ok(());
        }
        // Amortized doubling capped at `max_body` so a full-size download does
        // not over-allocate past 1x `max_body`.
        let target = self
            .body
            .capacity()
            .saturating_mul(2)
            .max(needed)
            .min(self.max_body.max(needed));
        let extra = target - self.body.len();
        if self.body.try_reserve_exact(extra).is_ok() {
            return Ok(());
        }
        // Under tight memory pressure, fall back to reserving just this chunk.
        self.body.try_reserve_exact(len)
    }

    fn push_chunk(&mut self, chunk: &[u8]) -> i32 {
        let len = chunk.len();
        if len == 0 {
            return FEATHER_NET_OK;
        }
        if len > self.max_body || self.body.len() > self.max_body - len {
            return FEATHER_NET_TOO_LARGE as i32;
        }
        if self.reserve_for(len).is_err() {
            return FEATHER_NET_MEMORY as i32;
        }
        self.body.extend_from_slice(chunk);
        FEATHER_NET_OK
    }
}

#[cfg(windows)]
unsafe extern "C" fn write_body_chunk(ctx: *mut c_void, data: *const u8, len: usize) -> i32 {
    if len == 0 {
        return FEATHER_NET_OK;
    }
    if ctx.is_null() || data.is_null() {
        return FEATHER_NET_MEMORY as i32;
    }
    // Never unwind across an `extern "C"` boundary.
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        // SAFETY: `ctx` points to a live `BodySink` owned by the caller for the
        // duration of the synchronous native call, and `data` is non-null and
        // valid for `len` bytes during this callback.
        let sink = unsafe { &mut *ctx.cast::<BodySink>() };
        let chunk = unsafe { std::slice::from_raw_parts(data, len) };
        sink.push_chunk(chunk)
    }));
    result.unwrap_or(FEATHER_NET_MEMORY as i32)
}

#[cfg(windows)]
unsafe extern "C" {
    fn feather_net_session_new(user_agent: *const u16) -> *mut c_void;
    fn feather_net_session_free(session: *mut c_void);

    fn feather_net_cancel_new() -> *mut c_void;
    fn feather_net_cancel_retain(cancel: *mut c_void);
    fn feather_net_cancel_release(cancel: *mut c_void);
    fn feather_net_cancel_trigger(cancel: *mut c_void);
    fn feather_net_cancel_is_canceled(cancel: *mut c_void) -> i32;

    fn feather_net_send_cancellable(
        session: *mut c_void,
        request: *const RawRequest,
        cancel: *mut c_void,
        out: *mut RawResponse,
    ) -> i32;
    fn feather_net_response_free(response: *mut RawResponse);

    fn feather_net_stream_open(
        session: *mut c_void,
        request: *const RawRequest,
        cancel: *mut c_void,
        out: *mut RawResponse,
    ) -> *mut c_void;
    fn feather_net_stream_read(
        stream: *mut c_void,
        buf: *mut u8,
        cap: usize,
        out_read: *mut usize,
        out_stage: *mut u32,
        out_error: *mut u32,
    ) -> i32;
    fn feather_net_stream_free(stream: *mut c_void);
}

/// Why a request produced no response (or a stream failed mid-body).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// The text is not an `http:` or `https:` URL.
    InvalidUrl,
    /// The request method, headers, or body are not valid HTTP.
    InvalidRequest,
    /// The server could not be reached (name lookup or connection).
    Connect { code: u32 },
    /// Windows did not accept the server's certificate (expired, wrong
    /// name, unknown issuer) or could not agree a secure connection.
    Insecure { code: u32 },
    /// The connection failed while the request or response was in transit.
    Transfer { code: u32 },
    /// The body is larger than the limit given to the client.
    TooLarge,
    /// The system could not set up a session or ran out of memory.
    System { code: u32 },
    /// The request or stream was canceled through a [`CancelToken`].
    Canceled,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        #[cfg(windows)]
        const ERR_LABEL: &str = "Windows error";
        #[cfg(not(windows))]
        const ERR_LABEL: &str = "error";
        match self {
            Error::InvalidUrl => write!(f, "not an http or https address"),
            Error::InvalidRequest => write!(f, "invalid HTTP request method, header, or body"),
            Error::Connect { code } => {
                write!(f, "could not reach the server ({ERR_LABEL} {code})")
            }
            Error::Insecure { code } => write!(
                f,
                "the server's certificate was not accepted ({ERR_LABEL} {code})"
            ),
            Error::Transfer { code } => {
                write!(f, "the connection failed ({ERR_LABEL} {code})")
            }
            Error::TooLarge => write!(f, "the response is larger than the allowed size"),
            Error::System { code } => write!(f, "network set-up failed ({ERR_LABEL} {code})"),
            Error::Canceled => write!(f, "the request was canceled"),
        }
    }
}

impl std::error::Error for Error {}

#[cfg(windows)]
fn map_stage_error(stage: u32, code: u32) -> Error {
    match stage {
        FEATHER_NET_CANCELED => Error::Canceled,
        FEATHER_NET_URL => Error::InvalidUrl,
        FEATHER_NET_REQUEST => Error::InvalidRequest,
        FEATHER_NET_CONNECT..=FEATHER_NET_RESPONSE if code == ERROR_WINHTTP_SECURE_FAILURE => {
            Error::Insecure { code }
        }
        FEATHER_NET_CONNECT | FEATHER_NET_SEND => Error::Connect { code },
        FEATHER_NET_RESPONSE | FEATHER_NET_BODY => Error::Transfer { code },
        FEATHER_NET_TOO_LARGE => Error::TooLarge,
        _ => Error::System { code },
    }
}

fn io_error_from_net_error(err: Error) -> io::Error {
    // Never map `Error::Canceled` to `ErrorKind::Interrupted`, because standard
    // library helpers like `Read::read_to_end` and `io::copy` retry on
    // `Interrupted` in a loop.
    let kind = match &err {
        Error::Canceled => io::ErrorKind::ConnectionAborted,
        Error::InvalidUrl | Error::InvalidRequest => io::ErrorKind::InvalidInput,
        Error::TooLarge => io::ErrorKind::FileTooLarge,
        Error::Connect { .. } => io::ErrorKind::ConnectionRefused,
        Error::Insecure { .. } => io::ErrorKind::PermissionDenied,
        Error::Transfer { .. } => io::ErrorKind::BrokenPipe,
        Error::System { .. } => io::ErrorKind::Other,
    };
    io::Error::new(kind, err)
}

/// A thread-safe, cloneable token that cancels one or more in-flight requests
/// ([`Client::send_cancellable`]) or streams ([`Client::send_stream`]).
///
/// Calling [`CancelToken::cancel`] is idempotent and safe from any thread,
/// whether before, during, or after a request.
pub struct CancelToken {
    #[cfg(windows)]
    raw: *mut c_void,
    #[cfg(unix)]
    inner: unix_http::UnixCancelToken,
}

#[cfg(windows)]
// SAFETY: `FeatherNetCancel` uses atomic reference counting and an internal
// `std::mutex` to synchronize all state transitions and handle cancellation.
unsafe impl Send for CancelToken {}
#[cfg(windows)]
// SAFETY: all methods take `&self` and synchronize via atomic ops / mutexes.
unsafe impl Sync for CancelToken {}

impl CancelToken {
    /// Creates a new, uncanceled token.
    pub fn new() -> Self {
        #[cfg(windows)]
        {
            // SAFETY: returns either a valid refcounted `FeatherNetCancel*` (refs=1)
            // or NULL on allocation failure (all native cancel functions tolerate NULL).
            let raw = unsafe { feather_net_cancel_new() };
            Self { raw }
        }
        #[cfg(unix)]
        {
            Self {
                inner: unix_http::UnixCancelToken::new(),
            }
        }
    }

    /// Cancels every request and stream attached to this token (and any future
    /// request given it). Idempotent and safe to call from any thread.
    pub fn cancel(&self) {
        #[cfg(windows)]
        // SAFETY: `self.raw` is either valid or NULL; `feather_net_cancel_trigger`
        // is thread-safe and tolerates NULL.
        unsafe {
            feather_net_cancel_trigger(self.raw);
        }
        #[cfg(unix)]
        self.inner.cancel();
    }

    /// Returns whether [`cancel`](Self::cancel) has been called on this token
    /// (or any clone of it).
    pub fn is_canceled(&self) -> bool {
        #[cfg(windows)]
        // SAFETY: `self.raw` is either valid or NULL; `feather_net_cancel_is_canceled`
        // performs an acquire atomic load and returns 1 for NULL.
        unsafe {
            feather_net_cancel_is_canceled(self.raw) != 0
        }
        #[cfg(unix)]
        {
            self.inner.is_canceled()
        }
    }
}

impl Default for CancelToken {
    fn default() -> Self {
        Self::new()
    }
}

impl Clone for CancelToken {
    fn clone(&self) -> Self {
        #[cfg(windows)]
        {
            // SAFETY: `self.raw` is either valid (live while `&self` exists) or NULL;
            // `feather_net_cancel_retain` increments the atomic refcount safely.
            unsafe { feather_net_cancel_retain(self.raw) };
            Self { raw: self.raw }
        }
        #[cfg(unix)]
        {
            Self {
                inner: self.inner.clone(),
            }
        }
    }
}

#[cfg(windows)]
impl Drop for CancelToken {
    fn drop(&mut self) {
        // SAFETY: each `CancelToken` owns one refcount on `self.raw` (or NULL).
        unsafe { feather_net_cancel_release(self.raw) };
    }
}

impl fmt::Debug for CancelToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CancelToken")
            .field("canceled", &self.is_canceled())
            .finish()
    }
}

/// Who follows HTTP redirects (`301`, `302`, `303`, `307`, `308`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Redirects {
    /// WinHTTP follows them and returns the last response; [`Response::url`]
    /// is where it ended. Request headers are re-sent to every hop as given.
    #[default]
    Follow,
    /// Nothing is followed: a 3xx is the response, `Location` header and
    /// body included, and [`Response::url`] is the URL that was asked for.
    Manual,
}

/// An HTTP request to send through a [`Client`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request<'a> {
    /// HTTP method token (`GET`, `HEAD`, `POST`, `PUT`, `DELETE`, `PATCH`, `OPTIONS`, …).
    pub method: &'a str,
    /// Target `http:` or `https:` URL.
    pub url: &'a str,
    /// Additional request headers `(name, value)` sent in order.
    pub headers: Vec<(&'a str, &'a str)>,
    /// Optional request body bytes.
    pub body: Option<&'a [u8]>,
}

impl<'a> Request<'a> {
    /// Creates a request with the given HTTP method token and URL.
    pub fn new(method: &'a str, url: &'a str) -> Self {
        Self {
            method,
            url,
            headers: Vec::new(),
            body: None,
        }
    }

    pub fn get(url: &'a str) -> Self {
        Self::new("GET", url)
    }

    pub fn head(url: &'a str) -> Self {
        Self::new("HEAD", url)
    }

    pub fn post(url: &'a str) -> Self {
        Self::new("POST", url)
    }

    pub fn put(url: &'a str) -> Self {
        Self::new("PUT", url)
    }

    pub fn delete(url: &'a str) -> Self {
        Self::new("DELETE", url)
    }

    pub fn patch(url: &'a str) -> Self {
        Self::new("PATCH", url)
    }

    pub fn options(url: &'a str) -> Self {
        Self::new("OPTIONS", url)
    }

    /// Appends a request header.
    pub fn header(mut self, name: &'a str, value: &'a str) -> Self {
        self.headers.push((name, value));
        self
    }

    /// Appends multiple request headers.
    pub fn headers<I>(mut self, headers: I) -> Self
    where
        I: IntoIterator<Item = (&'a str, &'a str)>,
    {
        self.headers.extend(headers);
        self
    }

    /// Sets the request body bytes.
    pub fn body(mut self, body: &'a [u8]) -> Self {
        self.body = Some(body);
        self
    }
}

/// A complete response. A 404 or 500 is still a `Response`.
#[derive(Debug, Clone)]
pub struct Response {
    /// The address the body came from, after any redirects.
    pub url: String,
    pub status: u16,
    /// The reason phrase of the status line (`OK`, `Not Found`; may be empty).
    pub status_text: String,
    /// Header names as the server sent them, in order.
    pub headers: Vec<(String, String)>,
    /// The body with any gzip or deflate transfer coding already removed.
    pub body: Vec<u8>,
}

impl Response {
    /// Whether the status is one the Fetch standard follows: 301, 302, 303,
    /// 307 or 308.
    pub fn is_redirect(&self) -> bool {
        is_redirect_status(self.status)
    }

    /// The `Location` header, as sent (resolve it against [`Response::url`]).
    pub fn location(&self) -> Option<&str> {
        self.header("location")
    }

    /// The first header with this name, compared without regard to case.
    pub fn header(&self, name: &str) -> Option<&str> {
        find_header(&self.headers, name)
    }

    /// The media type from `Content-Type`, lower-cased and without
    /// parameters: `text/html`.
    pub fn media_type(&self) -> Option<String> {
        parse_media_type(self.header("content-type")?)
    }

    /// The `charset` parameter of `Content-Type`, lower-cased: `utf-8`.
    pub fn charset(&self) -> Option<String> {
        parse_charset(self.header("content-type")?)
    }

    /// The body read as UTF-8, with invalid sequences replaced. Proper
    /// decoding by declared or detected encoding is the HTML loader's job.
    pub fn text_lossy(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
}

/// Reference-counted wrapper around a WinHTTP session handle so
/// [`StreamingResponse`] values safely outlive the [`Client`] that created them.
#[cfg(windows)]
struct Session {
    raw: *mut c_void,
}

#[cfg(windows)]
// SAFETY: a WinHTTP session handle may be used from any thread.
unsafe impl Send for Session {}
#[cfg(windows)]
// SAFETY: WinHTTP allows multiple threads to open connections/requests on one
// session handle concurrently.
unsafe impl Sync for Session {}

#[cfg(windows)]
impl Drop for Session {
    fn drop(&mut self) {
        // SAFETY: the handle came from `feather_net_session_new` and is closed once.
        unsafe { feather_net_session_free(self.raw) };
    }
}

/// An HTTP response whose headers have arrived and whose body is read
/// incrementally chunk by chunk via [`read_chunk`](Self::read_chunk) or
/// [`std::io::Read`].
///
/// Dropping a `StreamingResponse` mid-stream closes its underlying handles cleanly.
pub struct StreamingResponse {
    #[cfg(windows)]
    raw: *mut c_void,
    // Keep the WinHTTP session and optional cancel token alive until after
    // `Drop::drop` finishes freeing `self.raw`.
    #[cfg(windows)]
    _session: Arc<Session>,
    #[cfg(unix)]
    inner: unix_http::UnixStream,
    _cancel: Option<CancelToken>,
    url: String,
    status: u16,
    status_text: String,
    headers: Vec<(String, String)>,
    media_type: Option<String>,
    charset: Option<String>,
    content_length: Option<u64>,
    max_body: usize,
    bytes_read: u64,
    eof: bool,
}

#[cfg(windows)]
// SAFETY: `self.raw` (`FeatherNetStream*`) is uniquely owned by this struct
// (apart from mutex-synchronized handle abort in `FeatherNetCancel`), WinHTTP
// request handles are not thread-affine, and all other fields are `Send`.
unsafe impl Send for StreamingResponse {}

impl StreamingResponse {
    /// HTTP status code (`200`, `404`, …).
    pub fn status(&self) -> u16 {
        self.status
    }

    /// The reason phrase of the status line (`OK`, `Not Found`; may be empty).
    pub fn status_text(&self) -> &str {
        &self.status_text
    }

    /// The response URL (after any WinHTTP-followed redirects).
    pub fn url(&self) -> &str {
        &self.url
    }

    /// Header names as the server sent them, in order.
    pub fn headers(&self) -> &[(String, String)] {
        &self.headers
    }

    /// The first header with this name, compared without regard to case.
    pub fn header(&self, name: &str) -> Option<&str> {
        find_header(&self.headers, name)
    }

    /// Whether the status is one the Fetch standard follows: 301, 302, 303,
    /// 307 or 308.
    pub fn is_redirect(&self) -> bool {
        is_redirect_status(self.status)
    }

    /// The `Location` header, as sent (resolve it against [`StreamingResponse::url`]).
    pub fn location(&self) -> Option<&str> {
        self.header("location")
    }

    /// The media type from `Content-Type`, lower-cased and without
    /// parameters: `text/html`.
    pub fn media_type(&self) -> Option<&str> {
        self.media_type.as_deref()
    }

    /// The `charset` parameter of `Content-Type`, lower-cased: `utf-8`.
    pub fn charset(&self) -> Option<&str> {
        self.charset.as_deref()
    }

    /// Parsed `Content-Length` header value, if present and valid.
    pub fn content_length(&self) -> Option<u64> {
        self.content_length
    }

    /// Cumulative decompressed response body bytes read so far.
    pub fn bytes_read(&self) -> u64 {
        self.bytes_read
    }

    /// Reads the next available chunk of decompressed body bytes into `buf`.
    ///
    /// Returns `Ok(0)` at EOF (or when `buf.is_empty()`), `Err(Error::TooLarge)`
    /// if cumulative bytes exceed the client's `max_body` cap, and
    /// `Err(Error::Canceled)` if canceled via the associated [`CancelToken`].
    pub fn read_chunk(&mut self, buf: &mut [u8]) -> Result<usize, Error> {
        if self.eof {
            return Ok(0);
        }
        #[cfg(windows)]
        let read = {
            let mut read = 0usize;
            let mut stage = 0u32;
            let mut code = 0u32;
            let ptr = if buf.is_empty() {
                std::ptr::null_mut()
            } else {
                buf.as_mut_ptr()
            };
            // SAFETY: `self.raw` is a live `FeatherNetStream*` until `Drop`; when
            // `buf.len() > 0`, `ptr` is valid for writes of `buf.len()` bytes;
            // output pointers are valid stack references.
            let ok = unsafe {
                feather_net_stream_read(self.raw, ptr, buf.len(), &mut read, &mut stage, &mut code)
            };
            if ok == 0 {
                return Err(map_stage_error(stage, code));
            }
            read
        };
        #[cfg(unix)]
        let read = self.inner.read_chunk(buf)?;
        if read == 0 {
            if !buf.is_empty() {
                self.eof = true;
            }
            return Ok(0);
        }
        self.bytes_read = self.bytes_read.saturating_add(read as u64);
        Ok(read)
    }

    /// Collects all remaining body chunks into a complete [`Response`], using
    /// fallible `try_reserve` allocation bounded by the client's `max_body` cap.
    pub fn read_all(mut self) -> Result<Response, Error> {
        let remaining_cap = self
            .max_body
            .saturating_sub(usize::try_from(self.bytes_read).unwrap_or(usize::MAX));
        let mut sink = BodySink::new(remaining_cap);
        let mut buf = [0u8; 32 * 1024];
        loop {
            let n = self.read_chunk(&mut buf)?;
            if n == 0 {
                break;
            }
            if sink.reserve_for(n).is_err() {
                return Err(Error::System {
                    code: ERROR_NOT_ENOUGH_MEMORY,
                });
            }
            sink.body.extend_from_slice(&buf[..n]);
        }
        let url = std::mem::take(&mut self.url);
        let status = self.status;
        let status_text = std::mem::take(&mut self.status_text);
        let headers = std::mem::take(&mut self.headers);
        drop(self);
        Ok(Response {
            url,
            status,
            status_text,
            headers,
            body: sink.body,
        })
    }
}

impl io::Read for StreamingResponse {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.read_chunk(buf).map_err(io_error_from_net_error)
    }
}

#[cfg(windows)]
impl Drop for StreamingResponse {
    fn drop(&mut self) {
        if !self.raw.is_null() {
            // SAFETY: `self.raw` came from `feather_net_stream_open` and is freed
            // once here, before `_cancel` and `_session` fields are dropped.
            unsafe { feather_net_stream_free(self.raw) };
            self.raw = std::ptr::null_mut();
        }
    }
}

impl fmt::Debug for StreamingResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StreamingResponse")
            .field("url", &self.url)
            .field("status", &self.status)
            .field("status_text", &self.status_text)
            .field("content_length", &self.content_length)
            .field("bytes_read", &self.bytes_read)
            .field("eof", &self.eof)
            .finish()
    }
}

#[cfg(windows)]
struct PreparedRequest<'a> {
    method_wide: Vec<u16>,
    url_wide: Vec<u16>,
    headers_wide: Vec<u16>,
    headers_len: usize,
    body: &'a [u8],
}

#[cfg(windows)]
impl<'a> PreparedRequest<'a> {
    fn prepare(request: &'a Request<'a>) -> Result<Self, Error> {
        if request.url.is_empty()
            || request.url.contains('\0')
            || request.url.contains('\r')
            || request.url.contains('\n')
        {
            return Err(Error::InvalidUrl);
        }
        if !is_valid_http_token(request.method) {
            return Err(Error::InvalidRequest);
        }

        let mut has_accept = false;
        for &(name, value) in &request.headers {
            if !is_valid_http_token(name) || !is_valid_header_value(value) {
                return Err(Error::InvalidRequest);
            }
            if name.eq_ignore_ascii_case("accept") {
                has_accept = true;
            }
        }

        let body = request.body.unwrap_or(&[]);
        // WinHTTP's `dwTotalLength` is a DWORD where `0xFFFF_FFFF` is reserved
        // as `WINHTTP_IGNORE_REQUEST_TOTAL_LENGTH`.
        if body.len() >= u32::MAX as usize {
            return Err(Error::InvalidRequest);
        }

        let mut header_block = String::new();
        if !has_accept {
            header_block.push_str(DEFAULT_ACCEPT_HEADER);
        }
        for &(name, value) in &request.headers {
            header_block.push_str(name);
            header_block.push_str(": ");
            header_block.push_str(value);
            header_block.push_str("\r\n");
        }

        let method_wide = wide(request.method);
        let url_wide = wide(request.url);
        let headers_wide = wide(&header_block);
        let headers_len = headers_wide.len().saturating_sub(1);
        if headers_len >= u32::MAX as usize {
            return Err(Error::InvalidRequest);
        }

        Ok(Self {
            method_wide,
            url_wide,
            headers_wide,
            headers_len,
            body,
        })
    }

    fn as_raw(
        &self,
        max_body: usize,
        body_sink: Option<BodySinkFn>,
        body_sink_ctx: *mut c_void,
        redirects: Redirects,
    ) -> RawRequest {
        RawRequest {
            method: self.method_wide.as_ptr(),
            url: self.url_wide.as_ptr(),
            headers: if self.headers_len == 0 {
                std::ptr::null()
            } else {
                self.headers_wide.as_ptr()
            },
            headers_len: self.headers_len,
            body: if self.body.is_empty() {
                std::ptr::null()
            } else {
                self.body.as_ptr()
            },
            body_len: self.body.len(),
            max_body,
            body_sink,
            body_sink_ctx,
            follow_redirects: u32::from(redirects == Redirects::Follow),
        }
    }
}

/// A connection pool with the system's network settings. Make one and keep
/// it: connections to the same server are reused across requests.
pub struct Client {
    #[cfg(windows)]
    session: Arc<Session>,
    #[cfg(unix)]
    inner: unix_http::UnixClient,
    max_body: usize,
}

impl Client {
    pub fn new(user_agent: &str) -> Result<Self, Error> {
        if !is_valid_header_value(user_agent) {
            return Err(Error::InvalidRequest);
        }
        #[cfg(windows)]
        {
            let agent = wide(user_agent);
            // SAFETY: `agent` is a NUL-terminated UTF-16 string that outlives the call.
            let session = unsafe { feather_net_session_new(agent.as_ptr()) };
            if session.is_null() {
                return Err(Error::System {
                    code: io::Error::last_os_error().raw_os_error().unwrap_or(0) as u32,
                });
            }
            Ok(Self {
                session: Arc::new(Session { raw: session }),
                max_body: DEFAULT_MAX_BODY,
            })
        }
        #[cfg(unix)]
        {
            let inner = unix_http::UnixClient::new(user_agent)?;
            Ok(Self {
                inner,
                max_body: DEFAULT_MAX_BODY,
            })
        }
    }

    /// Refuse bodies larger than `bytes` with [`Error::TooLarge`].
    pub fn with_max_body(mut self, bytes: usize) -> Self {
        self.max_body = bytes;
        self
    }

    /// Like [`with_max_body`](Self::with_max_body), in place.
    pub fn set_max_body(&mut self, bytes: usize) {
        self.max_body = bytes;
    }

    /// Fetches `url` with GET, following redirects.
    pub fn get(&self, url: &str) -> Result<Response, Error> {
        self.send(&Request::get(url))
    }

    /// Sends an HTTP [`Request`], following redirects.
    pub fn send(&self, request: &Request<'_>) -> Result<Response, Error> {
        self.send_with_redirects(request, Redirects::Follow)
    }

    /// Sends an HTTP [`Request`]; `redirects` says whether the backend follows
    /// 3xx responses or returns them ([`Redirects::Manual`]).
    pub fn send_with_redirects(
        &self,
        request: &Request<'_>,
        redirects: Redirects,
    ) -> Result<Response, Error> {
        self.send_internal(request, redirects, None)
    }

    /// Sends an HTTP [`Request`] that aborts with [`Error::Canceled`] if
    /// `cancel` is triggered before or during connect, header receipt, or body
    /// transfer.
    pub fn send_cancellable(
        &self,
        request: &Request<'_>,
        redirects: Redirects,
        cancel: &CancelToken,
    ) -> Result<Response, Error> {
        self.send_internal(request, redirects, Some(cancel))
    }

    /// Sends an HTTP [`Request`] and returns a [`StreamingResponse`] as soon as
    /// response headers arrive, without waiting for the response body.
    pub fn send_stream(
        &self,
        request: &Request<'_>,
        redirects: Redirects,
        cancel: Option<&CancelToken>,
    ) -> Result<StreamingResponse, Error> {
        #[cfg(windows)]
        {
            let cancel_ptr = match cancel {
                Some(token) => {
                    if token.is_canceled() {
                        return Err(Error::Canceled);
                    }
                    token.raw
                }
                None => std::ptr::null_mut(),
            };
            let prepared = PreparedRequest::prepare(request)?;
            let raw_request = prepared.as_raw(self.max_body, None, std::ptr::null_mut(), redirects);

            let mut raw_meta = RawResponseGuard::new();
            // SAFETY: `self.session.raw` is live; all buffers in `prepared` outlive
            // the synchronous open call; `cancel_ptr` is either NULL or a live
            // `FeatherNetCancel*` (retained by the stream while attached); `raw_meta.0`
            // is a valid destination.
            let stream_ptr = unsafe {
                feather_net_stream_open(self.session.raw, &raw_request, cancel_ptr, &mut raw_meta.0)
            };
            if stream_ptr.is_null() {
                return Err(map_stage_error(raw_meta.0.stage, raw_meta.0.error));
            }

            let status = raw_meta.0.status as u16;
            // SAFETY: on success `raw_meta.0.headers` and `raw_meta.0.final_url`
            // are valid for their reported lengths until `raw_meta` is dropped.
            let (headers_block, final_url) = unsafe {
                (
                    decode_wide(raw_meta.0.headers, raw_meta.0.headers_len),
                    decode_wide(raw_meta.0.final_url, raw_meta.0.final_url_len),
                )
            };
            drop(raw_meta);

            let headers = parse_headers(&headers_block);
            let content_type = find_header(&headers, "content-type");
            let media_type = content_type.and_then(parse_media_type);
            let charset = content_type.and_then(parse_charset);
            let content_length =
                find_header(&headers, "content-length").and_then(parse_content_length);

            Ok(StreamingResponse {
                raw: stream_ptr,
                _session: Arc::clone(&self.session),
                _cancel: cancel.cloned(),
                url: final_url,
                status,
                status_text: status_text(&headers_block),
                headers,
                media_type,
                charset,
                content_length,
                max_body: self.max_body,
                bytes_read: 0,
                eof: false,
            })
        }
        #[cfg(unix)]
        {
            let opened = self.inner.send_stream(
                request,
                self.max_body,
                redirects,
                cancel.map(|tok| &tok.inner),
            )?;
            Ok(StreamingResponse {
                inner: opened.stream,
                _cancel: cancel.cloned(),
                url: opened.url,
                status: opened.status,
                status_text: opened.status_text,
                headers: opened.headers,
                media_type: opened.media_type,
                charset: opened.charset,
                content_length: opened.content_length,
                max_body: self.max_body,
                bytes_read: 0,
                eof: false,
            })
        }
    }

    fn send_internal(
        &self,
        request: &Request<'_>,
        redirects: Redirects,
        cancel: Option<&CancelToken>,
    ) -> Result<Response, Error> {
        #[cfg(windows)]
        {
            let cancel_ptr = match cancel {
                Some(token) => {
                    if token.is_canceled() {
                        return Err(Error::Canceled);
                    }
                    token.raw
                }
                None => std::ptr::null_mut(),
            };
            let prepared = PreparedRequest::prepare(request)?;
            let mut sink = BodySink::new(self.max_body);
            let raw_request = prepared.as_raw(
                self.max_body,
                Some(write_body_chunk),
                (&mut sink as *mut BodySink).cast::<c_void>(),
                redirects,
            );

            let mut raw = RawResponseGuard::new();
            // SAFETY: `self.session.raw` is live for the lifetime of `self`; all
            // buffers in `prepared`, `sink`, and `cancel` live for the entire
            // synchronous call; `raw.0` is a valid destination.
            let ok = unsafe {
                feather_net_send_cancellable(self.session.raw, &raw_request, cancel_ptr, &mut raw.0)
            };
            if ok == 0 {
                return Err(map_stage_error(raw.0.stage, raw.0.error));
            }

            let status = raw.0.status as u16;
            // SAFETY: on success `raw.0.headers` and `raw.0.final_url` are valid
            // for their reported lengths until `raw` is dropped. `decode_wide`
            // guards against null pointers and zero lengths before constructing slices.
            let (headers, final_url) = unsafe {
                (
                    decode_wide(raw.0.headers, raw.0.headers_len),
                    decode_wide(raw.0.final_url, raw.0.final_url_len),
                )
            };
            drop(raw);

            Ok(Response {
                url: final_url,
                status,
                status_text: status_text(&headers),
                headers: parse_headers(&headers),
                body: sink.body,
            })
        }
        #[cfg(unix)]
        {
            self.inner.send_internal(
                request,
                self.max_body,
                redirects,
                cancel.map(|tok| &tok.inner),
            )
        }
    }
}

#[cfg(windows)]
fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Decodes a UTF-16 buffer returned by the native layer without ever calling
/// `std::slice::from_raw_parts` with a null pointer.
///
/// # Safety
/// Whenever `ptr` is non-null and `len > 0`, `ptr` must be aligned and valid
/// for reads of `len` `u16` values.
#[cfg(windows)]
unsafe fn decode_wide(ptr: *const u16, len: usize) -> String {
    if ptr.is_null() || len == 0 {
        return String::new();
    }
    // SAFETY: caller guarantees `ptr` is non-null, aligned, and valid for `len` u16s.
    let slice = unsafe { std::slice::from_raw_parts(ptr, len) };
    String::from_utf16_lossy(slice)
}

fn is_redirect_status(status: u16) -> bool {
    matches!(status, 301 | 302 | 303 | 307 | 308)
}

fn find_header<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case(name))
        .map(|(_, value)| value.as_str())
}

fn parse_media_type(value: &str) -> Option<String> {
    let essence = value.split(';').next()?.trim();
    (!essence.is_empty()).then(|| essence.to_ascii_lowercase())
}

fn parse_charset(value: &str) -> Option<String> {
    value.split(';').skip(1).find_map(|parameter| {
        let (name, charset) = parameter.split_once('=')?;
        if !name.trim().eq_ignore_ascii_case("charset") {
            return None;
        }
        let charset = charset.trim().trim_matches(['"', '\'']);
        (!charset.is_empty()).then(|| charset.to_ascii_lowercase())
    })
}

fn parse_content_length(value: &str) -> Option<u64> {
    let trimmed = value.trim();
    if trimmed.is_empty() || !trimmed.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    trimmed.parse::<u64>().ok()
}

/// The reason phrase of the status line at the top of a header block
/// (`HTTP/1.1 404 Not Found` gives `Not Found`).
fn status_text(block: &str) -> String {
    let line = block.lines().next().unwrap_or("");
    if !line.starts_with("HTTP/") {
        return String::new();
    }
    let mut parts = line.splitn(3, ' ');
    parts.next();
    parts.next();
    parts.next().unwrap_or("").trim().to_string()
}

/// RFC 9110 Section 5.6.2 `tchar` check for HTTP method names and header names.
fn is_http_token_byte(b: u8) -> bool {
    matches!(
        b,
        b'!' | b'#'
            | b'$'
            | b'%'
            | b'&'
            | b'\''
            | b'*'
            | b'+'
            | b'-'
            | b'.'
            | b'^'
            | b'_'
            | b'`'
            | b'|'
            | b'~'
            | b'0'..=b'9'
            | b'A'..=b'Z'
            | b'a'..=b'z'
    )
}

fn is_valid_http_token(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(is_http_token_byte)
}

/// Validates an HTTP header value against CR, LF, NUL, and control characters.
fn is_valid_header_value(value: &str) -> bool {
    value
        .bytes()
        .all(|b| b == b'\t' || (b >= 0x20 && b != 0x7F))
}

/// Splits WinHTTP's header block: a status line, then `Name: value` lines.
fn parse_headers(block: &str) -> Vec<(String, String)> {
    block
        .split("\r\n")
        .skip(1)
        .filter_map(|line| {
            let (name, value) = line.split_once(':')?;
            let name = name.trim();
            (!name.is_empty()).then(|| (name.to_string(), value.trim().to_string()))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn response(content_type: &str) -> Response {
        Response {
            url: String::new(),
            status: 200,
            status_text: "OK".into(),
            headers: vec![("Content-Type".into(), content_type.into())],
            body: Vec::new(),
        }
    }

    #[test]
    fn header_block_is_split_into_pairs() {
        let headers = parse_headers(
            "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=UTF-8\r\nX-Empty:\r\nSet-Cookie: a=b: c\r\n\r\n",
        );
        assert_eq!(
            headers,
            vec![
                (
                    "Content-Type".to_string(),
                    "text/html; charset=UTF-8".to_string()
                ),
                ("X-Empty".to_string(), String::new()),
                ("Set-Cookie".to_string(), "a=b: c".to_string()),
            ]
        );
    }

    #[test]
    fn media_type_and_charset_come_from_content_type() {
        let html = response("Text/HTML; Charset=\"UTF-8\"");
        assert_eq!(html.media_type().as_deref(), Some("text/html"));
        assert_eq!(html.charset().as_deref(), Some("utf-8"));
        assert_eq!(
            html.header("CONTENT-TYPE"),
            Some("Text/HTML; Charset=\"UTF-8\"")
        );

        let plain = response("text/plain");
        assert_eq!(plain.media_type().as_deref(), Some("text/plain"));
        assert_eq!(plain.charset(), None);

        let odd = response("text/css; x=1; charset = windows-1252 ");
        assert_eq!(odd.charset().as_deref(), Some("windows-1252"));
        assert_eq!(response("").media_type(), None);
    }

    #[test]
    fn content_length_parsing_handles_valid_and_invalid_values() {
        assert_eq!(parse_content_length("0"), Some(0));
        assert_eq!(parse_content_length(" 12345 "), Some(12345));
        assert_eq!(parse_content_length("18446744073709551615"), Some(u64::MAX));
        assert_eq!(parse_content_length("18446744073709551616"), None);
        assert_eq!(parse_content_length(""), None);
        assert_eq!(parse_content_length("   "), None);
        assert_eq!(parse_content_length("+5"), None);
        assert_eq!(parse_content_length("-5"), None);
        assert_eq!(parse_content_length("12px"), None);
        assert_eq!(parse_content_length("12, 12"), None);
    }

    #[test]
    fn cancel_token_lifecycle_and_thread_traits() {
        fn assert_send<T: Send>() {}
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<Client>();
        assert_send_sync::<CancelToken>();
        assert_send::<StreamingResponse>();

        let token = CancelToken::new();
        let clone = token.clone();
        assert!(!token.is_canceled());
        assert!(!clone.is_canceled());
        assert!(format!("{token:?}").contains("false"));

        clone.cancel();
        assert!(token.is_canceled());
        assert!(clone.is_canceled());
        assert!(format!("{token:?}").contains("true"));

        // Idempotent cancellation from multiple clones and threads.
        std::thread::scope(|s| {
            for _ in 0..4 {
                let t = token.clone();
                s.spawn(move || {
                    t.cancel();
                    assert!(t.is_canceled());
                });
            }
        });
        assert!(token.is_canceled());
    }

    #[test]
    fn io_error_mapping_never_uses_interrupted_for_cancel() {
        let io_err = io_error_from_net_error(Error::Canceled);
        assert_ne!(io_err.kind(), io::ErrorKind::Interrupted);
        assert_eq!(io_err.kind(), io::ErrorKind::ConnectionAborted);
        assert_eq!(
            io_err.get_ref().and_then(|e| e.downcast_ref::<Error>()),
            Some(&Error::Canceled)
        );

        let too_large = io_error_from_net_error(Error::TooLarge);
        assert_eq!(too_large.kind(), io::ErrorKind::FileTooLarge);
        assert_eq!(
            too_large.get_ref().and_then(|e| e.downcast_ref::<Error>()),
            Some(&Error::TooLarge)
        );
    }

    #[test]
    fn http_token_and_header_value_validation() {
        for valid in [
            "GET",
            "HEAD",
            "POST",
            "PUT",
            "DELETE",
            "PATCH",
            "OPTIONS",
            "PROPFIND",
            "X-Custom-Header_1.0",
        ] {
            assert!(is_valid_http_token(valid), "{valid:?}");
        }
        for invalid in [
            "",
            "GET ",
            " GET",
            "GET /",
            "GET\r\nX-Bad: 1",
            "G\rET",
            "G\nET",
            "G\0ET",
            "X-Bad:Name",
            "X-Bad Name",
            "GÉT",
        ] {
            assert!(!is_valid_http_token(invalid), "{invalid:?}");
        }

        for valid in ["", "text/plain; charset=utf-8", "a\tb", "a: b; c=1"] {
            assert!(is_valid_header_value(valid), "{valid:?}");
        }
        for invalid in [
            "a\rb",
            "a\nb",
            "a\r\nX-Injected: 1",
            "a\0b",
            "a\x01b",
            "a\x7fb",
        ] {
            assert!(!is_valid_header_value(invalid), "{invalid:?}");
        }
    }

    #[test]
    fn body_sink_enforces_limit_and_handles_oom_and_null_safely() {
        let mut sink = BodySink::new(10);
        assert_eq!(sink.push_chunk(b""), FEATHER_NET_OK);
        assert_eq!(sink.push_chunk(b"hello"), FEATHER_NET_OK);
        assert_eq!(sink.push_chunk(b"world"), FEATHER_NET_OK);
        assert_eq!(sink.body, b"helloworld");
        assert!(sink.body.capacity() <= 10);
        assert_eq!(sink.push_chunk(b"!"), FEATHER_NET_TOO_LARGE as i32);

        // OOM reserve failure returns Err cleanly without panicking or aborting.
        let mut huge = BodySink::new(usize::MAX);
        assert!(huge.reserve_for(usize::MAX / 2).is_err());

        // C callback guards null pointers and zero lengths.
        #[cfg(windows)]
        unsafe {
            assert_eq!(
                write_body_chunk(std::ptr::null_mut(), std::ptr::null(), 0),
                FEATHER_NET_OK
            );
            assert_eq!(
                write_body_chunk(std::ptr::null_mut(), b"x".as_ptr(), 1),
                FEATHER_NET_MEMORY as i32
            );
            assert_eq!(
                write_body_chunk((&mut sink as *mut BodySink).cast(), std::ptr::null(), 1),
                FEATHER_NET_MEMORY as i32
            );
            assert_eq!(decode_wide(std::ptr::null(), 0), "");
            assert_eq!(decode_wide(std::ptr::null(), 5), "");
        }
    }

    #[test]
    fn user_agent_header_replaces_session_user_agent() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr = listener.local_addr().expect("local_addr");
        let server = std::thread::spawn(move || {
            let mut captured = Vec::new();
            for _ in 0..2 {
                let (mut stream, _) = listener.accept().expect("accept");
                let mut buf = [0u8; 4096];
                let n = stream.read(&mut buf).expect("read");
                let text = String::from_utf8_lossy(&buf[..n]).into_owned();
                captured.push(text);
                let resp = "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok";
                stream.write_all(resp.as_bytes()).expect("write");
            }
            captured
        });

        let client = Client::new("DefaultSessionUA/1.0").expect("client");
        let url = format!("http://{addr}/ua");
        let r1 = client
            .send(
                &Request::get(&url)
                    .header("User-Agent", "OverriddenUA/9.9")
                    .header("X-Test", "yes"),
            )
            .expect("send with override");
        assert_eq!(r1.status, 200);

        let r2 = client.get(&url).expect("send default");
        assert_eq!(r2.status, 200);

        let captured = server.join().expect("server join");
        let ua_lines_1: Vec<&str> = captured[0]
            .lines()
            .filter(|l| l.to_ascii_lowercase().starts_with("user-agent:"))
            .collect();
        assert_eq!(ua_lines_1.len(), 1, "expected single User-Agent header, got: {ua_lines_1:?}");
        assert!(
            ua_lines_1[0].contains("OverriddenUA/9.9"),
            "expected overridden UA, got: {}",
            ua_lines_1[0]
        );
        assert!(
            !ua_lines_1[0].contains("DefaultSessionUA/1.0"),
            "session UA leaked into overridden request: {}",
            ua_lines_1[0]
        );
        assert!(captured[0].contains("X-Test: yes"));

        let ua_lines_2: Vec<&str> = captured[1]
            .lines()
            .filter(|l| l.to_ascii_lowercase().starts_with("user-agent:"))
            .collect();
        assert_eq!(ua_lines_2.len(), 1);
        assert!(ua_lines_2[0].contains("DefaultSessionUA/1.0"));
    }
}
