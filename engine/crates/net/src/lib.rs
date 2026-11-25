//! Fetching over HTTP and HTTPS.
//!
//! The work is done by WinHTTP, so this engine carries no network stack of
//! its own: the user's proxy settings, the Windows certificate store, TLS,
//! HTTP/2, redirects and gzip/deflate all come from the operating system.
//!
//! Calls block until the whole response has arrived. Run them off the
//! thread that draws.
//!
//! ```no_run
//! let client = feather_net::Client::new("Feather/0.1").unwrap();
//! let response = client.get("https://example.com/").unwrap();
//! assert_eq!(response.status, 200);
//! println!("{}", response.text_lossy());
//! ```

use std::ffi::c_void;
use std::fmt;

/// WinHTTP's code for a certificate or TLS failure.
const ERROR_WINHTTP_SECURE_FAILURE: u32 = 12175;

/// Largest body [`Client::get`] accepts unless told otherwise.
pub const DEFAULT_MAX_BODY: usize = 64 * 1024 * 1024;

#[repr(C)]
struct RawResponse {
    stage: u32,
    error: u32,
    status: u32,
    body: *mut u8,
    body_len: usize,
    headers: *mut u16,
    headers_len: usize,
    final_url: *mut u16,
    final_url_len: usize,
}

unsafe extern "C" {
    fn feather_net_session_new(user_agent: *const u16) -> *mut c_void;
    fn feather_net_session_free(session: *mut c_void);
    fn feather_net_get(
        session: *mut c_void,
        url: *const u16,
        max_body: usize,
        out: *mut RawResponse,
    ) -> i32;
    fn feather_net_response_free(response: *mut RawResponse);
}

/// Why a request produced no response.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// The text is not an `http:` or `https:` URL.
    InvalidUrl,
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

/// A complete response. A 404 or 500 is still a `Response`.
#[derive(Debug, Clone)]
pub struct Response {
    /// The address the body came from, after any redirects.
    pub url: String,
    pub status: u16,
    /// Header names as the server sent them, in order.
    pub headers: Vec<(String, String)>,
    /// The body with any gzip or deflate transfer coding already removed.
    pub body: Vec<u8>,
}

impl Response {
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

// SAFETY: `get` takes `&self` and uses the client only to read `max_body`
// and to open a connection and a request on the session handle; both of
// those belong to the one call. WinHTTP allows a session handle to be used
// by several threads at once, and the native side keeps no state of its
// own between calls. So several threads may fetch through one client at
// the same time, which is how a page's pictures are fetched.
unsafe impl Sync for Client {}

impl Client {
    pub fn new(user_agent: &str) -> Result<Self, Error> {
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

    /// Fetches `url` with GET, following redirects.
    pub fn get(&self, url: &str) -> Result<Response, Error> {
        if url.contains('\0') {
            return Err(Error::InvalidUrl);
        }
        let url = wide(url);
        let mut raw = RawResponse {
            stage: 0,
            error: 0,
            status: 0,
            body: std::ptr::null_mut(),
            body_len: 0,
            headers: std::ptr::null_mut(),
            headers_len: 0,
            final_url: std::ptr::null_mut(),
            final_url_len: 0,
        };
        // SAFETY: the session is live for as long as `self`, `url` is
        // NUL-terminated, and `raw` is a valid place to write the result.
        let ok = unsafe { feather_net_get(self.session, url.as_ptr(), self.max_body, &mut raw) };
        if ok == 0 {
            let code = raw.error;
            return Err(match raw.stage {
                1 => Error::InvalidUrl,
                2..=4 if code == ERROR_WINHTTP_SECURE_FAILURE => Error::Insecure { code },
                2 | 3 => Error::Connect { code },
                4 | 5 => Error::Transfer { code },
                6 => Error::TooLarge,
                _ => Error::System { code },
            });
        }
        let status = raw.status as u16;
        // SAFETY: on success the three buffers are valid for the lengths
        // given, and stay so until `feather_net_response_free`.
        let (body, headers, final_url) = unsafe {
            (
                std::slice::from_raw_parts(raw.body, raw.body_len).to_vec(),
                String::from_utf16_lossy(std::slice::from_raw_parts(raw.headers, raw.headers_len)),
                String::from_utf16_lossy(std::slice::from_raw_parts(
                    raw.final_url,
                    raw.final_url_len,
                )),
            )
        };
        // SAFETY: `raw` was filled by `feather_net_get` and is freed once.
        unsafe { feather_net_response_free(&mut raw) };
        Ok(Response {
            url: final_url,
            status,
            headers: parse_headers(&headers),
            body,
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
}
