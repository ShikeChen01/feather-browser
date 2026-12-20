//! WebSockets (RFC 6455): the opening handshake, then whole messages.
//! [`WebSocket::receive`] blocks, so a socket is read on a thread of its own
//! while another sends; any thread may [`abort`](WebSocket::abort) it, which
//! ends a receive in progress.

#[cfg(windows)]
use std::ffi::c_void;

/// The largest message [`WebSocket::receive`] accepts (larger ones fail
/// the connection).
pub const MAX_MESSAGE: usize = 16 << 20;

#[cfg(windows)]
#[repr(C)]
struct RawConnect {
    url: *const u16,
    url_len: usize,
    secure: u32,
    user_agent: *const u16,
    headers: *const u16,
    headers_len: usize,
}

#[cfg(windows)]
#[repr(C)]
struct RawResult {
    error: u32,
    status: u32,
    protocol: [u16; 128],
    protocol_len: usize,
}

#[cfg(windows)]
const WS_FAILED: i32 = -1;
#[cfg(windows)]
const WS_BINARY: i32 = 0;
#[cfg(windows)]
const WS_BINARY_PART: i32 = 1;
#[cfg(windows)]
const WS_TEXT: i32 = 2;
#[cfg(windows)]
const WS_TEXT_PART: i32 = 3;

#[cfg(windows)]
unsafe extern "C" {
    fn feather_ws_connect(request: *const RawConnect, out: *mut RawResult) -> *mut c_void;
    fn feather_ws_send(ws: *mut c_void, binary: u32, data: *const u8, len: usize) -> i32;
    fn feather_ws_receive(
        ws: *mut c_void,
        buffer: *mut u8,
        cap: usize,
        read: *mut usize,
        error: *mut u32,
    ) -> i32;
    fn feather_ws_close_status(
        ws: *mut c_void,
        code: *mut u16,
        reason: *mut u8,
        cap: usize,
        len: *mut usize,
    ) -> i32;
    fn feather_ws_shutdown(ws: *mut c_void, code: u16, reason: *const u8, len: usize) -> i32;
    fn feather_ws_abort(ws: *mut c_void);
    fn feather_ws_free(ws: *mut c_void);
}

/// What arrived on a socket.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Message {
    Text(String),
    Binary(Vec<u8>),
    /// The server's close frame: its code (1005 when it had none) and
    /// reason.
    Close {
        code: u16,
        reason: String,
    },
}

/// Why a WebSocket failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WebSocketError {
    InvalidUrl,
    /// The handshake did not end in `101 Switching Protocols`.
    Handshake {
        status: u32,
        code: u32,
    },
    /// The connection broke (or was aborted).
    Connection {
        code: u32,
    },
    /// A message larger than [`MAX_MESSAGE`], or text that is not UTF-8.
    BadMessage,
}

impl std::fmt::Display for WebSocketError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            WebSocketError::InvalidUrl => f.write_str("not a ws: or wss: URL"),
            WebSocketError::Handshake { status, code } => {
                write!(f, "the handshake failed (status {status}, error {code})")
            }
            WebSocketError::Connection { code } => {
                write!(f, "the connection failed (error {code})")
            }
            WebSocketError::BadMessage => f.write_str("a message was too large or not valid UTF-8"),
        }
    }
}

impl std::error::Error for WebSocketError {}

/// An open WebSocket.
pub struct WebSocket {
    #[cfg(windows)]
    raw: *mut c_void,
    #[cfg(windows)]
    protocol: String,
    #[cfg(unix)]
    inner: crate::unix_ws::UnixWebSocket,
}

#[cfg(windows)]
// SAFETY: the native socket serializes its handle behind a mutex, and
// WinHTTP allows one send and one receive to run at once on a socket;
// `abort` is safe from any thread.
unsafe impl Send for WebSocket {}
#[cfg(windows)]
// SAFETY: as above; every method takes `&self` and the native side keeps
// its own state consistent.
unsafe impl Sync for WebSocket {}

#[cfg(windows)]
fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

impl WebSocket {
    /// Connects to `url` (`ws:` or `wss:`), offering `protocols`, sending
    /// `origin` as `Origin` (blocking until the handshake is done).
    pub fn connect(
        url: &str,
        protocols: &[String],
        origin: &str,
        user_agent: &str,
    ) -> Result<WebSocket, WebSocketError> {
        #[cfg(windows)]
        {
            let (secure, rest) = if let Some(r) = url.strip_prefix("wss://") {
                (true, r)
            } else if let Some(r) = url.strip_prefix("ws://") {
                (false, r)
            } else {
                return Err(WebSocketError::InvalidUrl);
            };
            if rest.is_empty() || rest.contains(['\r', '\n', '\0']) {
                return Err(WebSocketError::InvalidUrl);
            }
            let http = format!("{}://{rest}", if secure { "https" } else { "http" });
            let mut headers = String::new();
            if !origin.is_empty() && !origin.contains(['\r', '\n']) {
                headers.push_str(&format!("Origin: {origin}\r\n"));
            }
            let offered: Vec<&str> = protocols
                .iter()
                .map(String::as_str)
                .filter(|p| !p.contains(['\r', '\n', ',']))
                .collect();
            if !offered.is_empty() {
                headers.push_str(&format!(
                    "Sec-WebSocket-Protocol: {}\r\n",
                    offered.join(", ")
                ));
            }
            let url_w: Vec<u16> = http.encode_utf16().collect();
            let agent = wide(user_agent);
            let headers_w: Vec<u16> = headers.encode_utf16().collect();
            let request = RawConnect {
                url: url_w.as_ptr(),
                url_len: url_w.len(),
                secure: u32::from(secure),
                user_agent: agent.as_ptr(),
                headers: headers_w.as_ptr(),
                headers_len: headers_w.len(),
            };
            let mut result = RawResult {
                error: 0,
                status: 0,
                protocol: [0; 128],
                protocol_len: 0,
            };
            // SAFETY: every pointer is valid for the call; `result` is written
            // by the callee only.
            let raw = unsafe { feather_ws_connect(&request, &mut result) };
            if raw.is_null() {
                return Err(WebSocketError::Handshake {
                    status: result.status,
                    code: result.error,
                });
            }
            let len = result.protocol_len.min(result.protocol.len());
            let protocol = String::from_utf16_lossy(&result.protocol[..len]);
            Ok(WebSocket { raw, protocol })
        }
        #[cfg(unix)]
        {
            let inner = crate::unix_ws::UnixWebSocket::connect(url, protocols, origin, user_agent)?;
            Ok(WebSocket { inner })
        }
    }

    /// The subprotocol the server chose (`""`: none).
    pub fn protocol(&self) -> &str {
        #[cfg(windows)]
        {
            &self.protocol
        }
        #[cfg(unix)]
        {
            self.inner.protocol()
        }
    }

    pub fn send_text(&self, text: &str) -> bool {
        #[cfg(windows)]
        // SAFETY: `raw` is live until drop; the bytes are valid for the call.
        unsafe {
            feather_ws_send(self.raw, 0, text.as_ptr(), text.len()) == 1
        }
        #[cfg(unix)]
        {
            self.inner.send_text(text)
        }
    }

    pub fn send_binary(&self, bytes: &[u8]) -> bool {
        #[cfg(windows)]
        // SAFETY: as in `send_text`.
        unsafe {
            feather_ws_send(self.raw, 1, bytes.as_ptr(), bytes.len()) == 1
        }
        #[cfg(unix)]
        {
            self.inner.send_binary(bytes)
        }
    }

    /// Blocks for the next whole message.
    pub fn receive(&self) -> Result<Message, WebSocketError> {
        #[cfg(windows)]
        {
            let mut message: Vec<u8> = Vec::new();
            let mut chunk = vec![0u8; 64 * 1024];
            loop {
                let mut read = 0usize;
                let mut error = 0u32;
                // SAFETY: `chunk` is writable for its length.
                let kind = unsafe {
                    feather_ws_receive(
                        self.raw,
                        chunk.as_mut_ptr(),
                        chunk.len(),
                        &mut read,
                        &mut error,
                    )
                };
                if kind == WS_FAILED {
                    return Err(WebSocketError::Connection { code: error });
                }
                let read = read.min(chunk.len());
                if message.len() + read > MAX_MESSAGE || message.try_reserve(read).is_err() {
                    return Err(WebSocketError::BadMessage);
                }
                message.extend_from_slice(&chunk[..read]);
                match kind {
                    WS_BINARY => return Ok(Message::Binary(message)),
                    WS_TEXT => {
                        return String::from_utf8(message)
                            .map(Message::Text)
                            .map_err(|_| WebSocketError::BadMessage);
                    }
                    WS_BINARY_PART | WS_TEXT_PART => continue,
                    _ => {
                        let mut code = 1005u16;
                        let mut reason = [0u8; 128];
                        let mut len = 0usize;
                        // SAFETY: `reason` is writable for its length.
                        unsafe {
                            feather_ws_close_status(
                                self.raw,
                                &mut code,
                                reason.as_mut_ptr(),
                                reason.len(),
                                &mut len,
                            )
                        };
                        let reason =
                            String::from_utf8_lossy(&reason[..len.min(reason.len())]).into_owned();
                        return Ok(Message::Close { code, reason });
                    }
                }
            }
        }
        #[cfg(unix)]
        {
            self.inner.receive()
        }
    }

    /// Starts the closing handshake (`code` 0: a close frame without a
    /// code); [`receive`](Self::receive) then returns the server's close.
    pub fn close(&self, code: u16, reason: &str) -> bool {
        #[cfg(windows)]
        {
            let reason = if reason.len() > 123 { "" } else { reason };
            // SAFETY: `raw` is live; the bytes are valid for the call.
            unsafe { feather_ws_shutdown(self.raw, code, reason.as_ptr(), reason.len()) == 1 }
        }
        #[cfg(unix)]
        {
            self.inner.close(code, reason)
        }
    }

    /// Drops the connection at once; a blocked receive returns an error.
    pub fn abort(&self) {
        #[cfg(windows)]
        // SAFETY: `raw` is live until drop; abort is idempotent.
        unsafe {
            feather_ws_abort(self.raw);
        }
        #[cfg(unix)]
        self.inner.abort();
    }
}

#[cfg(windows)]
impl Drop for WebSocket {
    fn drop(&mut self) {
        // SAFETY: `raw` came from `feather_ws_connect` and is freed once.
        unsafe { feather_ws_free(self.raw) }
    }
}
