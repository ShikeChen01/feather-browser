#![forbid(unsafe_code)]
//! Chrome DevTools Protocol (CDP) HTTP discovery and RFC 6455 WebSocket
//! server for the Feather browser engine.
//!
//! No third-party dependencies; SHA-1 (for `Sec-WebSocket-Accept`) and the
//! random browser, target, and session IDs come from Windows CNG through
//! `feather-wincrypto`.
//! Strictly bound to `127.0.0.1` with Host-header DNS-rebinding protection and
//! an `Origin` allow-list (Chrome's `--remote-allow-origins`), iterative
//! depth-capped JSON parsing/serialization, RFC 6455 framing with strict size
//! caps, and full flattened-session + direct-page multiplexing.

pub mod http;
pub mod json;
pub mod protocol;
pub mod server;
pub mod ws;

pub use crate::http::{is_allowed_host, is_allowed_origin};
pub use crate::json::{JsonError, JsonValue, MAX_DEPTH as MAX_JSON_DEPTH};
pub use crate::protocol::{
    BrowserVersion, CdpBackend, CdpError, MockBackend, RecordedCommand, TargetInfo, error_code,
    random_session_id, random_target_id,
};
pub use crate::server::{CdpServer, CdpServerConfig, EventSink, Server, ServerHandle};
pub use crate::ws::{
    CloseFrame, DEFAULT_MAX_FRAME_BYTES, DEFAULT_MAX_MESSAGE_BYTES, Opcode, WsError, WsFrame,
    WsMessage, base64_encode, compute_accept_key, sha1,
};
