//! Fetching over HTTP and HTTPS.
//!
//! The work is done by WinHTTP, so this engine carries no network stack of
//! its own: the user's proxy settings, the Windows certificate store, TLS,
//! HTTP/2, redirects and gzip/deflate all come from the operating system.
//!
//! Calls block until the whole response has arrived. Run them off the
//! thread that draws.
//!
//! [`Client::send`] lets WinHTTP follow redirects. A browser follows them
//! itself, hop by hop (cookies, CORS and referrer are decided per URL), so
//! [`Client::send_with_redirects`] with [`Redirects::Manual`] returns every
//! 3xx as the response, with its `Location` ([`Response::location`]).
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

mod websocket;
pub use websocket::{MAX_MESSAGE, Message, WebSocket, WebSocketError};

use std::collections::TryReserveError;
use std::ffi::c_void;
use std::fmt;

/// WinHTTP's code for a certificate or TLS failure.
const ERROR_WINHTTP_SECURE_FAILURE: u32 = 12175;

/// Default `Accept` header sent when the caller does not specify one.
const DEFAULT_ACCEPT_HEADER: &str = "Accept: text/html,application/xhtml+xml,*/*;q=0.8\r\n";

/// Largest body [`Client::get`] and [`Client::send`] accept unless told otherwise.
pub const DEFAULT_MAX_BODY: usize = 64 * 1024 * 1024;

const FEATHER_NET_OK: i32 = 0;
const FEATHER_NET_URL: u32 = 1;
const FEATHER_NET_CONNECT: u32 = 2;
const FEATHER_NET_SEND: u32 = 3;
const FEATHER_NET_RESPONSE: u32 = 4;
const FEATHER_NET_BODY: u32 = 5;
const FEATHER_NET_TOO_LARGE: u32 = 6;
const FEATHER_NET_MEMORY: u32 = 7;
const FEATHER_NET_REQUEST: u32 = 8;

type BodySinkFn = unsafe extern "C" fn(ctx: *mut c_void, data: *const u8, len: usize) -> i32;

#[repr(C)]
struct RawRequest {
    method: *const u16,
    url: *const u16,
    headers: *const u16,
    headers_len: usize,
    body: *const u8,
    body_len: usize,
    max_body: usize,
    body_sink: BodySinkFn,
    body_sink_ctx: *mut c_void,
    follow_redirects: u32,
}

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

struct RawResponseGuard(RawResponse);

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

impl Drop for RawResponseGuard {
    fn drop(&mut self) {
        // SAFETY: `self.0` was initialized to null pointers and either filled by
        // `feather_net_send` or already freed; `free(NULL)` is a safe no-op.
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
        // duration of the synchronous `feather_net_send` call, and `data` is
        // non-null and valid for `len` bytes during this callback.
        let sink = unsafe { &mut *ctx.cast::<BodySink>() };
        let chunk = unsafe { std::slice::from_raw_parts(data, len) };
        sink.push_chunk(chunk)
    }));
    result.unwrap_or(FEATHER_NET_MEMORY as i32)
}

unsafe extern "C" {
    fn feather_net_session_new(user_agent: *const u16) -> *mut c_void;
    fn feather_net_session_free(session: *mut c_void);
    fn feather_net_send(
        session: *mut c_void,
        request: *const RawRequest,
        out: *mut RawResponse,
    ) -> i32;
    fn feather_net_response_free(response: *mut RawResponse);
}

/// Why a request produced no response.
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
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::InvalidUrl => write!(f, "not an http or https address"),
            Error::InvalidRequest => write!(f, "invalid HTTP request method, header, or body"),
            Error::Connect { code } => {
                write!(f, "could not reach the server (Windows error {code})")
            }
            Error::Insecure { code } => write!(
                f,
                "the server's certificate was not accepted (Windows error {code})"
            ),
            Error::Transfer { code } => {
                write!(f, "the connection failed (Windows error {code})")
            }
            Error::TooLarge => write!(f, "the response is larger than the allowed size"),
            Error::System { code } => write!(f, "network set-up failed (Windows error {code})"),
        }
    }
}

impl std::error::Error for Error {}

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
        matches!(self.status, 301 | 302 | 303 | 307 | 308)
    }

    /// The `Location` header, as sent (resolve it against [`Response::url`]).
    pub fn location(&self) -> Option<&str> {
        self.header("location")
    }

    /// The first header with this name, compared without regard to case.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    /// The media type from `Content-Type`, lower-cased and without
    /// parameters: `text/html`.
    pub fn media_type(&self) -> Option<String> {
        let value = self.header("content-type")?;
        let essence = value.split(';').next()?.trim();
        (!essence.is_empty()).then(|| essence.to_ascii_lowercase())
    }

    /// The `charset` parameter of `Content-Type`, lower-cased: `utf-8`.
    pub fn charset(&self) -> Option<String> {
        let value = self.header("content-type")?;
        value.split(';').skip(1).find_map(|parameter| {
            let (name, charset) = parameter.split_once('=')?;
            if !name.trim().eq_ignore_ascii_case("charset") {
                return None;
            }
            let charset = charset.trim().trim_matches(['"', '\'']);
            (!charset.is_empty()).then(|| charset.to_ascii_lowercase())
        })
    }

    /// The body read as UTF-8, with invalid sequences replaced. Proper
    /// decoding by declared or detected encoding is the HTML loader's job.
    pub fn text_lossy(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
}

/// A connection pool with the system's network settings. Make one and keep
/// it: connections to the same server are reused across requests.
pub struct Client {
    session: *mut c_void,
    max_body: usize,
}

// SAFETY: a WinHTTP session handle may be used from any thread; the client
// holds no other state that is tied to the thread that made it.
unsafe impl Send for Client {}

// SAFETY: `get` and `send` take `&self` and use the client only to read
// `max_body` and to open a connection and a request on the session handle;
// both of those and the body sink belong to the single call. WinHTTP allows
// a session handle to be used by several threads at once, and the native side
// keeps no state of its own between calls. So several threads may fetch
// through one client at the same time, which is how a page's pictures are
// fetched.
unsafe impl Sync for Client {}

impl Client {
    pub fn new(user_agent: &str) -> Result<Self, Error> {
        if !is_valid_header_value(user_agent) {
            return Err(Error::InvalidRequest);
        }
        let agent = wide(user_agent);
        // SAFETY: `agent` is a NUL-terminated UTF-16 string that outlives the call.
        let session = unsafe { feather_net_session_new(agent.as_ptr()) };
        if session.is_null() {
            return Err(Error::System {
                code: std::io::Error::last_os_error().raw_os_error().unwrap_or(0) as u32,
            });
        }
        Ok(Self {
            session,
            max_body: DEFAULT_MAX_BODY,
        })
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

    /// Sends an HTTP [`Request`]; `redirects` says whether WinHTTP follows
    /// 3xx responses or returns them ([`Redirects::Manual`]).
    pub fn send_with_redirects(
        &self,
        request: &Request<'_>,
        redirects: Redirects,
    ) -> Result<Response, Error> {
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

        let mut sink = BodySink::new(self.max_body);
        let raw_request = RawRequest {
            method: method_wide.as_ptr(),
            url: url_wide.as_ptr(),
            headers: if headers_len == 0 {
                std::ptr::null()
            } else {
                headers_wide.as_ptr()
            },
            headers_len,
            body: if body.is_empty() {
                std::ptr::null()
            } else {
                body.as_ptr()
            },
            body_len: body.len(),
            max_body: self.max_body,
            body_sink: write_body_chunk,
            body_sink_ctx: (&mut sink as *mut BodySink).cast::<c_void>(),
            follow_redirects: u32::from(redirects == Redirects::Follow),
        };

        let mut raw = RawResponseGuard::new();
        // SAFETY: `self.session` is live for the lifetime of `self`; all
        // buffers in `raw_request` and `sink` live on this stack frame for the
        // entire synchronous call; `raw.0` is a valid destination.
        let ok = unsafe { feather_net_send(self.session, &raw_request, &mut raw.0) };
        if ok == 0 {
            let code = raw.0.error;
            return Err(match raw.0.stage {
                FEATHER_NET_URL => Error::InvalidUrl,
                FEATHER_NET_REQUEST => Error::InvalidRequest,
                FEATHER_NET_CONNECT..=FEATHER_NET_RESPONSE
                    if code == ERROR_WINHTTP_SECURE_FAILURE =>
                {
                    Error::Insecure { code }
                }
                FEATHER_NET_CONNECT | FEATHER_NET_SEND => Error::Connect { code },
                FEATHER_NET_RESPONSE | FEATHER_NET_BODY => Error::Transfer { code },
                FEATHER_NET_TOO_LARGE => Error::TooLarge,
                _ => Error::System { code },
            });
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
}

impl Drop for Client {
    fn drop(&mut self) {
        // SAFETY: the handle came from `feather_net_session_new` and is closed once.
        unsafe { feather_net_session_free(self.session) };
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Decodes a UTF-16 buffer returned by the native layer without ever calling
/// `std::slice::from_raw_parts` with a null pointer.
///
/// # Safety
/// Whenever `ptr` is non-null and `len > 0`, `ptr` must be aligned and valid
/// for reads of `len` `u16` values.
unsafe fn decode_wide(ptr: *const u16, len: usize) -> String {
    if ptr.is_null() || len == 0 {
        return String::new();
    }
    // SAFETY: caller guarantees `ptr` is non-null, aligned, and valid for `len` u16s.
    let slice = unsafe { std::slice::from_raw_parts(ptr, len) };
    String::from_utf16_lossy(slice)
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
    value.bytes().all(|b| b == b'\t' || (b >= 0x20 && b != 0x7F))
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
}
