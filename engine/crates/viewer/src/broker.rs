#![forbid(unsafe_code)]
//! Multi-process browser broker and typed IPC protocol for sandboxed content
//! workers (`feather-viewer --content-worker`).
//!
//! Each [`SandboxedTab`] launches an isolated content process inside a Windows
//! sandbox (AppContainer + Low-IL restricted token + private desktop + Kernel
//! ACG + child-process blocking + strict handle checks + Job Object memory cap),
//! shares a single brokered [`SharedFrameSlot`] for zero-copy RGBA8888 pixel
//! transport, and proxies every HTTP/HTTPS fetch through the broker's
//! [`BrowserSession`] (`CookieJar`, `HttpCache`, `DomainBlocklist`).

use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use feather_cdp::JsonValue;
use feather_fetch::{
    CacheMode, CredentialsMode, FetchError, FetchRequest, RedirectMode, RequestMode,
};
use feather_sandbox::{
    DEFAULT_CONTENT_MEMORY_LIMIT, FrameHeader, FrameReadyNotice, IpcError, SandboxPolicy,
    SandboxedProcess, SharedFrameSlot, ShmAccess, ShmError, SpawnOptions,
};
use feather_security::{base64_decode, base64_encode};
use feather_url::Url;

use crate::{BrowserSession, Modifiers, PointerKind};

/// Default maximum width (in device pixels) reserved in [`SharedFrameSlot`].
pub const DEFAULT_MAX_FRAME_WIDTH: u32 = 1920;

/// Default maximum height (in device pixels) reserved in [`SharedFrameSlot`].
pub const DEFAULT_MAX_FRAME_HEIGHT: u32 = 1080;

/// Maximum raw HTTP body bytes proxied in a single IPC fetch frame (8 MiB raw ->
/// ~10.7 MiB base64 JSON, staying strictly under `MAX_IPC_MESSAGE_BYTES` = 16 MiB).
pub const MAX_BROKER_FETCH_BODY_BYTES: usize = 8 * 1024 * 1024;

/// Maximum console log entries buffered per worker tab.
pub const MAX_CONSOLE_LOG_ENTRIES: usize = 500;

/// Maximum JS modal dialog records buffered per worker tab.
pub const MAX_DIALOG_LOG_ENTRIES: usize = 200;

/// Maximum uncaught exception records streamed in a single IPC batch.
pub const MAX_EXCEPTION_LOG_ENTRIES: usize = 500;

/// Maximum broker network request entries buffered per tab.
pub const MAX_NETWORK_LOG_ENTRIES: usize = 500;

/// Maximum UTF-8 bytes kept as a text body preview for one network request.
pub const MAX_NETWORK_BODY_PREVIEW_BYTES: usize = 64 * 1024;

/// Maximum total bytes buffered across stored network response bodies per tab (8 MiB).
pub const MAX_RESPONSE_BODY_TOTAL_BYTES: usize = 8 * 1024 * 1024;

/// Maximum bytes stored for a single network response body (2 MiB).
pub const MAX_RESPONSE_BODY_ENTRY_BYTES: usize = 2 * 1024 * 1024;

/// Maximum extra HTTP headers stored per tab via `Network.setExtraHTTPHeaders`.
pub const MAX_EXTRA_HEADERS: usize = 64;

/// A single `console.*` message or runtime error captured from a content worker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConsoleLogEntry {
    pub id: u64,
    pub level: String,
    pub text: String,
    pub url: String,
    pub timestamp_ms: u64,
}

/// A single uncaught JavaScript exception recorded by a content worker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExceptionRecord {
    pub id: u64,
    pub text: String,
    pub name: String,
    pub message: String,
    pub url: String,
    pub line: u32,
    pub column: u32,
    pub timestamp_ms: u64,
}

/// A single JavaScript modal dialog (`alert`, `confirm`, `prompt`) recorded by a worker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DialogRecord {
    pub id: u64,
    pub kind: String,
    pub message: String,
    pub default_value: Option<String>,
    pub accepted: bool,
    pub response: Option<String>,
    pub url: String,
    pub timestamp_ms: u64,
}

/// Optional broker-side observer invoked synchronously as content-worker
/// telemetry and broker-proxied network lifecycle events arrive.
pub trait BrokerEventObserver: Send + Sync + 'static {
    fn on_console(&self, _entry: &ConsoleLogEntry) {}
    fn on_exception(&self, _record: &ExceptionRecord) {}
    fn on_dialog(&self, _record: &DialogRecord) {}
    fn on_network_request_will_be_sent(
        &self,
        _id: u64,
        _method: &str,
        _url: &str,
        _headers: &[(String, String)],
        _is_subresource: bool,
        _timestamp_ms: u64,
    ) {
    }
    fn on_network_response_received(&self, _entry: &NetworkLogEntry) {}
    fn on_network_loading_finished(
        &self,
        _id: u64,
        _encoded_data_length: usize,
        _timestamp_ms: u64,
    ) {
    }
    fn on_network_loading_failed(
        &self,
        _id: u64,
        _error: &str,
        _blocked: bool,
        _timestamp_ms: u64,
    ) {
    }
    fn on_fetch_request_paused(&self, _paused: &PausedRequestInfo) {}
}

// =========================================================================
// CDP Fetch.* Request Interception Hub (Deadlock-Free Broker Bridge)
// =========================================================================

/// Maximum time a paused intercepted fetch waits for a CDP client to respond
/// with `Fetch.continueRequest` / `fulfillRequest` / `failRequest` before
/// cleanly falling through as `Continue`.
const FETCH_INTERCEPT_TIMEOUT: Duration = Duration::from_secs(30);

/// URL/resource pattern registered via `Fetch.enable`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FetchPattern {
    pub url_pattern: String,
    pub resource_type: Option<String>,
}

impl FetchPattern {
    pub fn matches(&self, url: &str, resource_type: &str) -> bool {
        if let Some(rt) = &self.resource_type
            && !rt.is_empty()
            && !rt.eq_ignore_ascii_case(resource_type)
        {
            return false;
        }
        wildcard_match(&self.url_pattern, url)
    }
}

/// Iterative O(n*m) glob matcher supporting `*`, `?`, and `\*` / `\?` escapes.
fn wildcard_match(pattern: &str, text: &str) -> bool {
    if pattern.is_empty() || pattern == "*" {
        return true;
    }
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    let mut star_pi: Option<usize> = None;
    let mut star_ti: usize = 0;

    while ti < t.len() {
        if pi < p.len() {
            if p[pi] == '\\' && pi + 1 < p.len() {
                if p[pi + 1] == t[ti] {
                    pi += 2;
                    ti += 1;
                    continue;
                }
            } else if p[pi] == '*' {
                star_pi = Some(pi);
                star_ti = ti;
                pi += 1;
                continue;
            } else if p[pi] == '?' || p[pi] == t[ti] {
                pi += 1;
                ti += 1;
                continue;
            }
        }
        if let Some(sp) = star_pi {
            star_ti += 1;
            ti = star_ti;
            pi = sp + 1;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

/// Metadata emitted to CDP clients in `Fetch.requestPaused`.
#[derive(Debug, Clone)]
pub struct PausedRequestInfo {
    pub request_id: String,
    pub network_id: String,
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub post_data: Option<String>,
    pub resource_type: String,
}

/// Resolution supplied by a CDP client for a paused intercepted request.
#[derive(Debug, Clone)]
pub enum FetchDecision {
    Continue {
        url: Option<String>,
        method: Option<String>,
        headers: Option<Vec<(String, String)>>,
        post_data: Option<Vec<u8>>,
    },
    Fulfill {
        status: u16,
        status_text: String,
        headers: Vec<(String, String)>,
        body: Vec<u8>,
    },
    Fail {
        error_reason: String,
    },
}

#[derive(Default)]
struct FetchHubInner {
    patterns: Vec<FetchPattern>,
    pending: HashMap<String, mpsc::SyncSender<FetchDecision>>,
}

/// Deadlock-free request interception hub shared between a brokered
/// [`SandboxedTab`] and its CDP WebSocket handler.
///
/// Resolving paused requests (`Fetch.continueRequest` / `fulfillRequest` /
/// `failRequest`) and disabling interception (`Fetch.disable`) operate
/// directly on this hub without ever queuing onto the tab's command loop.
pub struct FetchInterceptHub {
    enabled: AtomicBool,
    next_id: AtomicU64,
    inner: Mutex<FetchHubInner>,
}

impl FetchInterceptHub {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            enabled: AtomicBool::new(false),
            next_id: AtomicU64::new(1),
            inner: Mutex::new(FetchHubInner::default()),
        })
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled.load(Ordering::Acquire)
    }

    pub fn enable(&self, patterns: Vec<FetchPattern>) {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.patterns = if patterns.is_empty() {
            vec![FetchPattern {
                url_pattern: "*".to_owned(),
                resource_type: None,
            }]
        } else {
            patterns
        };
        self.enabled.store(true, Ordering::Release);
    }

    /// Disables interception and immediately releases every paused request
    /// with [`FetchDecision::Continue`] so no tab thread can remain blocked.
    pub fn disable(&self) {
        self.enabled.store(false, Ordering::Release);
        let drained: Vec<mpsc::SyncSender<FetchDecision>> = {
            let mut guard = self
                .inner
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            guard.patterns.clear();
            guard.pending.drain().map(|(_, tx)| tx).collect()
        };
        for tx in drained {
            let _ = tx.try_send(FetchDecision::Continue {
                url: None,
                method: None,
                headers: None,
                post_data: None,
            });
        }
    }

    pub fn resolve(&self, request_id: &str, decision: FetchDecision) -> Result<(), String> {
        let tx = {
            let mut guard = self
                .inner
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            guard.pending.remove(request_id)
        };
        let Some(tx) = tx else {
            return Err(format!("unknown or already resolved requestId '{request_id}'"));
        };
        let _ = tx.try_send(decision);
        Ok(())
    }

    /// If interception is enabled and a registered pattern matches `(url, resource_type)`,
    /// registers a one-shot waiter, invokes `emit_paused` with the [`PausedRequestInfo`],
    /// and blocks up to 30s until a CDP client resolves or disables interception.
    #[allow(clippy::too_many_arguments)]
    pub fn pause_if_matched<F>(
        &self,
        network_id: u64,
        method: &str,
        url: &str,
        headers: &[(String, String)],
        post_data: Option<String>,
        resource_type: &str,
        emit_paused: F,
    ) -> Option<FetchDecision>
    where
        F: FnOnce(&PausedRequestInfo),
    {
        if !self.is_enabled() {
            return None;
        }
        let (request_id, rx) = {
            let mut guard = self
                .inner
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if !self.enabled.load(Ordering::Acquire) {
                return None;
            }
            if !guard
                .patterns
                .iter()
                .any(|p| p.matches(url, resource_type))
            {
                return None;
            }
            let seq = self.next_id.fetch_add(1, Ordering::Relaxed);
            let request_id = format!("interception-job-{seq}");
            let (tx, rx) = mpsc::sync_channel(1);
            guard.pending.insert(request_id.clone(), tx);
            (request_id, rx)
        };

        let info = PausedRequestInfo {
            request_id: request_id.clone(),
            network_id: network_id.to_string(),
            method: method.to_owned(),
            url: url.to_owned(),
            headers: headers.to_vec(),
            post_data,
            resource_type: resource_type.to_owned(),
        };
        emit_paused(&info);

        match rx.recv_timeout(FETCH_INTERCEPT_TIMEOUT) {
            Ok(decision) => Some(decision),
            Err(_) => {
                let mut guard = self
                    .inner
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                guard.pending.remove(&request_id);
                Some(FetchDecision::Continue {
                    url: None,
                    method: None,
                    headers: None,
                    post_data: None,
                })
            }
        }
    }
}

impl Default for FetchInterceptHub {
    fn default() -> Self {
        Self {
            enabled: AtomicBool::new(false),
            next_id: AtomicU64::new(1),
            inner: Mutex::new(FetchHubInner::default()),
        }
    }
}

impl Drop for FetchInterceptHub {
    fn drop(&mut self) {
        self.disable();
    }
}

/// Parses optional `patterns` array from CDP `Fetch.enable` params.
pub fn parse_fetch_patterns(params: &JsonValue) -> Vec<FetchPattern> {
    let Some(arr) = params.get("patterns").and_then(JsonValue::as_array) else {
        return vec![FetchPattern {
            url_pattern: "*".to_owned(),
            resource_type: None,
        }];
    };
    if arr.is_empty() {
        return vec![FetchPattern {
            url_pattern: "*".to_owned(),
            resource_type: None,
        }];
    }
    arr.iter()
        .take(256)
        .map(|item| FetchPattern {
            url_pattern: item
                .get("urlPattern")
                .and_then(JsonValue::as_str)
                .unwrap_or("*")
                .to_owned(),
            resource_type: item
                .get("resourceType")
                .and_then(JsonValue::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_owned),
        })
        .collect()
}

fn parse_cdp_header_entries(val: &JsonValue) -> Result<Vec<(String, String)>, String> {
    let Some(arr) = val.as_array() else {
        return Err("headers must be an array of {name, value} objects".to_owned());
    };
    let mut out = Vec::with_capacity(arr.len().min(256));
    for item in arr.iter().take(256) {
        let Some(name) = item.get("name").and_then(JsonValue::as_str) else {
            return Err("header entry missing string 'name'".to_owned());
        };
        let Some(value) = item.get("value").and_then(JsonValue::as_str) else {
            return Err("header entry missing string 'value'".to_owned());
        };
        if name.bytes().any(|b| b == b'\r' || b == b'\n' || b == 0)
            || value.bytes().any(|b| b == b'\r' || b == b'\n' || b == 0)
        {
            return Err("header names and values must not contain CR, LF, or NUL".to_owned());
        }
        out.push((name.to_owned(), value.to_owned()));
    }
    Ok(out)
}

/// Parses CDP `Fetch.continueRequest` params into `(requestId, FetchDecision::Continue)`.
pub fn parse_fetch_continue_decision(
    params: &JsonValue,
) -> Result<(String, FetchDecision), String> {
    let request_id = params
        .get("requestId")
        .and_then(JsonValue::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "missing string 'requestId' parameter".to_owned())?
        .to_owned();
    let url = params
        .get("url")
        .and_then(JsonValue::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let method = params
        .get("method")
        .and_then(JsonValue::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let headers = match params.get("headers") {
        None | Some(JsonValue::Null) => None,
        Some(v) => Some(parse_cdp_header_entries(v)?),
    };
    let post_data = match params.get("postData") {
        None | Some(JsonValue::Null) => None,
        Some(v) => {
            let b64 = v
                .as_str()
                .ok_or_else(|| "'postData' must be a base64 string".to_owned())?;
            let decoded = base64_decode(b64)
                .ok_or_else(|| "'postData' is not valid base64".to_owned())?;
            if decoded.len() > MAX_BROKER_FETCH_BODY_BYTES {
                return Err("postData exceeds maximum broker body limit".to_owned());
            }
            Some(decoded)
        }
    };
    Ok((
        request_id,
        FetchDecision::Continue {
            url,
            method,
            headers,
            post_data,
        },
    ))
}

/// Parses CDP `Fetch.fulfillRequest` params into `(requestId, FetchDecision::Fulfill)`.
pub fn parse_fetch_fulfill_decision(
    params: &JsonValue,
) -> Result<(String, FetchDecision), String> {
    let request_id = params
        .get("requestId")
        .and_then(JsonValue::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "missing string 'requestId' parameter".to_owned())?
        .to_owned();
    let raw_code = params
        .get("responseCode")
        .and_then(JsonValue::as_i64)
        .ok_or_else(|| "missing integer 'responseCode' parameter".to_owned())?;
    let status = u16::try_from(raw_code)
        .ok()
        .filter(|&c| (100..=599).contains(&c))
        .ok_or_else(|| "'responseCode' must be in 100..=599".to_owned())?;
    let status_text = params
        .get("responsePhrase")
        .and_then(JsonValue::as_str)
        .unwrap_or(match status {
            200 => "OK",
            201 => "Created",
            204 => "No Content",
            301 => "Moved Permanently",
            302 => "Found",
            304 => "Not Modified",
            400 => "Bad Request",
            401 => "Unauthorized",
            403 => "Forbidden",
            404 => "Not Found",
            500 => "Internal Server Error",
            _ => "",
        })
        .to_owned();
    let headers = match params.get("responseHeaders") {
        None | Some(JsonValue::Null) => Vec::new(),
        Some(v) => parse_cdp_header_entries(v)?,
    };
    let body = match params.get("body") {
        None | Some(JsonValue::Null) => Vec::new(),
        Some(v) => {
            let b64 = v
                .as_str()
                .ok_or_else(|| "'body' must be a base64 string".to_owned())?;
            let decoded = base64_decode(b64)
                .ok_or_else(|| "'body' is not valid base64".to_owned())?;
            if decoded.len() > MAX_BROKER_FETCH_BODY_BYTES {
                return Err("fulfill body exceeds maximum broker body limit".to_owned());
            }
            decoded
        }
    };
    Ok((
        request_id,
        FetchDecision::Fulfill {
            status,
            status_text,
            headers,
            body,
        },
    ))
}

/// Parses CDP `Fetch.failRequest` params into `(requestId, FetchDecision::Fail)`.
pub fn parse_fetch_fail_decision(
    params: &JsonValue,
) -> Result<(String, FetchDecision), String> {
    let request_id = params
        .get("requestId")
        .and_then(JsonValue::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "missing string 'requestId' parameter".to_owned())?
        .to_owned();
    let error_reason = params
        .get("errorReason")
        .and_then(JsonValue::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or("Failed")
        .to_owned();
    Ok((request_id, FetchDecision::Fail { error_reason }))
}

/// Formats a [`PausedRequestInfo`] as CDP `Fetch.requestPaused` event parameters.
pub fn paused_request_to_cdp_json(paused: &PausedRequestInfo, frame_id: &str) -> JsonValue {
    let hdr_obj = JsonValue::Object(
        paused
            .headers
            .iter()
            .map(|(k, v)| (k.clone(), JsonValue::from(v.as_str())))
            .collect(),
    );
    let mut req_obj = JsonValue::obj([
        ("url", JsonValue::from(paused.url.as_str())),
        ("method", JsonValue::from(paused.method.as_str())),
        ("headers", hdr_obj),
        ("initialPriority", JsonValue::from("High")),
        (
            "referrerPolicy",
            JsonValue::from("strict-origin-when-cross-origin"),
        ),
    ]);
    if let Some(pd) = &paused.post_data {
        req_obj.set("hasPostData", JsonValue::Bool(true));
        req_obj.set("postData", JsonValue::from(pd.as_str()));
    }
    JsonValue::obj([
        ("requestId", JsonValue::from(paused.request_id.as_str())),
        ("request", req_obj),
        ("frameId", JsonValue::from(frame_id)),
        ("resourceType", JsonValue::from(paused.resource_type.as_str())),
        ("networkId", JsonValue::from(paused.network_id.as_str())),
    ])
}

#[derive(Debug, Clone)]
struct ResponseBodyEntry {
    id: u64,
    bytes: Vec<u8>,
    is_base64: bool,
}

/// Bounded FIFO ring buffer storing recent network response bodies per tab.
#[derive(Debug, Default)]
struct ResponseBodyStore {
    entries: VecDeque<ResponseBodyEntry>,
    total_bytes: usize,
    max_total_bytes: usize,
    max_entry_bytes: usize,
}

impl ResponseBodyStore {
    fn new(max_total_bytes: usize, max_entry_bytes: usize) -> Self {
        Self {
            entries: VecDeque::new(),
            total_bytes: 0,
            max_total_bytes,
            max_entry_bytes,
        }
    }

    fn insert(&mut self, id: u64, bytes: Vec<u8>, is_base64: bool) {
        let len = bytes.len();
        if len > self.max_entry_bytes || len > self.max_total_bytes {
            return;
        }
        while self.total_bytes.saturating_add(len) > self.max_total_bytes {
            let Some(evicted) = self.entries.pop_front() else {
                self.total_bytes = 0;
                break;
            };
            self.total_bytes = self.total_bytes.saturating_sub(evicted.bytes.len());
        }
        self.total_bytes = self.total_bytes.saturating_add(len);
        self.entries.push_back(ResponseBodyEntry {
            id,
            bytes,
            is_base64,
        });
    }

    fn get(&self, id: u64) -> Option<(String, bool)> {
        let entry = self.entries.iter().find(|e| e.id == id)?;
        if entry.is_base64 {
            Some((base64_encode(&entry.bytes), true))
        } else {
            Some((String::from_utf8_lossy(&entry.bytes).into_owned(), false))
        }
    }
}

/// A single HTTP/HTTPS/file/blocked request observed by the trusted broker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetworkLogEntry {
    pub id: u64,
    pub method: String,
    pub url: String,
    pub final_url: String,
    pub status: u16,
    pub status_text: String,
    pub ok: bool,
    pub blocked: bool,
    pub is_subresource: bool,
    pub content_type: Option<String>,
    pub request_headers: Vec<(String, String)>,
    pub response_headers: Vec<(String, String)>,
    pub request_bytes: usize,
    pub response_bytes: usize,
    pub duration_ms: u64,
    pub timestamp_ms: u64,
    pub error: Option<String>,
    pub body_preview: Option<String>,
}

/// Maximum time [`SandboxedTab::shutdown`] waits for a worker to exit cleanly
/// after `Shutdown` before forcefully terminating its Job Object.
const SHUTDOWN_WAIT: Duration = Duration::from_millis(750);

/// Errors returned by [`SandboxedTab`] broker operations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BrokerError {
    /// Failed to spawn or manage the sandboxed content process.
    Sandbox(feather_sandbox::Error),
    /// Shared framebuffer allocation or validation failed.
    Shm(ShmError),
    /// Non-EOF IPC framing error.
    Ipc(IpcError),
    /// The sandboxed content worker died, crashed, or hit its Job Object memory cap.
    WorkerCrashed,
    /// Received malformed or unexpected protocol message from the content worker.
    Protocol(String),
    /// The content worker returned a structured command error.
    WorkerError(String),
    /// Caller supplied invalid configuration or command arguments.
    InvalidArgument(&'static str),
}

impl fmt::Display for BrokerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            BrokerError::Sandbox(err) => write!(f, "sandbox error: {err}"),
            BrokerError::Shm(err) => write!(f, "shared framebuffer error: {err}"),
            BrokerError::Ipc(err) => write!(f, "IPC error: {err}"),
            BrokerError::WorkerCrashed => {
                f.write_str("sandboxed content worker crashed or terminated unexpectedly")
            }
            BrokerError::Protocol(msg) => write!(f, "broker protocol error: {msg}"),
            BrokerError::WorkerError(msg) => write!(f, "content worker error: {msg}"),
            BrokerError::InvalidArgument(msg) => write!(f, "invalid broker argument: {msg}"),
        }
    }
}

impl std::error::Error for BrokerError {}

impl From<feather_sandbox::Error> for BrokerError {
    fn from(err: feather_sandbox::Error) -> Self {
        BrokerError::Sandbox(err)
    }
}

impl From<ShmError> for BrokerError {
    fn from(err: ShmError) -> Self {
        BrokerError::Shm(err)
    }
}

/// Configuration for spawning a [`SandboxedTab`].
#[derive(Debug, Clone)]
pub struct SandboxedTabConfig {
    /// Maximum framebuffer width in device pixels reserved in [`SharedFrameSlot`].
    pub max_width: u32,
    /// Maximum framebuffer height in device pixels reserved in [`SharedFrameSlot`].
    pub max_height: u32,
    /// Hard per-process private memory cap enforced by the Windows Job Object.
    pub memory_limit_bytes: usize,
    /// Kernel sandbox policy applied to the spawned content worker.
    pub sandbox_policy: SandboxPolicy,
}

impl SandboxedTabConfig {
    /// Returns the default Windows sandbox policy for a Direct2D/DirectWrite
    /// content worker with the given private memory limit.
    ///
    /// Empirically verified on Windows 11: `feather-gfx` (and `feather-viewer`)
    /// statically link `user32.dll` and `gdi32.dll` alongside Direct2D,
    /// DirectWrite, and WIC. Under `win32k_lockdown = true`
    /// (`PROCESS_CREATION_MITIGATION_POLICY_WIN32K_SYSTEM_CALL_DISABLE_ALWAYS_ON`),
    /// `user32.dll` initialization fails before `main()` with NTSTATUS
    /// `0xC0000142` (`STATUS_DLL_INIT_FAILED`).
    ///
    /// Keeping `win32k_lockdown = false` allows Direct2D/DirectWrite/WIC to
    /// initialize and paint cleanly while retaining every other kernel-enforced
    /// sandbox layer: per-process AppContainer (zero capabilities), Low
    /// Integrity Level restricted token, private window station & desktop,
    /// Kernel Arbitrary Code Guard (ACG), child-process blocking, strict handle
    /// checks, image-load/CFG/CET/ASLR/heap mitigations, and Job Object hard
    /// memory cap + `KILL_ON_JOB_CLOSE`.
    pub const fn default_policy(memory_limit_bytes: usize) -> SandboxPolicy {
        SandboxPolicy::content_process(memory_limit_bytes).with_win32k_lockdown(false)
    }

    /// Creates a [`SandboxedTabConfig`] with a custom Job Object memory cap and
    /// default maximum framebuffer dimensions (`1920x1080`).
    pub const fn with_memory_limit(memory_limit_bytes: usize) -> Self {
        Self {
            max_width: DEFAULT_MAX_FRAME_WIDTH,
            max_height: DEFAULT_MAX_FRAME_HEIGHT,
            memory_limit_bytes,
            sandbox_policy: Self::default_policy(memory_limit_bytes),
        }
    }
}

impl Default for SandboxedTabConfig {
    fn default() -> Self {
        Self::with_memory_limit(DEFAULT_CONTENT_MEMORY_LIMIT)
    }
}

/// Mouse cursor hint reported by the content worker after hit-testing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TabCursor {
    #[default]
    Default,
    Pointer,
    Text,
}

impl TabCursor {
    pub const fn as_str(self) -> &'static str {
        match self {
            TabCursor::Default => "default",
            TabCursor::Pointer => "pointer",
            TabCursor::Text => "text",
        }
    }

    pub fn from_str_name(name: &str) -> Self {
        match name {
            "pointer" => TabCursor::Pointer,
            "text" => TabCursor::Text,
            _ => TabCursor::Default,
        }
    }
}

/// Frame and page metadata returned by a content worker command after painting
/// pixels directly into the brokered [`SharedFrameSlot`].
#[derive(Debug, Clone, PartialEq)]
pub struct TabFrameMeta {
    pub generation: u64,
    pub width: u32,
    pub height: u32,
    pub title: String,
    pub url: String,
    pub can_go_back: bool,
    pub can_go_forward: bool,
    pub content_height: f32,
    pub cursor: TabCursor,
    pub memory_bytes: u64,
    /// Milliseconds until the page's scripts next need a tick (timers,
    /// in-flight `fetch`/`XHR`, `requestAnimationFrame`, or media), or `None`
    /// when scripts are idle.
    pub next_wakeup_ms: Option<u64>,
    /// Monotonic counter bumped on every document navigation (distinct from
    /// same-document `pushState` / hash changes).
    pub navigation_seq: u64,
}

impl TabFrameMeta {
    /// Compact 16-byte [`FrameReadyNotice`] matching this frame's header.
    pub const fn ready_notice(&self) -> FrameReadyNotice {
        FrameReadyNotice::new(self.generation, self.width, self.height)
    }
}

/// One entry in a tab's navigation history stack.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NavigationHistoryEntry {
    pub id: u64,
    pub url: String,
    pub title: String,
}

/// Snapshot of a tab's navigation history stack (`Page.getNavigationHistory`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct NavigationHistory {
    pub current_index: Option<usize>,
    pub entries: Vec<NavigationHistoryEntry>,
}

/// Result of [`SandboxedTab::evaluate_js`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JsEvalResult {
    pub ok: bool,
    pub value_json: String,
    pub exception: Option<String>,
}

/// Result of [`SandboxedTab::compact_memory`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CompactMemoryResult {
    pub before_bytes: u64,
    pub after_bytes: u64,
}

/// Structured CDP evaluation result returned by `Runtime.evaluate` and
/// `Runtime.callFunctionOn` over the broker/worker IPC boundary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CdpEvalResult {
    pub result: crate::CdpRemoteObject,
    pub exception: Option<String>,
}

/// Kernel-reported security state probed inside the sandboxed content worker
/// immediately on startup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkerSecurityStatus {
    pub is_app_container: bool,
    pub is_low_integrity: bool,
    pub acg_enforced: bool,
    pub in_job: bool,
    pub child_process_restricted: bool,
    pub strict_handle_checks: bool,
    pub win32k_disabled: bool,
    pub integrity_rid: u32,
    pub app_container_sid: String,
}

// =========================================================================
// Shared Wire Protocol (JSON over length-prefixed IpcChannel)
// =========================================================================

#[derive(Debug, Clone)]
pub(crate) struct BrokerFetchRequest {
    pub id: u64,
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body_b64: String,
    pub is_subresource: bool,
    pub origin_url: Option<String>,
    pub cache_mode: Option<String>,
    pub manual_redirects: bool,
    /// Non-`HttpOnly` cookies from the worker's cookie jar matching `url`
    /// (serialized as RFC 6265 `Set-Cookie`-style entries) to merge into the
    /// broker's `CookieJar` before sending the HTTP request.
    pub document_cookies: Vec<String>,
}

#[derive(Debug, Clone)]
pub(crate) struct BrokerFetchResponse {
    pub id: u64,
    pub ok: bool,
    pub status: u16,
    pub status_text: String,
    pub final_url: String,
    pub headers: Vec<(String, String)>,
    pub body_b64: String,
    pub error: Option<String>,
    /// Non-`HttpOnly` cookies from the broker's `CookieJar` matching
    /// `final_url` after the fetch completes (covers profile cookies and
    /// cookies set on intermediate HTTP redirect hops).
    pub document_cookies: Vec<String>,
}

#[derive(Debug, Clone)]
pub(crate) enum BrokerMessage {
    Navigate {
        url: String,
        width: u32,
        height: u32,
        scale: f32,
    },
    SetDocumentContent {
        html: String,
    },
    Reload,
    GoBack,
    GoForward,
    GetNavigationHistory,
    NavigateToHistoryEntry {
        entry_id: u64,
    },
    Resize {
        width: u32,
        height: u32,
        scale: f32,
    },
    Pointer {
        kind: PointerKind,
        x: f32,
        y: f32,
        button: u16,
        modifiers: Modifiers,
    },
    Wheel {
        x: f32,
        y: f32,
        delta_x: f32,
        delta_y: f32,
        modifiers: Modifiers,
    },
    Key {
        down: bool,
        key: Option<String>,
        code: Option<String>,
        vk: u32,
        modifiers: Modifiers,
        repeat: bool,
    },
    TextInput {
        text: String,
    },
    EvaluateJs {
        expression: String,
    },
    EvaluateCdp {
        expression: String,
        options: crate::CdpEvalOptions,
    },
    CallFunctionOn {
        function_declaration: String,
        object_id: Option<String>,
        arguments: Vec<crate::CdpCallArgument>,
        options: crate::CdpEvalOptions,
    },
    ReleaseObject {
        object_id: String,
    },
    ReleaseObjectGroup {
        object_group: String,
    },
    CompactMemory,
    GetConsoleMessages {
        clear: bool,
    },
    GetDialogs {
        clear: bool,
    },
    SetDialogPolicy {
        accept: bool,
        prompt_text: Option<String>,
    },
    SyncCookies {
        url: String,
        document_cookies: Vec<String>,
    },
    SetUserAgentOverride {
        user_agent: String,
        accept_language: Option<String>,
        platform: Option<String>,
    },
    SetEmulatedMedia {
        media: Option<String>,
        features: Option<Vec<(String, String)>>,
    },
    SetScriptExecutionDisabled {
        disabled: bool,
    },
    SetTimezoneOverride {
        timezone_id: Option<String>,
    },
    SetLocaleOverride {
        locale: Option<String>,
    },
    SetGeolocationOverride {
        geo: Option<crate::GeolocationOverride>,
    },
    Tick {
        animations: bool,
    },
    PrintToPdf(crate::PdfOptions),
    Shutdown,
    FetchResponse(BrokerFetchResponse),
}

#[derive(Debug, Clone)]
pub(crate) enum WorkerMessage {
    Ready(WorkerSecurityStatus),
    FetchRequest(BrokerFetchRequest),
    FrameResult(TabFrameMeta),
    PdfData {
        data_b64: String,
    },
    NavigationHistory(NavigationHistory),
    EvalResult {
        eval: JsEvalResult,
        meta: Option<TabFrameMeta>,
    },
    CdpEvalResult {
        eval: CdpEvalResult,
        meta: Option<TabFrameMeta>,
    },
    CompactResult(CompactMemoryResult),
    ConsoleMessages(Vec<ConsoleLogEntry>),
    Dialogs(Vec<DialogRecord>),
    Events {
        console: Vec<ConsoleLogEntry>,
        exceptions: Vec<ExceptionRecord>,
        dialogs: Vec<DialogRecord>,
    },
    Ack,
    ShutdownAck,
    Error { message: String },
}

fn modifiers_to_json(mods: Modifiers) -> JsonValue {
    JsonValue::obj([
        ("shift", JsonValue::Bool(mods.shift)),
        ("ctrl", JsonValue::Bool(mods.ctrl)),
        ("alt", JsonValue::Bool(mods.alt)),
        ("meta", JsonValue::Bool(mods.meta)),
    ])
}

fn modifiers_from_json(val: Option<&JsonValue>) -> Modifiers {
    let Some(obj) = val else {
        return Modifiers::default();
    };
    Modifiers {
        shift: obj.get("shift").and_then(JsonValue::as_bool).unwrap_or(false),
        ctrl: obj.get("ctrl").and_then(JsonValue::as_bool).unwrap_or(false),
        alt: obj.get("alt").and_then(JsonValue::as_bool).unwrap_or(false),
        meta: obj.get("meta").and_then(JsonValue::as_bool).unwrap_or(false),
    }
}

const MAX_SYNCED_COOKIES: usize = 256;
const MAX_SYNCED_COOKIE_LEN: usize = 8_192;

fn string_list_to_json(items: &[String]) -> JsonValue {
    JsonValue::Array(
        items
            .iter()
            .take(MAX_SYNCED_COOKIES)
            .map(|s| JsonValue::from(s.as_str()))
            .collect(),
    )
}

fn string_list_from_json(val: Option<&JsonValue>) -> Vec<String> {
    let Some(arr) = val.and_then(JsonValue::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in arr.iter().take(MAX_SYNCED_COOKIES) {
        if let Some(s) = item.as_str()
            && s.len() <= MAX_SYNCED_COOKIE_LEN
        {
            out.push(s.to_owned());
        }
    }
    out
}

fn cookie_domain_matches(req_host: &str, req_host_is_ip: bool, cookie_domain: &str) -> bool {
    if req_host.eq_ignore_ascii_case(cookie_domain) {
        return true;
    }
    if req_host_is_ip || cookie_domain.is_empty() || req_host.len() <= cookie_domain.len() {
        return false;
    }
    let split = req_host.len() - cookie_domain.len();
    req_host.as_bytes()[split - 1] == b'.'
        && req_host[split..].eq_ignore_ascii_case(cookie_domain)
}

fn cookie_path_matches(req_path: &str, cookie_path: &str) -> bool {
    if req_path == cookie_path {
        return true;
    }
    if req_path.starts_with(cookie_path) {
        if cookie_path.ends_with('/') {
            return true;
        }
        if req_path.as_bytes().get(cookie_path.len()) == Some(&b'/') {
            return true;
        }
    }
    false
}

/// Serializes non-`HttpOnly` cookies from `jar` matching `url` as RFC 6265
/// `Set-Cookie`-style entries so they can be merged across the broker/worker
/// IPC boundary while preserving `Path`, `Domain`, `Max-Age`, `Secure`, and
/// `SameSite` attributes.
pub(crate) fn export_document_cookies_for_url(
    jar: &feather_fetch::CookieJar,
    url: &Url,
    now: u64,
) -> Vec<String> {
    if !matches!(url.scheme(), "http" | "https") {
        return Vec::new();
    }
    let req_host = url.hostname();
    if req_host.is_empty() {
        return Vec::new();
    }
    let req_host_is_ip = matches!(
        url.host_kind(),
        feather_url::HostKind::Ipv4 | feather_url::HostKind::Ipv6
    );
    let req_path = url.pathname();
    let req_secure = url.scheme() == "https"
        || req_host.eq_ignore_ascii_case("localhost")
        || req_host == "127.0.0.1"
        || req_host == "[::1]"
        || req_host.to_ascii_lowercase().ends_with(".localhost");

    let mut out = Vec::new();
    for cookie in jar.cookies() {
        if out.len() >= MAX_SYNCED_COOKIES {
            break;
        }
        if cookie.http_only || cookie.is_expired(now) {
            continue;
        }
        if cookie.secure && !req_secure {
            continue;
        }
        let domain_ok = if cookie.host_only {
            req_host.eq_ignore_ascii_case(&cookie.domain)
        } else {
            cookie_domain_matches(req_host, req_host_is_ip, &cookie.domain)
        };
        if !domain_ok || !cookie_path_matches(req_path, &cookie.path) {
            continue;
        }

        let mut entry = format!("{}={}; Path={}", cookie.name, cookie.value, cookie.path);
        if !cookie.host_only && !cookie.domain.is_empty() {
            entry.push_str("; Domain=");
            entry.push_str(&cookie.domain);
        }
        if let Some(exp) = cookie.expires {
            let delta = exp.saturating_sub(now as i64);
            if delta > 0 {
                entry.push_str(&format!("; Max-Age={delta}"));
            }
        }
        if cookie.secure {
            entry.push_str("; Secure");
        }
        match cookie.same_site {
            feather_fetch::SameSite::Strict => entry.push_str("; SameSite=Strict"),
            feather_fetch::SameSite::Lax => entry.push_str("; SameSite=Lax"),
            feather_fetch::SameSite::None => entry.push_str("; SameSite=None"),
        }
        if entry.len() <= MAX_SYNCED_COOKIE_LEN {
            out.push(entry);
        }
    }
    out
}

/// Applies `Set-Cookie` headers and broker-synced non-`HttpOnly` cookies
/// from a [`BrokerFetchResponse`] into `fetcher`'s cookie jar so worker-side
/// `document.cookie` immediately observes server and session cookies.
pub(crate) fn ingest_response_cookies(
    fetcher: &feather_fetch::Fetcher,
    final_url: &str,
    headers: &[(String, String)],
    document_cookies: &[String],
) {
    let Ok(url) = Url::parse(final_url, None) else {
        return;
    };
    if !matches!(url.scheme(), "http" | "https") {
        return;
    }
    let now = crate::current_unix_seconds();
    let mut jar = fetcher.cookies();
    for (name, value) in headers {
        if name.eq_ignore_ascii_case("set-cookie") {
            jar.set_cookie(&url, value, now);
        }
    }
    for entry in document_cookies {
        jar.set_document_cookie(&url, entry, now);
    }
}

fn headers_to_json(headers: &[(String, String)]) -> JsonValue {
    JsonValue::Array(
        headers
            .iter()
            .map(|(k, v)| JsonValue::Array(vec![JsonValue::from(k.as_str()), JsonValue::from(v.as_str())]))
            .collect(),
    )
}

fn headers_from_json(val: Option<&JsonValue>) -> Vec<(String, String)> {
    let Some(arr) = val.and_then(JsonValue::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for pair in arr {
        if let Some(items) = pair.as_array()
            && items.len() == 2
            && let (Some(k), Some(v)) = (items[0].as_str(), items[1].as_str())
        {
            out.push((k.to_owned(), v.to_owned()));
        }
    }
    out
}

fn req_str<'a>(obj: &'a JsonValue, field: &str) -> Result<&'a str, String> {
    obj.get(field)
        .and_then(JsonValue::as_str)
        .ok_or_else(|| format!("missing string field '{field}'"))
}

fn req_u64(obj: &JsonValue, field: &str) -> Result<u64, String> {
    obj.get(field)
        .and_then(JsonValue::as_u64)
        .ok_or_else(|| format!("missing u64 field '{field}'"))
}

fn req_u32(obj: &JsonValue, field: &str) -> Result<u32, String> {
    let v = req_u64(obj, field)?;
    u32::try_from(v).map_err(|_| format!("field '{field}' overflows u32"))
}

fn req_u16(obj: &JsonValue, field: &str) -> Result<u16, String> {
    let v = req_u64(obj, field)?;
    u16::try_from(v).map_err(|_| format!("field '{field}' overflows u16"))
}

fn req_f32(obj: &JsonValue, field: &str) -> Result<f32, String> {
    let v = obj
        .get(field)
        .and_then(JsonValue::as_f64)
        .filter(|n| n.is_finite())
        .ok_or_else(|| format!("missing finite numeric field '{field}'"))?;
    Ok(v as f32)
}

fn req_bool(obj: &JsonValue, field: &str) -> Result<bool, String> {
    obj.get(field)
        .and_then(JsonValue::as_bool)
        .ok_or_else(|| format!("missing boolean field '{field}'"))
}

impl BrokerMessage {
    pub(crate) fn encode(&self) -> Vec<u8> {
        let val = match self {
            BrokerMessage::Navigate {
                url,
                width,
                height,
                scale,
            } => JsonValue::obj([
                ("type", JsonValue::from("Navigate")),
                ("url", JsonValue::from(url.as_str())),
                ("width", JsonValue::from(u64::from(*width))),
                ("height", JsonValue::from(u64::from(*height))),
                ("scale", JsonValue::from(f64::from(*scale))),
            ]),
            BrokerMessage::SetDocumentContent { html } => JsonValue::obj([
                ("type", JsonValue::from("SetDocumentContent")),
                ("html", JsonValue::from(html.as_str())),
            ]),
            BrokerMessage::Reload => JsonValue::obj([("type", JsonValue::from("Reload"))]),
            BrokerMessage::GoBack => JsonValue::obj([("type", JsonValue::from("GoBack"))]),
            BrokerMessage::GoForward => JsonValue::obj([("type", JsonValue::from("GoForward"))]),
            BrokerMessage::GetNavigationHistory => {
                JsonValue::obj([("type", JsonValue::from("GetNavigationHistory"))])
            }
            BrokerMessage::NavigateToHistoryEntry { entry_id } => JsonValue::obj([
                ("type", JsonValue::from("NavigateToHistoryEntry")),
                ("entry_id", JsonValue::from(*entry_id)),
            ]),
            BrokerMessage::Resize {
                width,
                height,
                scale,
            } => JsonValue::obj([
                ("type", JsonValue::from("Resize")),
                ("width", JsonValue::from(u64::from(*width))),
                ("height", JsonValue::from(u64::from(*height))),
                ("scale", JsonValue::from(f64::from(*scale))),
            ]),
            BrokerMessage::Pointer {
                kind,
                x,
                y,
                button,
                modifiers,
            } => {
                let kind_str = match kind {
                    PointerKind::Move => "Move",
                    PointerKind::Down => "Down",
                    PointerKind::Up => "Up",
                };
                JsonValue::obj([
                    ("type", JsonValue::from("Pointer")),
                    ("kind", JsonValue::from(kind_str)),
                    ("x", JsonValue::from(f64::from(*x))),
                    ("y", JsonValue::from(f64::from(*y))),
                    ("button", JsonValue::from(u64::from(*button))),
                    ("modifiers", modifiers_to_json(*modifiers)),
                ])
            }
            BrokerMessage::Wheel {
                x,
                y,
                delta_x,
                delta_y,
                modifiers,
            } => JsonValue::obj([
                ("type", JsonValue::from("Wheel")),
                ("x", JsonValue::from(f64::from(*x))),
                ("y", JsonValue::from(f64::from(*y))),
                ("delta_x", JsonValue::from(f64::from(*delta_x))),
                ("delta_y", JsonValue::from(f64::from(*delta_y))),
                ("modifiers", modifiers_to_json(*modifiers)),
            ]),
            BrokerMessage::Key {
                down,
                key,
                code,
                vk,
                modifiers,
                repeat,
            } => {
                let mut obj = JsonValue::obj([
                    ("type", JsonValue::from("Key")),
                    ("down", JsonValue::Bool(*down)),
                    ("vk", JsonValue::from(u64::from(*vk))),
                    ("modifiers", modifiers_to_json(*modifiers)),
                    ("repeat", JsonValue::Bool(*repeat)),
                ]);
                if let Some(k) = key {
                    obj.set("key", JsonValue::from(k.as_str()));
                }
                if let Some(c) = code {
                    obj.set("code", JsonValue::from(c.as_str()));
                }
                obj
            }
            BrokerMessage::TextInput { text } => JsonValue::obj([
                ("type", JsonValue::from("TextInput")),
                ("text", JsonValue::from(text.as_str())),
            ]),
            BrokerMessage::EvaluateJs { expression } => JsonValue::obj([
                ("type", JsonValue::from("EvaluateJs")),
                ("expression", JsonValue::from(expression.as_str())),
            ]),
            BrokerMessage::EvaluateCdp {
                expression,
                options,
            } => {
                let mut obj = JsonValue::obj([
                    ("type", JsonValue::from("EvaluateCdp")),
                    ("expression", JsonValue::from(expression.as_str())),
                    ("return_by_value", JsonValue::Bool(options.return_by_value)),
                    ("await_promise", JsonValue::Bool(options.await_promise)),
                    ("silent", JsonValue::Bool(options.silent)),
                ]);
                if let Some(grp) = &options.object_group {
                    obj.set("object_group", JsonValue::from(grp.as_str()));
                }
                obj
            }
            BrokerMessage::CallFunctionOn {
                function_declaration,
                object_id,
                arguments,
                options,
            } => {
                let mut obj = JsonValue::obj([
                    ("type", JsonValue::from("CallFunctionOn")),
                    (
                        "function_declaration",
                        JsonValue::from(function_declaration.as_str()),
                    ),
                    ("return_by_value", JsonValue::Bool(options.return_by_value)),
                    ("await_promise", JsonValue::Bool(options.await_promise)),
                    ("silent", JsonValue::Bool(options.silent)),
                    (
                        "arguments",
                        JsonValue::Array(arguments.iter().map(call_arg_to_json).collect()),
                    ),
                ]);
                if let Some(oid) = object_id {
                    obj.set("object_id", JsonValue::from(oid.as_str()));
                }
                if let Some(grp) = &options.object_group {
                    obj.set("object_group", JsonValue::from(grp.as_str()));
                }
                obj
            }
            BrokerMessage::ReleaseObject { object_id } => JsonValue::obj([
                ("type", JsonValue::from("ReleaseObject")),
                ("object_id", JsonValue::from(object_id.as_str())),
            ]),
            BrokerMessage::ReleaseObjectGroup { object_group } => JsonValue::obj([
                ("type", JsonValue::from("ReleaseObjectGroup")),
                ("object_group", JsonValue::from(object_group.as_str())),
            ]),
            BrokerMessage::CompactMemory => {
                JsonValue::obj([("type", JsonValue::from("CompactMemory"))])
            }
            BrokerMessage::GetConsoleMessages { clear } => JsonValue::obj([
                ("type", JsonValue::from("GetConsoleMessages")),
                ("clear", JsonValue::Bool(*clear)),
            ]),
            BrokerMessage::GetDialogs { clear } => JsonValue::obj([
                ("type", JsonValue::from("GetDialogs")),
                ("clear", JsonValue::Bool(*clear)),
            ]),
            BrokerMessage::SetDialogPolicy {
                accept,
                prompt_text,
            } => {
                let mut obj = JsonValue::obj([
                    ("type", JsonValue::from("SetDialogPolicy")),
                    ("accept", JsonValue::Bool(*accept)),
                ]);
                if let Some(txt) = prompt_text {
                    obj.set("prompt_text", JsonValue::from(txt.as_str()));
                }
                obj
            }
            BrokerMessage::SyncCookies {
                url,
                document_cookies,
            } => JsonValue::obj([
                ("type", JsonValue::from("SyncCookies")),
                ("url", JsonValue::from(url.as_str())),
                ("document_cookies", string_list_to_json(document_cookies)),
            ]),
            BrokerMessage::SetUserAgentOverride {
                user_agent,
                accept_language,
                platform,
            } => {
                let mut obj = JsonValue::obj([
                    ("type", JsonValue::from("SetUserAgentOverride")),
                    ("user_agent", JsonValue::from(user_agent.as_str())),
                ]);
                if let Some(lang) = accept_language {
                    obj.set("accept_language", JsonValue::from(lang.as_str()));
                }
                if let Some(plat) = platform {
                    obj.set("platform", JsonValue::from(plat.as_str()));
                }
                obj
            }
            BrokerMessage::SetEmulatedMedia { media, features } => {
                let mut obj = JsonValue::obj([("type", JsonValue::from("SetEmulatedMedia"))]);
                if let Some(m) = media {
                    obj.set("media", JsonValue::from(m.as_str()));
                }
                if let Some(feats) = features {
                    obj.set("features", headers_to_json(feats));
                }
                obj
            }
            BrokerMessage::SetScriptExecutionDisabled { disabled } => JsonValue::obj([
                ("type", JsonValue::from("SetScriptExecutionDisabled")),
                ("disabled", JsonValue::Bool(*disabled)),
            ]),
            BrokerMessage::SetTimezoneOverride { timezone_id } => {
                let mut obj = JsonValue::obj([("type", JsonValue::from("SetTimezoneOverride"))]);
                if let Some(tz) = timezone_id {
                    obj.set("timezone_id", JsonValue::from(tz.as_str()));
                }
                obj
            }
            BrokerMessage::SetLocaleOverride { locale } => {
                let mut obj = JsonValue::obj([("type", JsonValue::from("SetLocaleOverride"))]);
                if let Some(loc) = locale {
                    obj.set("locale", JsonValue::from(loc.as_str()));
                }
                obj
            }
            BrokerMessage::SetGeolocationOverride { geo } => {
                let mut obj = JsonValue::obj([("type", JsonValue::from("SetGeolocationOverride"))]);
                if let Some(g) = geo {
                    obj.set("latitude", JsonValue::from(g.latitude));
                    obj.set("longitude", JsonValue::from(g.longitude));
                    obj.set("accuracy", JsonValue::from(g.accuracy));
                }
                obj
            }
            BrokerMessage::Tick { animations } => JsonValue::obj([
                ("type", JsonValue::from("Tick")),
                ("animations", JsonValue::Bool(*animations)),
            ]),
            BrokerMessage::PrintToPdf(opts) => {
                let mut obj = opts.to_ipc_json();
                obj.set("type", JsonValue::from("PrintToPdf"));
                obj
            }
            BrokerMessage::Shutdown => JsonValue::obj([("type", JsonValue::from("Shutdown"))]),
            BrokerMessage::FetchResponse(resp) => {
                let mut obj = JsonValue::obj([
                    ("type", JsonValue::from("FetchResponse")),
                    ("id", JsonValue::from(resp.id)),
                    ("ok", JsonValue::Bool(resp.ok)),
                    ("status", JsonValue::from(u64::from(resp.status))),
                    ("status_text", JsonValue::from(resp.status_text.as_str())),
                    ("final_url", JsonValue::from(resp.final_url.as_str())),
                    ("headers", headers_to_json(&resp.headers)),
                    ("body_b64", JsonValue::from(resp.body_b64.as_str())),
                ]);
                if let Some(err) = &resp.error {
                    obj.set("error", JsonValue::from(err.as_str()));
                }
                if !resp.document_cookies.is_empty() {
                    obj.set("document_cookies", string_list_to_json(&resp.document_cookies));
                }
                obj
            }
        };
        val.to_json_string().into_bytes()
    }

    pub(crate) fn decode(bytes: &[u8]) -> Result<Self, String> {
        let text = std::str::from_utf8(bytes).map_err(|e| format!("invalid UTF-8: {e}"))?;
        let obj = JsonValue::parse(text).map_err(|e| format!("invalid JSON: {e}"))?;
        match req_str(&obj, "type")? {
            "Navigate" => Ok(BrokerMessage::Navigate {
                url: req_str(&obj, "url")?.to_owned(),
                width: req_u32(&obj, "width")?,
                height: req_u32(&obj, "height")?,
                scale: req_f32(&obj, "scale")?,
            }),
            "SetDocumentContent" => Ok(BrokerMessage::SetDocumentContent {
                html: req_str(&obj, "html")?.to_owned(),
            }),
            "PrintToPdf" => Ok(BrokerMessage::PrintToPdf(
                crate::PdfOptions::from_ipc_json(&obj)?,
            )),
            "Reload" => Ok(BrokerMessage::Reload),
            "GoBack" => Ok(BrokerMessage::GoBack),
            "GoForward" => Ok(BrokerMessage::GoForward),
            "GetNavigationHistory" => Ok(BrokerMessage::GetNavigationHistory),
            "NavigateToHistoryEntry" => Ok(BrokerMessage::NavigateToHistoryEntry {
                entry_id: req_u64(&obj, "entry_id")?,
            }),
            "Resize" => Ok(BrokerMessage::Resize {
                width: req_u32(&obj, "width")?,
                height: req_u32(&obj, "height")?,
                scale: req_f32(&obj, "scale")?,
            }),
            "Pointer" => {
                let kind = match req_str(&obj, "kind")? {
                    "Move" => PointerKind::Move,
                    "Down" => PointerKind::Down,
                    "Up" => PointerKind::Up,
                    other => return Err(format!("unknown Pointer kind '{other}'")),
                };
                Ok(BrokerMessage::Pointer {
                    kind,
                    x: req_f32(&obj, "x")?,
                    y: req_f32(&obj, "y")?,
                    button: req_u16(&obj, "button")?,
                    modifiers: modifiers_from_json(obj.get("modifiers")),
                })
            }
            "Wheel" => Ok(BrokerMessage::Wheel {
                x: req_f32(&obj, "x")?,
                y: req_f32(&obj, "y")?,
                delta_x: req_f32(&obj, "delta_x")?,
                delta_y: req_f32(&obj, "delta_y")?,
                modifiers: modifiers_from_json(obj.get("modifiers")),
            }),
            "Key" => Ok(BrokerMessage::Key {
                down: req_bool(&obj, "down")?,
                key: obj.get("key").and_then(JsonValue::as_str).map(str::to_owned),
                code: obj.get("code").and_then(JsonValue::as_str).map(str::to_owned),
                vk: req_u32(&obj, "vk")?,
                modifiers: modifiers_from_json(obj.get("modifiers")),
                repeat: obj.get("repeat").and_then(JsonValue::as_bool).unwrap_or(false),
            }),
            "TextInput" => Ok(BrokerMessage::TextInput {
                text: req_str(&obj, "text")?.to_owned(),
            }),
            "EvaluateJs" => Ok(BrokerMessage::EvaluateJs {
                expression: req_str(&obj, "expression")?.to_owned(),
            }),
            "EvaluateCdp" => Ok(BrokerMessage::EvaluateCdp {
                expression: req_str(&obj, "expression")?.to_owned(),
                options: cdp_eval_options_from_json(&obj),
            }),
            "CallFunctionOn" => Ok(BrokerMessage::CallFunctionOn {
                function_declaration: req_str(&obj, "function_declaration")?.to_owned(),
                object_id: obj
                    .get("object_id")
                    .and_then(JsonValue::as_str)
                    .map(str::to_owned),
                arguments: call_args_from_json(obj.get("arguments")),
                options: cdp_eval_options_from_json(&obj),
            }),
            "ReleaseObject" => Ok(BrokerMessage::ReleaseObject {
                object_id: req_str(&obj, "object_id")?.to_owned(),
            }),
            "ReleaseObjectGroup" => Ok(BrokerMessage::ReleaseObjectGroup {
                object_group: req_str(&obj, "object_group")?.to_owned(),
            }),
            "CompactMemory" => Ok(BrokerMessage::CompactMemory),
            "GetConsoleMessages" => Ok(BrokerMessage::GetConsoleMessages {
                clear: obj
                    .get("clear")
                    .and_then(JsonValue::as_bool)
                    .unwrap_or(false),
            }),
            "GetDialogs" => Ok(BrokerMessage::GetDialogs {
                clear: obj
                    .get("clear")
                    .and_then(JsonValue::as_bool)
                    .unwrap_or(false),
            }),
            "SetDialogPolicy" => Ok(BrokerMessage::SetDialogPolicy {
                accept: obj
                    .get("accept")
                    .and_then(JsonValue::as_bool)
                    .unwrap_or(false),
                prompt_text: obj
                    .get("prompt_text")
                    .and_then(JsonValue::as_str)
                    .map(str::to_owned),
            }),
            "SyncCookies" => Ok(BrokerMessage::SyncCookies {
                url: obj
                    .get("url")
                    .and_then(JsonValue::as_str)
                    .unwrap_or("")
                    .to_owned(),
                document_cookies: string_list_from_json(obj.get("document_cookies")),
            }),
            "SetUserAgentOverride" => Ok(BrokerMessage::SetUserAgentOverride {
                user_agent: obj
                    .get("user_agent")
                    .and_then(JsonValue::as_str)
                    .unwrap_or("")
                    .to_owned(),
                accept_language: obj
                    .get("accept_language")
                    .and_then(JsonValue::as_str)
                    .map(str::to_owned),
                platform: obj
                    .get("platform")
                    .and_then(JsonValue::as_str)
                    .map(str::to_owned),
            }),
            "SetEmulatedMedia" => Ok(BrokerMessage::SetEmulatedMedia {
                media: obj
                    .get("media")
                    .and_then(JsonValue::as_str)
                    .map(str::to_owned),
                features: obj
                    .get("features")
                    .map(|v| headers_from_json(Some(v))),
            }),
            "SetScriptExecutionDisabled" => Ok(BrokerMessage::SetScriptExecutionDisabled {
                disabled: obj
                    .get("disabled")
                    .and_then(JsonValue::as_bool)
                    .unwrap_or(false),
            }),
            "SetTimezoneOverride" => Ok(BrokerMessage::SetTimezoneOverride {
                timezone_id: obj
                    .get("timezone_id")
                    .and_then(JsonValue::as_str)
                    .map(str::to_owned),
            }),
            "SetLocaleOverride" => Ok(BrokerMessage::SetLocaleOverride {
                locale: obj
                    .get("locale")
                    .and_then(JsonValue::as_str)
                    .map(str::to_owned),
            }),
            "SetGeolocationOverride" => {
                let geo = match (
                    obj.get("latitude").and_then(JsonValue::as_f64),
                    obj.get("longitude").and_then(JsonValue::as_f64),
                ) {
                    (Some(lat), Some(lon)) if lat.is_finite() && lon.is_finite() => {
                        let acc = obj
                            .get("accuracy")
                            .and_then(JsonValue::as_f64)
                            .filter(|a| a.is_finite() && *a >= 0.0)
                            .unwrap_or(1.0);
                        Some(crate::GeolocationOverride {
                            latitude: lat,
                            longitude: lon,
                            accuracy: acc,
                        })
                    }
                    _ => None,
                };
                Ok(BrokerMessage::SetGeolocationOverride { geo })
            }
            "Tick" => Ok(BrokerMessage::Tick {
                animations: obj
                    .get("animations")
                    .and_then(JsonValue::as_bool)
                    .unwrap_or(true),
            }),
            "Shutdown" => Ok(BrokerMessage::Shutdown),
            "FetchResponse" => Ok(BrokerMessage::FetchResponse(BrokerFetchResponse {
                id: req_u64(&obj, "id")?,
                ok: req_bool(&obj, "ok")?,
                status: req_u16(&obj, "status")?,
                status_text: obj
                    .get("status_text")
                    .and_then(JsonValue::as_str)
                    .unwrap_or("")
                    .to_owned(),
                final_url: obj
                    .get("final_url")
                    .and_then(JsonValue::as_str)
                    .unwrap_or("")
                    .to_owned(),
                headers: headers_from_json(obj.get("headers")),
                body_b64: obj
                    .get("body_b64")
                    .and_then(JsonValue::as_str)
                    .unwrap_or("")
                    .to_owned(),
                error: obj.get("error").and_then(JsonValue::as_str).map(str::to_owned),
                document_cookies: string_list_from_json(obj.get("document_cookies")),
            })),
            other => Err(format!("unknown broker message type '{other}'")),
        }
    }
}

fn frame_meta_to_json(meta: &TabFrameMeta) -> JsonValue {
    let mut obj = JsonValue::obj([
        ("generation", JsonValue::from(meta.generation)),
        ("width", JsonValue::from(u64::from(meta.width))),
        ("height", JsonValue::from(u64::from(meta.height))),
        ("title", JsonValue::from(meta.title.as_str())),
        ("url", JsonValue::from(meta.url.as_str())),
        ("can_go_back", JsonValue::Bool(meta.can_go_back)),
        ("can_go_forward", JsonValue::Bool(meta.can_go_forward)),
        (
            "content_height",
            JsonValue::from(f64::from(meta.content_height)),
        ),
        ("cursor", JsonValue::from(meta.cursor.as_str())),
        ("memory_bytes", JsonValue::from(meta.memory_bytes)),
        ("navigation_seq", JsonValue::from(meta.navigation_seq)),
    ]);
    if let Some(ms) = meta.next_wakeup_ms {
        obj.set("next_wakeup_ms", JsonValue::from(ms));
    }
    obj
}

fn frame_meta_from_json(obj: &JsonValue) -> Result<TabFrameMeta, String> {
    Ok(TabFrameMeta {
        generation: req_u64(obj, "generation")?,
        width: req_u32(obj, "width")?,
        height: req_u32(obj, "height")?,
        title: obj
            .get("title")
            .and_then(JsonValue::as_str)
            .unwrap_or("")
            .to_owned(),
        url: obj
            .get("url")
            .and_then(JsonValue::as_str)
            .unwrap_or("")
            .to_owned(),
        can_go_back: req_bool(obj, "can_go_back")?,
        can_go_forward: req_bool(obj, "can_go_forward")?,
        content_height: req_f32(obj, "content_height")?,
        cursor: TabCursor::from_str_name(
            obj.get("cursor").and_then(JsonValue::as_str).unwrap_or("default"),
        ),
        memory_bytes: req_u64(obj, "memory_bytes")?,
        next_wakeup_ms: obj.get("next_wakeup_ms").and_then(JsonValue::as_u64),
        navigation_seq: obj
            .get("navigation_seq")
            .and_then(JsonValue::as_u64)
            .unwrap_or(0),
    })
}

impl WorkerMessage {
    pub(crate) fn encode(&self) -> Vec<u8> {
        let val = match self {
            WorkerMessage::Ready(sec) => JsonValue::obj([
                ("type", JsonValue::from("Ready")),
                ("is_app_container", JsonValue::Bool(sec.is_app_container)),
                ("is_low_integrity", JsonValue::Bool(sec.is_low_integrity)),
                ("acg_enforced", JsonValue::Bool(sec.acg_enforced)),
                ("in_job", JsonValue::Bool(sec.in_job)),
                (
                    "child_process_restricted",
                    JsonValue::Bool(sec.child_process_restricted),
                ),
                (
                    "strict_handle_checks",
                    JsonValue::Bool(sec.strict_handle_checks),
                ),
                ("win32k_disabled", JsonValue::Bool(sec.win32k_disabled)),
                ("integrity_rid", JsonValue::from(u64::from(sec.integrity_rid))),
                (
                    "app_container_sid",
                    JsonValue::from(sec.app_container_sid.as_str()),
                ),
            ]),
            WorkerMessage::FetchRequest(req) => {
                let mut obj = JsonValue::obj([
                    ("type", JsonValue::from("FetchRequest")),
                    ("id", JsonValue::from(req.id)),
                    ("method", JsonValue::from(req.method.as_str())),
                    ("url", JsonValue::from(req.url.as_str())),
                    ("headers", headers_to_json(&req.headers)),
                    ("body_b64", JsonValue::from(req.body_b64.as_str())),
                    ("is_subresource", JsonValue::Bool(req.is_subresource)),
                    ("manual_redirects", JsonValue::Bool(req.manual_redirects)),
                ]);
                if let Some(origin) = &req.origin_url {
                    obj.set("origin_url", JsonValue::from(origin.as_str()));
                }
                if let Some(mode) = &req.cache_mode {
                    obj.set("cache_mode", JsonValue::from(mode.as_str()));
                }
                if !req.document_cookies.is_empty() {
                    obj.set("document_cookies", string_list_to_json(&req.document_cookies));
                }
                obj
            }
            WorkerMessage::FrameResult(meta) => {
                let mut obj = frame_meta_to_json(meta);
                obj.set("type", JsonValue::from("FrameResult"));
                obj
            }
            WorkerMessage::NavigationHistory(hist) => {
                let entries = hist
                    .entries
                    .iter()
                    .map(|e| {
                        JsonValue::obj([
                            ("id", JsonValue::from(e.id)),
                            ("url", JsonValue::from(e.url.as_str())),
                            ("title", JsonValue::from(e.title.as_str())),
                        ])
                    })
                    .collect();
                let current_index = hist.current_index.map_or(-1_i64, |i| i as i64);
                JsonValue::obj([
                    ("type", JsonValue::from("NavigationHistory")),
                    ("current_index", JsonValue::from(current_index)),
                    ("entries", JsonValue::Array(entries)),
                ])
            }
            WorkerMessage::EvalResult { eval, meta } => {
                let mut obj = JsonValue::obj([
                    ("type", JsonValue::from("EvalResult")),
                    ("ok", JsonValue::Bool(eval.ok)),
                    ("value_json", JsonValue::from(eval.value_json.as_str())),
                ]);
                if let Some(ex) = &eval.exception {
                    obj.set("exception", JsonValue::from(ex.as_str()));
                }
                if let Some(m) = meta {
                    obj.set("meta", frame_meta_to_json(m));
                }
                obj
            }
            WorkerMessage::CdpEvalResult { eval, meta } => {
                let mut obj = JsonValue::obj([
                    ("type", JsonValue::from("CdpEvalResult")),
                    ("result", remote_obj_to_ipc_json(&eval.result)),
                ]);
                if let Some(ex) = &eval.exception {
                    obj.set("exception", JsonValue::from(ex.as_str()));
                }
                if let Some(m) = meta {
                    obj.set("meta", frame_meta_to_json(m));
                }
                obj
            }
            WorkerMessage::CompactResult(res) => JsonValue::obj([
                ("type", JsonValue::from("CompactResult")),
                ("before_bytes", JsonValue::from(res.before_bytes)),
                ("after_bytes", JsonValue::from(res.after_bytes)),
            ]),
            WorkerMessage::ConsoleMessages(entries) => JsonValue::obj([
                ("type", JsonValue::from("ConsoleMessages")),
                (
                    "entries",
                    JsonValue::Array(entries.iter().map(console_entry_to_json).collect()),
                ),
            ]),
            WorkerMessage::Dialogs(entries) => JsonValue::obj([
                ("type", JsonValue::from("Dialogs")),
                (
                    "entries",
                    JsonValue::Array(entries.iter().map(dialog_record_to_json).collect()),
                ),
            ]),
            WorkerMessage::Events {
                console,
                exceptions,
                dialogs,
            } => JsonValue::obj([
                ("type", JsonValue::from("Events")),
                (
                    "console",
                    JsonValue::Array(console.iter().map(console_entry_to_json).collect()),
                ),
                (
                    "exceptions",
                    JsonValue::Array(exceptions.iter().map(exception_record_to_json).collect()),
                ),
                (
                    "dialogs",
                    JsonValue::Array(dialogs.iter().map(dialog_record_to_json).collect()),
                ),
            ]),
            WorkerMessage::Ack => JsonValue::obj([("type", JsonValue::from("Ack"))]),
            WorkerMessage::ShutdownAck => {
                JsonValue::obj([("type", JsonValue::from("ShutdownAck"))])
            }
            WorkerMessage::Error { message } => JsonValue::obj([
                ("type", JsonValue::from("Error")),
                ("message", JsonValue::from(message.as_str())),
            ]),
            WorkerMessage::PdfData { data_b64 } => JsonValue::obj([
                ("type", JsonValue::from("PdfData")),
                ("data_b64", JsonValue::from(data_b64.as_str())),
            ]),
        };
        val.to_json_string().into_bytes()
    }

    pub(crate) fn decode(bytes: &[u8]) -> Result<Self, String> {
        let text = std::str::from_utf8(bytes).map_err(|e| format!("invalid UTF-8: {e}"))?;
        let obj = JsonValue::parse(text).map_err(|e| format!("invalid JSON: {e}"))?;
        match req_str(&obj, "type")? {
            "Ready" => Ok(WorkerMessage::Ready(WorkerSecurityStatus {
                is_app_container: req_bool(&obj, "is_app_container")?,
                is_low_integrity: req_bool(&obj, "is_low_integrity")?,
                acg_enforced: req_bool(&obj, "acg_enforced")?,
                in_job: req_bool(&obj, "in_job")?,
                child_process_restricted: req_bool(&obj, "child_process_restricted")?,
                strict_handle_checks: req_bool(&obj, "strict_handle_checks")?,
                win32k_disabled: req_bool(&obj, "win32k_disabled")?,
                integrity_rid: req_u32(&obj, "integrity_rid")?,
                app_container_sid: obj
                    .get("app_container_sid")
                    .and_then(JsonValue::as_str)
                    .unwrap_or("")
                    .to_owned(),
            })),
            "FetchRequest" => Ok(WorkerMessage::FetchRequest(BrokerFetchRequest {
                id: req_u64(&obj, "id")?,
                method: req_str(&obj, "method")?.to_owned(),
                url: req_str(&obj, "url")?.to_owned(),
                headers: headers_from_json(obj.get("headers")),
                body_b64: obj
                    .get("body_b64")
                    .and_then(JsonValue::as_str)
                    .unwrap_or("")
                    .to_owned(),
                is_subresource: obj
                    .get("is_subresource")
                    .and_then(JsonValue::as_bool)
                    .unwrap_or(false),
                origin_url: obj
                    .get("origin_url")
                    .and_then(JsonValue::as_str)
                    .map(str::to_owned),
                cache_mode: obj
                    .get("cache_mode")
                    .and_then(JsonValue::as_str)
                    .map(str::to_owned),
                manual_redirects: obj
                    .get("manual_redirects")
                    .and_then(JsonValue::as_bool)
                    .unwrap_or(false),
                document_cookies: string_list_from_json(obj.get("document_cookies")),
            })),
            "FrameResult" => Ok(WorkerMessage::FrameResult(frame_meta_from_json(&obj)?)),
            "PdfData" => Ok(WorkerMessage::PdfData {
                data_b64: req_str(&obj, "data_b64")?.to_owned(),
            }),
            "NavigationHistory" => {
                let current_index = obj
                    .get("current_index")
                    .and_then(JsonValue::as_i64)
                    .and_then(|i| usize::try_from(i).ok());
                let mut entries = Vec::new();
                if let Some(arr) = obj.get("entries").and_then(JsonValue::as_array) {
                    for item in arr {
                        entries.push(NavigationHistoryEntry {
                            id: req_u64(item, "id")?,
                            url: item
                                .get("url")
                                .and_then(JsonValue::as_str)
                                .unwrap_or("")
                                .to_owned(),
                            title: item
                                .get("title")
                                .and_then(JsonValue::as_str)
                                .unwrap_or("")
                                .to_owned(),
                        });
                    }
                }
                Ok(WorkerMessage::NavigationHistory(NavigationHistory {
                    current_index,
                    entries,
                }))
            }
            "EvalResult" => {
                let eval = JsEvalResult {
                    ok: req_bool(&obj, "ok")?,
                    value_json: obj
                        .get("value_json")
                        .and_then(JsonValue::as_str)
                        .unwrap_or("null")
                        .to_owned(),
                    exception: obj
                        .get("exception")
                        .and_then(JsonValue::as_str)
                        .map(str::to_owned),
                };
                let meta = match obj.get("meta") {
                    Some(m) if !matches!(m, JsonValue::Null) => Some(frame_meta_from_json(m)?),
                    _ => None,
                };
                Ok(WorkerMessage::EvalResult { eval, meta })
            }
            "CdpEvalResult" => {
                let res_val = obj
                    .get("result")
                    .ok_or_else(|| "missing 'result' in CdpEvalResult".to_owned())?;
                let eval = CdpEvalResult {
                    result: remote_obj_from_ipc_json(res_val)?,
                    exception: obj
                        .get("exception")
                        .and_then(JsonValue::as_str)
                        .map(str::to_owned),
                };
                let meta = match obj.get("meta") {
                    Some(m) if !matches!(m, JsonValue::Null) => Some(frame_meta_from_json(m)?),
                    _ => None,
                };
                Ok(WorkerMessage::CdpEvalResult { eval, meta })
            }
            "CompactResult" => Ok(WorkerMessage::CompactResult(CompactMemoryResult {
                before_bytes: req_u64(&obj, "before_bytes")?,
                after_bytes: req_u64(&obj, "after_bytes")?,
            })),
            "ConsoleMessages" => Ok(WorkerMessage::ConsoleMessages(decode_console_entries(
                obj.get("entries"),
            )?)),
            "Dialogs" => Ok(WorkerMessage::Dialogs(decode_dialog_records(
                obj.get("entries"),
            )?)),
            "Events" => Ok(WorkerMessage::Events {
                console: decode_console_entries(obj.get("console"))?,
                exceptions: decode_exception_records(obj.get("exceptions"))?,
                dialogs: decode_dialog_records(obj.get("dialogs"))?,
            }),
            "Ack" => Ok(WorkerMessage::Ack),
            "ShutdownAck" => Ok(WorkerMessage::ShutdownAck),
            "Error" => Ok(WorkerMessage::Error {
                message: obj
                    .get("message")
                    .and_then(JsonValue::as_str)
                    .unwrap_or("unknown worker error")
                    .to_owned(),
            }),
            other => Err(format!("unknown worker message type '{other}'")),
        }
    }
}

/// Maximum number of host files accepted in a single `DOM.setFileInputFiles` call.
pub const MAX_UPLOAD_FILES: usize = 64;

/// Maximum size of one host file read by the trusted broker for `DOM.setFileInputFiles` (8 MiB).
pub const MAX_UPLOAD_FILE_BYTES: usize = 8 * 1024 * 1024;

/// Maximum cumulative size of all host files in one `DOM.setFileInputFiles` call (16 MiB).
pub const MAX_UPLOAD_TOTAL_BYTES: usize = 16 * 1024 * 1024;

/// A broker-validated file payload transferred to a sandboxed content worker
/// without ever exposing raw host filesystem paths.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedUploadFile {
    pub name: String,
    pub mime_type: String,
    pub last_modified: u64,
    pub bytes_b64: String,
}

fn infer_upload_mime(name: &str) -> &'static str {
    let ext = name
        .rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "txt" | "log" | "md" => "text/plain",
        "html" | "htm" => "text/html",
        "css" => "text/css",
        "js" | "mjs" => "text/javascript",
        "json" => "application/json",
        "csv" => "text/csv",
        "xml" => "application/xml",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "pdf" => "application/pdf",
        "zip" => "application/zip",
        _ => "application/octet-stream",
    }
}

/// Reads and validates host files strictly in the trusted broker (Rule of 2):
/// verifies each path is a regular file, enforces 8 MiB/file and 16 MiB total
/// caps via bounded reads, and strips host directory prefixes down to basename.
pub fn read_validated_upload_files(paths: &[String]) -> Result<Vec<ValidatedUploadFile>, String> {
    use std::io::Read;

    if paths.len() > MAX_UPLOAD_FILES {
        return Err(format!(
            "too many files ({} exceeds limit of {MAX_UPLOAD_FILES})",
            paths.len()
        ));
    }
    let mut total: usize = 0;
    let mut out = Vec::with_capacity(paths.len());
    for raw_path in paths {
        if raw_path.is_empty() || raw_path.contains('\0') {
            return Err("invalid empty or NUL file path".to_owned());
        }
        let path = Path::new(raw_path);
        let meta = std::fs::metadata(path)
            .map_err(|e| format!("cannot access file '{raw_path}': {e}"))?;
        if !meta.is_file() {
            return Err(format!("path '{raw_path}' is not a regular file"));
        }
        if meta.len() > MAX_UPLOAD_FILE_BYTES as u64 {
            return Err(format!(
                "file '{raw_path}' exceeds maximum size of {} bytes",
                MAX_UPLOAD_FILE_BYTES
            ));
        }
        let file = std::fs::File::open(path)
            .map_err(|e| format!("cannot open file '{raw_path}': {e}"))?;
        let mut bytes = Vec::new();
        file.take(MAX_UPLOAD_FILE_BYTES as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| format!("cannot read file '{raw_path}': {e}"))?;
        if bytes.len() > MAX_UPLOAD_FILE_BYTES {
            return Err(format!(
                "file '{raw_path}' exceeds maximum size of {} bytes",
                MAX_UPLOAD_FILE_BYTES
            ));
        }
        total = total.saturating_add(bytes.len());
        if total > MAX_UPLOAD_TOTAL_BYTES {
            return Err(format!(
                "total upload size exceeds maximum of {} bytes",
                MAX_UPLOAD_TOTAL_BYTES
            ));
        }
        let name = path
            .file_name()
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty())
            .ok_or_else(|| format!("cannot determine file name for '{raw_path}'"))?
            .to_owned();
        let mime_type = infer_upload_mime(&name).to_owned();
        let last_modified = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_millis() as u64);
        let bytes_b64 = base64_encode(&bytes);
        out.push(ValidatedUploadFile {
            name,
            mime_type,
            last_modified,
            bytes_b64,
        });
    }
    Ok(out)
}

/// Builds a JS function declaration (`function() { ... }`) to invoke via
/// `Runtime.callFunctionOn` with `this` bound to an `<input type="file">`.
/// Receives ONLY validated basenames and base64 bytes (never raw host paths).
pub fn build_set_file_input_files_fn_declaration(files: &[ValidatedUploadFile]) -> String {
    let payload = JsonValue::Array(
        files
            .iter()
            .map(|f| {
                JsonValue::obj([
                    ("name", JsonValue::from(f.name.as_str())),
                    ("mime_type", JsonValue::from(f.mime_type.as_str())),
                    ("last_modified", JsonValue::from(f.last_modified)),
                    ("bytes_b64", JsonValue::from(f.bytes_b64.as_str())),
                ])
            })
            .collect(),
    )
    .to_json_string();
    format!(
        r#"function() {{
  var el = this;
  if (!el || el.nodeType !== 1 || String(el.tagName || '').toUpperCase() !== 'INPUT' || String(el.type || '').toLowerCase() !== 'file') {{
    throw new Error('Node is not a file input element');
  }}
  var incoming = {payload};
  var list = [];
  var names = [];
  for (var i = 0; i < incoming.length; i++) {{
    var f = incoming[i];
    var bin = f.bytes_b64 ? atob(f.bytes_b64) : '';
    var bytes = new Uint8Array(bin.length);
    for (var k = 0; k < bin.length; k++) bytes[k] = bin.charCodeAt(k) & 0xff;
    var fileObj = (typeof File === 'function')
      ? new File([bytes], String(f.name), {{ type: String(f.mime_type || 'application/octet-stream'), lastModified: Number(f.last_modified) || Date.now() }})
      : {{ name: String(f.name), type: String(f.mime_type || 'application/octet-stream'), size: bytes.length, lastModified: Number(f.last_modified) || Date.now() }};
    list.push(fileObj);
    names.push(String(f.name));
  }}
  var fileList = {{
    length: list.length,
    item: function(idx) {{ return idx >= 0 && idx < list.length ? list[idx] : null; }}
  }};
  for (var j = 0; j < list.length; j++) fileList[j] = list[j];
  if (typeof Symbol === 'function' && Symbol.iterator) {{
    fileList[Symbol.iterator] = function() {{
      var idx = 0;
      return {{ next: function() {{ return idx < list.length ? {{ value: list[idx++], done: false }} : {{ value: undefined, done: true }}; }} }};
    }};
  }}
  Object.defineProperty(el, 'files', {{ value: fileList, configurable: true, enumerable: true }});
  var fakePath = names.length ? ('C:\\fakepath\\' + names[0]) : '';
  Object.defineProperty(el, 'value', {{
    get: function() {{ return fakePath; }},
    set: function(v) {{ if (v === '') fakePath = ''; }},
    configurable: true
  }});
  el.dispatchEvent(new Event('input', {{ bubbles: true }}));
  el.dispatchEvent(new Event('change', {{ bubbles: true }}));
  return list.length;
}}"#
    )
}

/// Parses standard CDP `Runtime.evaluate` / `Runtime.callFunctionOn` options.
pub fn parse_cdp_eval_options(params: &JsonValue) -> crate::CdpEvalOptions {
    crate::CdpEvalOptions {
        return_by_value: params
            .get("returnByValue")
            .and_then(JsonValue::as_bool)
            .unwrap_or(false),
        await_promise: params
            .get("awaitPromise")
            .and_then(JsonValue::as_bool)
            .unwrap_or(false),
        object_group: params
            .get("objectGroup")
            .and_then(JsonValue::as_str)
            .map(str::to_owned),
        silent: params
            .get("silent")
            .and_then(JsonValue::as_bool)
            .unwrap_or(false),
    }
}

/// Parses standard CDP `Runtime.CallArgument[]` array from `params.arguments`.
pub fn parse_cdp_call_arguments(params: &JsonValue) -> Vec<crate::CdpCallArgument> {
    let Some(arr) = params.get("arguments").and_then(JsonValue::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(arr.len().min(256));
    for item in arr.iter().take(256) {
        if let Some(oid) = item.get("objectId").and_then(JsonValue::as_str) {
            out.push(crate::CdpCallArgument::ObjectId(oid.to_owned()));
        } else if let Some(unser) = item.get("unserializableValue").and_then(JsonValue::as_str) {
            out.push(crate::CdpCallArgument::Unserializable(unser.to_owned()));
        } else if let Some(val) = item.get("value") {
            out.push(crate::CdpCallArgument::ValueJson(val.to_json_string()));
        } else {
            out.push(crate::CdpCallArgument::Undefined);
        }
    }
    out
}

/// Converts a [`crate::CdpRemoteObject`] into a standard CDP `Runtime.RemoteObject` JSON object.
pub fn cdp_remote_object_to_json(obj: &crate::CdpRemoteObject) -> JsonValue {
    let mut map = JsonValue::obj([("type", JsonValue::from(obj.object_type.as_str()))]);
    if let Some(s) = &obj.subtype {
        map.set("subtype", JsonValue::from(s.as_str()));
    }
    if let Some(c) = &obj.class_name {
        map.set("className", JsonValue::from(c.as_str()));
    }
    if let Some(vj) = &obj.value_json
        && let Ok(parsed) = JsonValue::parse(vj)
    {
        map.set("value", parsed);
    }
    if let Some(u) = &obj.unserializable_value {
        map.set("unserializableValue", JsonValue::from(u.as_str()));
    }
    if let Some(d) = &obj.description {
        map.set("description", JsonValue::from(d.as_str()));
    }
    if let Some(oid) = &obj.object_id {
        map.set("objectId", JsonValue::from(oid.as_str()));
    }
    map
}

/// Converts a [`CdpEvalResult`] into a standard CDP `Runtime.evaluate` / `Runtime.callFunctionOn` response.
pub fn cdp_eval_result_to_json(eval: &CdpEvalResult) -> JsonValue {
    if let Some(ex) = &eval.exception {
        let thrown = JsonValue::obj([
            ("type", JsonValue::from("object")),
            ("subtype", JsonValue::from("error")),
            ("description", JsonValue::from(ex.as_str())),
        ]);
        return JsonValue::obj([
            ("result", thrown.clone()),
            (
                "exceptionDetails",
                JsonValue::obj([
                    ("exceptionId", JsonValue::from(1_i64)),
                    ("text", JsonValue::from(format!("Uncaught {ex}"))),
                    ("lineNumber", JsonValue::from(0_i64)),
                    ("columnNumber", JsonValue::from(0_i64)),
                    ("exception", thrown),
                ]),
            ),
        ]);
    }
    JsonValue::obj([("result", cdp_remote_object_to_json(&eval.result))])
}

fn cdp_eval_options_from_json(obj: &JsonValue) -> crate::CdpEvalOptions {
    crate::CdpEvalOptions {
        return_by_value: obj
            .get("return_by_value")
            .and_then(JsonValue::as_bool)
            .unwrap_or(false),
        await_promise: obj
            .get("await_promise")
            .and_then(JsonValue::as_bool)
            .unwrap_or(false),
        object_group: obj
            .get("object_group")
            .and_then(JsonValue::as_str)
            .map(str::to_owned),
        silent: obj
            .get("silent")
            .and_then(JsonValue::as_bool)
            .unwrap_or(false),
    }
}

fn call_arg_to_json(arg: &crate::CdpCallArgument) -> JsonValue {
    match arg {
        crate::CdpCallArgument::ValueJson(s) => JsonValue::obj([
            ("kind", JsonValue::from("value")),
            ("data", JsonValue::from(s.as_str())),
        ]),
        crate::CdpCallArgument::Unserializable(s) => JsonValue::obj([
            ("kind", JsonValue::from("unserializable")),
            ("data", JsonValue::from(s.as_str())),
        ]),
        crate::CdpCallArgument::ObjectId(s) => JsonValue::obj([
            ("kind", JsonValue::from("object_id")),
            ("data", JsonValue::from(s.as_str())),
        ]),
        crate::CdpCallArgument::Undefined => JsonValue::obj([("kind", JsonValue::from("undefined"))]),
    }
}

fn call_args_from_json(val: Option<&JsonValue>) -> Vec<crate::CdpCallArgument> {
    let Some(arr) = val.and_then(JsonValue::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(arr.len().min(256));
    for item in arr.iter().take(256) {
        let kind = item.get("kind").and_then(JsonValue::as_str).unwrap_or("");
        let data = item.get("data").and_then(JsonValue::as_str).unwrap_or("");
        match kind {
            "value" => out.push(crate::CdpCallArgument::ValueJson(data.to_owned())),
            "unserializable" => out.push(crate::CdpCallArgument::Unserializable(data.to_owned())),
            "object_id" => out.push(crate::CdpCallArgument::ObjectId(data.to_owned())),
            _ => out.push(crate::CdpCallArgument::Undefined),
        }
    }
    out
}

fn remote_obj_to_ipc_json(obj: &crate::CdpRemoteObject) -> JsonValue {
    let mut map = JsonValue::obj([("object_type", JsonValue::from(obj.object_type.as_str()))]);
    if let Some(s) = &obj.subtype {
        map.set("subtype", JsonValue::from(s.as_str()));
    }
    if let Some(c) = &obj.class_name {
        map.set("class_name", JsonValue::from(c.as_str()));
    }
    if let Some(v) = &obj.value_json {
        map.set("value_json", JsonValue::from(v.as_str()));
    }
    if let Some(u) = &obj.unserializable_value {
        map.set("unserializable_value", JsonValue::from(u.as_str()));
    }
    if let Some(d) = &obj.description {
        map.set("description", JsonValue::from(d.as_str()));
    }
    if let Some(oid) = &obj.object_id {
        map.set("object_id", JsonValue::from(oid.as_str()));
    }
    map
}

fn remote_obj_from_ipc_json(val: &JsonValue) -> Result<crate::CdpRemoteObject, String> {
    Ok(crate::CdpRemoteObject {
        object_type: req_str(val, "object_type")?.to_owned(),
        subtype: val.get("subtype").and_then(JsonValue::as_str).map(str::to_owned),
        class_name: val.get("class_name").and_then(JsonValue::as_str).map(str::to_owned),
        value_json: val.get("value_json").and_then(JsonValue::as_str).map(str::to_owned),
        unserializable_value: val
            .get("unserializable_value")
            .and_then(JsonValue::as_str)
            .map(str::to_owned),
        description: val
            .get("description")
            .and_then(JsonValue::as_str)
            .map(str::to_owned),
        object_id: val.get("object_id").and_then(JsonValue::as_str).map(str::to_owned),
    })
}

fn console_entry_to_json(e: &ConsoleLogEntry) -> JsonValue {
    JsonValue::obj([
        ("id", JsonValue::from(e.id)),
        ("level", JsonValue::from(e.level.as_str())),
        ("text", JsonValue::from(e.text.as_str())),
        ("url", JsonValue::from(e.url.as_str())),
        ("timestamp_ms", JsonValue::from(e.timestamp_ms)),
    ])
}

fn decode_console_entries(val: Option<&JsonValue>) -> Result<Vec<ConsoleLogEntry>, String> {
    let mut entries = Vec::new();
    if let Some(arr) = val.and_then(JsonValue::as_array) {
        for item in arr.iter().take(MAX_CONSOLE_LOG_ENTRIES) {
            entries.push(ConsoleLogEntry {
                id: req_u64(item, "id")?,
                level: item
                    .get("level")
                    .and_then(JsonValue::as_str)
                    .unwrap_or("log")
                    .to_owned(),
                text: item
                    .get("text")
                    .and_then(JsonValue::as_str)
                    .unwrap_or("")
                    .to_owned(),
                url: item
                    .get("url")
                    .and_then(JsonValue::as_str)
                    .unwrap_or("")
                    .to_owned(),
                timestamp_ms: item
                    .get("timestamp_ms")
                    .and_then(JsonValue::as_u64)
                    .unwrap_or(0),
            });
        }
    }
    Ok(entries)
}

fn exception_record_to_json(e: &ExceptionRecord) -> JsonValue {
    JsonValue::obj([
        ("id", JsonValue::from(e.id)),
        ("text", JsonValue::from(e.text.as_str())),
        ("name", JsonValue::from(e.name.as_str())),
        ("message", JsonValue::from(e.message.as_str())),
        ("url", JsonValue::from(e.url.as_str())),
        ("line", JsonValue::from(u64::from(e.line))),
        ("column", JsonValue::from(u64::from(e.column))),
        ("timestamp_ms", JsonValue::from(e.timestamp_ms)),
    ])
}

fn decode_exception_records(val: Option<&JsonValue>) -> Result<Vec<ExceptionRecord>, String> {
    let mut entries = Vec::new();
    if let Some(arr) = val.and_then(JsonValue::as_array) {
        for item in arr.iter().take(MAX_EXCEPTION_LOG_ENTRIES) {
            entries.push(ExceptionRecord {
                id: req_u64(item, "id")?,
                text: item
                    .get("text")
                    .and_then(JsonValue::as_str)
                    .unwrap_or("")
                    .to_owned(),
                name: item
                    .get("name")
                    .and_then(JsonValue::as_str)
                    .unwrap_or("")
                    .to_owned(),
                message: item
                    .get("message")
                    .and_then(JsonValue::as_str)
                    .unwrap_or("")
                    .to_owned(),
                url: item
                    .get("url")
                    .and_then(JsonValue::as_str)
                    .unwrap_or("")
                    .to_owned(),
                line: item
                    .get("line")
                    .and_then(JsonValue::as_u64)
                    .and_then(|v| u32::try_from(v).ok())
                    .unwrap_or(0),
                column: item
                    .get("column")
                    .and_then(JsonValue::as_u64)
                    .and_then(|v| u32::try_from(v).ok())
                    .unwrap_or(0),
                timestamp_ms: item
                    .get("timestamp_ms")
                    .and_then(JsonValue::as_u64)
                    .unwrap_or(0),
            });
        }
    }
    Ok(entries)
}

fn dialog_record_to_json(e: &DialogRecord) -> JsonValue {
    let mut obj = JsonValue::obj([
        ("id", JsonValue::from(e.id)),
        ("kind", JsonValue::from(e.kind.as_str())),
        ("message", JsonValue::from(e.message.as_str())),
        ("accepted", JsonValue::Bool(e.accepted)),
        ("url", JsonValue::from(e.url.as_str())),
        ("timestamp_ms", JsonValue::from(e.timestamp_ms)),
    ]);
    if let Some(dv) = &e.default_value {
        obj.set("default_value", JsonValue::from(dv.as_str()));
    }
    if let Some(resp) = &e.response {
        obj.set("response", JsonValue::from(resp.as_str()));
    }
    obj
}

fn decode_dialog_records(val: Option<&JsonValue>) -> Result<Vec<DialogRecord>, String> {
    let mut entries = Vec::new();
    if let Some(arr) = val.and_then(JsonValue::as_array) {
        for item in arr.iter().take(MAX_DIALOG_LOG_ENTRIES) {
            entries.push(DialogRecord {
                id: req_u64(item, "id")?,
                kind: item
                    .get("kind")
                    .and_then(JsonValue::as_str)
                    .unwrap_or("alert")
                    .to_owned(),
                message: item
                    .get("message")
                    .and_then(JsonValue::as_str)
                    .unwrap_or("")
                    .to_owned(),
                default_value: item
                    .get("default_value")
                    .and_then(JsonValue::as_str)
                    .map(str::to_owned),
                accepted: item
                    .get("accepted")
                    .and_then(JsonValue::as_bool)
                    .unwrap_or(false),
                response: item
                    .get("response")
                    .and_then(JsonValue::as_str)
                    .map(str::to_owned),
                url: item
                    .get("url")
                    .and_then(JsonValue::as_str)
                    .unwrap_or("")
                    .to_owned(),
                timestamp_ms: item
                    .get("timestamp_ms")
                    .and_then(JsonValue::as_u64)
                    .unwrap_or(0),
            });
        }
    }
    Ok(entries)
}

// =========================================================================
// SandboxedTab Broker Handle
// =========================================================================

/// Broker handle to one isolated, OS-sandboxed content worker process
/// (`feather-viewer --content-worker`) paired with a zero-copy
/// [`SharedFrameSlot`] and a broker-side [`BrowserSession`].
///
/// Dropping [`SandboxedTab`] sends a graceful `Shutdown` message if the worker
/// is still alive and closes the underlying Job Object (`KILL_ON_JOB_CLOSE`),
/// guaranteeing zero leaked handles and zero orphaned worker processes.
pub struct SandboxedTab {
    process: SandboxedProcess,
    frame_slot: SharedFrameSlot,
    session: BrowserSession,
    security: WorkerSecurityStatus,
    network_log: VecDeque<NetworkLogEntry>,
    response_bodies: ResponseBodyStore,
    next_network_id: u64,
    extra_headers: Vec<(String, String)>,
    user_agent_override: Option<String>,
    accept_language_override: Option<String>,
    cache_disabled: bool,
    observer: Option<Arc<dyn BrokerEventObserver>>,
    intercept_hub: Arc<FetchInterceptHub>,
    crashed: bool,
    shut_down: bool,
}

impl SandboxedTab {
    /// Spawns `worker_exe` (`feather-viewer.exe`) with `--content-worker`
    /// inside a Windows sandbox configured by `config`, brokered by `session`.
    pub fn spawn(
        worker_exe: &Path,
        config: SandboxedTabConfig,
        session: BrowserSession,
    ) -> Result<Self, BrokerError> {
        if config.max_width == 0 || config.max_height == 0 {
            return Err(BrokerError::InvalidArgument(
                "max_width and max_height must be non-zero",
            ));
        }
        if config.memory_limit_bytes == 0 {
            return Err(BrokerError::InvalidArgument(
                "memory_limit_bytes must be non-zero",
            ));
        }

        let mut policy = config.sandbox_policy;
        if policy.job_memory_limit_bytes == Some(DEFAULT_CONTENT_MEMORY_LIMIT)
            && config.memory_limit_bytes != DEFAULT_CONTENT_MEMORY_LIMIT
        {
            policy = policy.with_job_memory_limit_bytes(Some(config.memory_limit_bytes));
        }

        let frame_slot = SharedFrameSlot::create(config.max_width, config.max_height)?;
        let spawn_options = SpawnOptions::new().with_frame_slot(&frame_slot, ShmAccess::ReadWrite);
        let mut process = SandboxedProcess::spawn_with_options(
            worker_exe,
            &["--content-worker"],
            &policy,
            &spawn_options,
        )?;

        let ready_bytes = process
            .ipc()
            .recv()
            .map_err(map_ipc_error)?;
        let ready_msg = WorkerMessage::decode(&ready_bytes).map_err(BrokerError::Protocol)?;
        let security = match ready_msg {
            WorkerMessage::Ready(sec) => sec,
            WorkerMessage::Error { message } => return Err(BrokerError::WorkerError(message)),
            other => {
                return Err(BrokerError::Protocol(format!(
                    "expected Ready handshake from worker, got {other:?}"
                )));
            }
        };

        Ok(Self {
            process,
            frame_slot,
            session,
            security,
            network_log: VecDeque::new(),
            response_bodies: ResponseBodyStore::new(
                MAX_RESPONSE_BODY_TOTAL_BYTES,
                MAX_RESPONSE_BODY_ENTRY_BYTES,
            ),
            next_network_id: 1,
            extra_headers: Vec::new(),
            user_agent_override: None,
            accept_language_override: None,
            cache_disabled: false,
            observer: None,
            intercept_hub: FetchInterceptHub::new(),
            crashed: false,
            shut_down: false,
        })
    }

    /// Attaches or clears an optional broker-side event observer.
    pub fn set_observer(&mut self, observer: Option<Arc<dyn BrokerEventObserver>>) {
        self.observer = observer;
    }

    /// Replaces the tab's shared [`FetchInterceptHub`] (used by CDP bridges so
    /// `Fetch.*` commands can resolve paused requests directly from the
    /// WebSocket thread without deadlocking on the tab command loop).
    pub fn set_intercept_hub(&mut self, hub: Arc<FetchInterceptHub>) {
        self.intercept_hub = hub;
    }

    /// Returns a handle to this tab's [`FetchInterceptHub`].
    pub fn intercept_hub(&self) -> Arc<FetchInterceptHub> {
        Arc::clone(&self.intercept_hub)
    }

    /// Returns the OS process identifier (PID) of the sandboxed content worker.
    pub fn child_pid(&self) -> u32 {
        self.process.pid()
    }

    /// Returns the kernel security probe reported by the content worker on startup.
    pub fn security_status(&self) -> &WorkerSecurityStatus {
        &self.security
    }

    /// Returns the child's current private commit memory usage in bytes, as
    /// reported by Windows and its Job Object.
    pub fn memory_usage_bytes(&self) -> Option<u64> {
        self.process
            .memory_usage()
            .map(|mem| mem.private_bytes as u64)
    }

    /// Borrows the broker-owned [`BrowserSession`] (`CookieJar`, `HttpCache`,
    /// `DomainBlocklist`, `StorageManager`).
    pub fn session(&self) -> &BrowserSession {
        &self.session
    }

    /// Mutably borrows the broker-owned [`BrowserSession`].
    pub fn session_mut(&mut self) -> &mut BrowserSession {
        &mut self.session
    }

    /// Zero-copy read of the latest rendered RGBA8888 frame directly from the
    /// brokered [`SharedFrameSlot`].
    pub fn read_frame(&self) -> Result<(FrameHeader, &[u8]), BrokerError> {
        Ok(self.frame_slot.read_frame()?)
    }

    /// Navigates the content worker to `url` at CSS viewport `(width, height)`
    /// and DPI `scale`, proxying all HTTP/HTTPS requests through `self.session`.
    pub fn navigate(
        &mut self,
        url: &str,
        width: u32,
        height: u32,
        scale: f32,
    ) -> Result<TabFrameMeta, BrokerError> {
        validate_viewport(width, height, scale)?;
        self.send_expect_frame(&BrokerMessage::Navigate {
            url: url.to_owned(),
            width,
            height,
            scale,
        })
    }

    /// Replaces the current document's HTML content in-place (for CDP
    /// `Page.setDocumentContent`), re-rendering into [`SharedFrameSlot`].
    pub fn set_document_content(&mut self, html: &str) -> Result<TabFrameMeta, BrokerError> {
        self.send_expect_frame(&BrokerMessage::SetDocumentContent {
            html: html.to_owned(),
        })
    }

    /// Renders the current document under `@media print` into a zero-dependency
    /// paginated PDF 1.4 byte stream, returning the base64-encoded PDF data.
    pub fn print_to_pdf(&mut self, options: crate::PdfOptions) -> Result<String, BrokerError> {
        match self.send_and_pump(&BrokerMessage::PrintToPdf(options))? {
            WorkerMessage::PdfData { data_b64 } => Ok(data_b64),
            WorkerMessage::Error { message } => Err(BrokerError::WorkerError(message)),
            other => Err(BrokerError::Protocol(format!(
                "expected PdfData from worker, got {other:?}"
            ))),
        }
    }

    /// Reloads the current page (bypassing HTTP cache lookup).
    pub fn reload(&mut self) -> Result<TabFrameMeta, BrokerError> {
        self.send_expect_frame(&BrokerMessage::Reload)
    }

    /// Navigates one step back in the tab's history stack.
    pub fn go_back(&mut self) -> Result<TabFrameMeta, BrokerError> {
        self.send_expect_frame(&BrokerMessage::GoBack)
    }

    /// Navigates one step forward in the tab's history stack.
    pub fn go_forward(&mut self) -> Result<TabFrameMeta, BrokerError> {
        self.send_expect_frame(&BrokerMessage::GoForward)
    }

    /// Returns the tab's navigation history entries and active index.
    pub fn navigation_history(&mut self) -> Result<NavigationHistory, BrokerError> {
        match self.send_and_pump(&BrokerMessage::GetNavigationHistory)? {
            WorkerMessage::NavigationHistory(hist) => Ok(hist),
            WorkerMessage::Error { message } => Err(BrokerError::WorkerError(message)),
            other => Err(BrokerError::Protocol(format!(
                "expected NavigationHistory from worker, got {other:?}"
            ))),
        }
    }

    /// Navigates to the history entry with `entry_id` without truncating
    /// forward history.
    pub fn navigate_to_history_entry(
        &mut self,
        entry_id: u64,
    ) -> Result<TabFrameMeta, BrokerError> {
        self.send_expect_frame(&BrokerMessage::NavigateToHistoryEntry { entry_id })
    }

    /// Resizes the content worker's viewport to CSS `(width, height)` and DPI `scale`.
    pub fn resize(
        &mut self,
        width: u32,
        height: u32,
        scale: f32,
    ) -> Result<TabFrameMeta, BrokerError> {
        validate_viewport(width, height, scale)?;
        self.send_expect_frame(&BrokerMessage::Resize {
            width,
            height,
            scale,
        })
    }

    /// Dispatches a pointer move/down/up event at CSS coordinates `(x, y)`.
    pub fn pointer(
        &mut self,
        kind: PointerKind,
        x: f32,
        y: f32,
        button: u16,
        modifiers: Modifiers,
    ) -> Result<TabFrameMeta, BrokerError> {
        if !x.is_finite() || !y.is_finite() {
            return Err(BrokerError::InvalidArgument("pointer coordinates must be finite"));
        }
        self.send_expect_frame(&BrokerMessage::Pointer {
            kind,
            x,
            y,
            button,
            modifiers,
        })
    }

    /// Dispatches a mouse-wheel event at CSS coordinates `(x, y)` with CSS deltas.
    pub fn wheel(
        &mut self,
        x: f32,
        y: f32,
        delta_x: f32,
        delta_y: f32,
        modifiers: Modifiers,
    ) -> Result<TabFrameMeta, BrokerError> {
        if !x.is_finite() || !y.is_finite() || !delta_x.is_finite() || !delta_y.is_finite() {
            return Err(BrokerError::InvalidArgument("wheel coordinates and deltas must be finite"));
        }
        self.send_expect_frame(&BrokerMessage::Wheel {
            x,
            y,
            delta_x,
            delta_y,
            modifiers,
        })
    }

    /// Dispatches a keyboard press (`down = true`) or release (`down = false`).
    pub fn key(
        &mut self,
        down: bool,
        key: Option<&str>,
        code: Option<&str>,
        vk: u32,
        modifiers: Modifiers,
        repeat: bool,
    ) -> Result<TabFrameMeta, BrokerError> {
        self.send_expect_frame(&BrokerMessage::Key {
            down,
            key: key.map(str::to_owned),
            code: code.map(str::to_owned),
            vk,
            modifiers,
            repeat,
        })
    }

    /// Dispatches committed text input to the focused editable control.
    pub fn text_input(&mut self, text: &str) -> Result<TabFrameMeta, BrokerError> {
        self.send_expect_frame(&BrokerMessage::TextInput {
            text: text.to_owned(),
        })
    }

    /// Evaluates a JavaScript `expression` inside the sandboxed page runtime.
    pub fn evaluate_js(&mut self, expression: &str) -> Result<JsEvalResult, BrokerError> {
        self.evaluate_js_with_meta(expression).map(|(eval, _)| eval)
    }

    /// Evaluates a JavaScript `expression` inside the sandboxed page runtime
    /// and returns updated frame/page metadata alongside the result.
    pub fn evaluate_js_with_meta(
        &mut self,
        expression: &str,
    ) -> Result<(JsEvalResult, Option<TabFrameMeta>), BrokerError> {
        match self.send_and_pump(&BrokerMessage::EvaluateJs {
            expression: expression.to_owned(),
        })? {
            WorkerMessage::EvalResult { eval, meta } => Ok((eval, meta)),
            WorkerMessage::Error { message } => Err(BrokerError::WorkerError(message)),
            other => Err(BrokerError::Protocol(format!(
                "expected EvalResult from worker, got {other:?}"
            ))),
        }
    }

    /// Evaluates a JavaScript `expression` inside the sandboxed page runtime
    /// with full CDP `Runtime.evaluate` options (`returnByValue`, `awaitPromise`,
    /// `objectGroup`, `silent`).
    pub fn evaluate_cdp_with_meta(
        &mut self,
        expression: &str,
        options: crate::CdpEvalOptions,
    ) -> Result<(CdpEvalResult, Option<TabFrameMeta>), BrokerError> {
        match self.send_and_pump(&BrokerMessage::EvaluateCdp {
            expression: expression.to_owned(),
            options,
        })? {
            WorkerMessage::CdpEvalResult { eval, meta } => Ok((eval, meta)),
            WorkerMessage::Error { message } => Err(BrokerError::WorkerError(message)),
            other => Err(BrokerError::Protocol(format!(
                "expected CdpEvalResult from worker, got {other:?}"
            ))),
        }
    }

    /// Invokes `function_declaration` on a pinned RemoteObject (`object_id`) or `window`.
    pub fn call_function_on_with_meta(
        &mut self,
        function_declaration: &str,
        object_id: Option<String>,
        arguments: Vec<crate::CdpCallArgument>,
        options: crate::CdpEvalOptions,
    ) -> Result<(CdpEvalResult, Option<TabFrameMeta>), BrokerError> {
        match self.send_and_pump(&BrokerMessage::CallFunctionOn {
            function_declaration: function_declaration.to_owned(),
            object_id,
            arguments,
            options,
        })? {
            WorkerMessage::CdpEvalResult { eval, meta } => Ok((eval, meta)),
            WorkerMessage::Error { message } => Err(BrokerError::WorkerError(message)),
            other => Err(BrokerError::Protocol(format!(
                "expected CdpEvalResult from worker, got {other:?}"
            ))),
        }
    }

    /// Releases a pinned CDP RemoteObject handle in the worker.
    pub fn release_object(&mut self, object_id: &str) -> Result<(), BrokerError> {
        match self.send_and_pump(&BrokerMessage::ReleaseObject {
            object_id: object_id.to_owned(),
        })? {
            WorkerMessage::Ack => Ok(()),
            WorkerMessage::Error { message } => Err(BrokerError::WorkerError(message)),
            other => Err(BrokerError::Protocol(format!(
                "expected Ack from worker, got {other:?}"
            ))),
        }
    }

    /// Releases all pinned CDP RemoteObjects belonging to `object_group` in the worker.
    pub fn release_object_group(&mut self, object_group: &str) -> Result<(), BrokerError> {
        match self.send_and_pump(&BrokerMessage::ReleaseObjectGroup {
            object_group: object_group.to_owned(),
        })? {
            WorkerMessage::Ack => Ok(()),
            WorkerMessage::Error { message } => Err(BrokerError::WorkerError(message)),
            other => Err(BrokerError::Protocol(format!(
                "expected Ack from worker, got {other:?}"
            ))),
        }
    }

    /// Triggers JS GC, `Document::compact`, cache clearing, Direct2D/font cache
    /// trimming, and heap compaction inside the content worker.
    pub fn compact_memory(&mut self) -> Result<CompactMemoryResult, BrokerError> {
        match self.send_and_pump(&BrokerMessage::CompactMemory)? {
            WorkerMessage::CompactResult(res) => Ok(res),
            WorkerMessage::Error { message } => Err(BrokerError::WorkerError(message)),
            other => Err(BrokerError::Protocol(format!(
                "expected CompactResult from worker, got {other:?}"
            ))),
        }
    }

    /// Returns console messages and runtime errors captured by the worker.
    pub fn console_messages(&mut self, clear: bool) -> Result<Vec<ConsoleLogEntry>, BrokerError> {
        match self.send_and_pump(&BrokerMessage::GetConsoleMessages { clear })? {
            WorkerMessage::ConsoleMessages(entries) => Ok(entries),
            WorkerMessage::Error { message } => Err(BrokerError::WorkerError(message)),
            other => Err(BrokerError::Protocol(format!(
                "expected ConsoleMessages from worker, got {other:?}"
            ))),
        }
    }

    /// Returns JavaScript modal dialogs (`alert`, `confirm`, `prompt`) recorded by the worker.
    pub fn dialogs(&mut self, clear: bool) -> Result<Vec<DialogRecord>, BrokerError> {
        match self.send_and_pump(&BrokerMessage::GetDialogs { clear })? {
            WorkerMessage::Dialogs(entries) => Ok(entries),
            WorkerMessage::Error { message } => Err(BrokerError::WorkerError(message)),
            other => Err(BrokerError::Protocol(format!(
                "expected Dialogs from worker, got {other:?}"
            ))),
        }
    }

    /// Configures how subsequent `window.alert`/`confirm`/`prompt` calls respond in the worker.
    pub fn set_dialog_policy(
        &mut self,
        accept: bool,
        prompt_text: Option<String>,
    ) -> Result<(), BrokerError> {
        match self.send_and_pump(&BrokerMessage::SetDialogPolicy {
            accept,
            prompt_text,
        })? {
            WorkerMessage::Ack => Ok(()),
            WorkerMessage::Error { message } => Err(BrokerError::WorkerError(message)),
            other => Err(BrokerError::Protocol(format!(
                "expected Ack from worker, got {other:?}"
            ))),
        }
    }

    /// Returns broker-observed HTTP/HTTPS/file/blocked requests for this tab.
    pub fn network_requests(&mut self, clear: bool) -> Vec<NetworkLogEntry> {
        if clear {
            self.network_log.drain(..).collect()
        } else {
            self.network_log.iter().cloned().collect()
        }
    }

    /// Returns a single recorded network request (including response body preview) by `id`.
    pub fn network_request_by_id(&self, id: u64) -> Option<NetworkLogEntry> {
        self.network_log.iter().find(|e| e.id == id).cloned()
    }

    /// Returns the buffered response body for network request `id` as
    /// `(body, base64_encoded)`, or `None` if evicted, oversized (>2 MiB), or unknown.
    pub fn network_response_body(&self, id: u64) -> Option<(String, bool)> {
        self.response_bodies.get(id)
    }

    /// Sets extra HTTP headers sent on subsequent outgoing HTTP/HTTPS fetches for this tab.
    pub fn set_extra_headers(&mut self, headers: Vec<(String, String)>) {
        self.extra_headers = headers
            .into_iter()
            .filter(|(k, v)| {
                !k.is_empty()
                    && !k.eq_ignore_ascii_case("cookie")
                    && !k.eq_ignore_ascii_case("host")
                    && !k.eq_ignore_ascii_case("content-length")
                    && !k.bytes().any(|b| b == b'\r' || b == b'\n' || b == 0)
                    && !v.bytes().any(|b| b == b'\r' || b == b'\n' || b == 0)
            })
            .take(MAX_EXTRA_HEADERS)
            .collect();
    }

    /// Overrides the outgoing `User-Agent` and `Accept-Language` HTTP headers
    /// for broker-proxied fetches and propagates `navigator.userAgent`,
    /// `navigator.language`/`languages`, and `navigator.platform` to the worker.
    pub fn set_user_agent_override(
        &mut self,
        user_agent: String,
        accept_language: Option<String>,
        platform: Option<String>,
    ) -> Result<(), BrokerError> {
        let valid_header = |s: &str| !s.is_empty() && !s.bytes().any(|b| b == b'\r' || b == b'\n' || b == 0);
        self.user_agent_override = valid_header(&user_agent).then(|| user_agent.clone());
        self.accept_language_override = accept_language
            .as_deref()
            .filter(|s| valid_header(s))
            .map(str::to_owned);
        match self.send_and_pump(&BrokerMessage::SetUserAgentOverride {
            user_agent,
            accept_language,
            platform,
        })? {
            WorkerMessage::Ack => Ok(()),
            WorkerMessage::Error { message } => Err(BrokerError::WorkerError(message)),
            other => Err(BrokerError::Protocol(format!(
                "expected Ack from worker, got {other:?}"
            ))),
        }
    }

    /// Emulates CSS media type (`"screen"`, `"print"`, `""`) and media features
    /// (`prefers-color-scheme`, `prefers-reduced-motion`, etc.), re-rendering
    /// the current page into [`SharedFrameSlot`].
    pub fn set_emulated_media(
        &mut self,
        media: Option<String>,
        features: Option<Vec<(String, String)>>,
    ) -> Result<TabFrameMeta, BrokerError> {
        self.send_expect_frame(&BrokerMessage::SetEmulatedMedia { media, features })
    }

    /// Disables or re-enables page script execution in the content worker,
    /// updating `<noscript>` parsing, `@media (scripting)`, and timer/event suppression.
    pub fn set_script_execution_disabled(
        &mut self,
        disabled: bool,
    ) -> Result<TabFrameMeta, BrokerError> {
        self.send_expect_frame(&BrokerMessage::SetScriptExecutionDisabled { disabled })
    }

    /// Overrides or clears the worker's default IANA time zone.
    pub fn set_timezone_override(&mut self, timezone_id: Option<String>) -> Result<(), BrokerError> {
        match self.send_and_pump(&BrokerMessage::SetTimezoneOverride { timezone_id })? {
            WorkerMessage::Ack => Ok(()),
            WorkerMessage::Error { message } => Err(BrokerError::WorkerError(message)),
            other => Err(BrokerError::Protocol(format!(
                "expected Ack from worker, got {other:?}"
            ))),
        }
    }

    /// Overrides or clears the worker's default BCP 47 locale.
    pub fn set_locale_override(&mut self, locale: Option<String>) -> Result<(), BrokerError> {
        match self.send_and_pump(&BrokerMessage::SetLocaleOverride { locale })? {
            WorkerMessage::Ack => Ok(()),
            WorkerMessage::Error { message } => Err(BrokerError::WorkerError(message)),
            other => Err(BrokerError::Protocol(format!(
                "expected Ack from worker, got {other:?}"
            ))),
        }
    }

    /// Overrides or clears the worker's `navigator.geolocation` coordinates.
    pub fn set_geolocation_override(
        &mut self,
        geo: Option<crate::GeolocationOverride>,
    ) -> Result<(), BrokerError> {
        match self.send_and_pump(&BrokerMessage::SetGeolocationOverride { geo })? {
            WorkerMessage::Ack => Ok(()),
            WorkerMessage::Error { message } => Err(BrokerError::WorkerError(message)),
            other => Err(BrokerError::Protocol(format!(
                "expected Ack from worker, got {other:?}"
            ))),
        }
    }

    /// Disables or re-enables HTTP caching for broker-proxied fetches on this tab
    /// (forcing `CacheMode::NoStore` when `disabled` is true).
    pub fn set_cache_disabled(&mut self, disabled: bool) {
        self.cache_disabled = disabled;
    }

    /// Synchronizes non-`HttpOnly` cookies from the broker's authoritative
    /// `CookieJar` for `current_url` down to the sandboxed content worker so
    /// JavaScript `document.cookie` immediately reflects CDP cookie mutations.
    pub fn sync_cookies(&mut self, current_url: &str) -> Result<(), BrokerError> {
        let document_cookies = Url::parse(current_url, None)
            .map(|u| {
                let now = crate::current_unix_seconds();
                let jar = self.session.fetcher().cookies();
                export_document_cookies_for_url(&jar, &u, now)
            })
            .unwrap_or_default();
        match self.send_and_pump(&BrokerMessage::SyncCookies {
            url: current_url.to_owned(),
            document_cookies,
        })? {
            WorkerMessage::Ack => Ok(()),
            WorkerMessage::Error { message } => Err(BrokerError::WorkerError(message)),
            other => Err(BrokerError::Protocol(format!(
                "expected Ack from worker, got {other:?}"
            ))),
        }
    }

    /// Runs due timers, CSS animations, and `requestAnimationFrame` callbacks
    /// in the content worker, repainting into [`SharedFrameSlot`] if dirty.
    pub fn tick(&mut self) -> Result<TabFrameMeta, BrokerError> {
        self.send_expect_frame(&BrokerMessage::Tick { animations: true })
    }

    /// Runs due script timers, pending `fetch`/`XHR` callbacks, and
    /// `requestAnimationFrame` callbacks without advancing visual CSS animation
    /// frames (used by headless/background timer wakeups so idle pages with
    /// infinite CSS animations do not spin the renderer).
    pub fn script_tick(&mut self) -> Result<TabFrameMeta, BrokerError> {
        self.send_expect_frame(&BrokerMessage::Tick { animations: false })
    }

    /// Immediately terminates the sandboxed worker's Job Object. Subsequent
    /// commands cleanly return [`BrokerError::WorkerCrashed`].
    pub fn terminate(&mut self) -> Result<(), BrokerError> {
        self.crashed = true;
        self.process.kill()?;
        Ok(())
    }

    /// Gracefully shuts down the sandboxed content worker and releases all OS handles.
    pub fn shutdown(mut self) {
        self.shutdown_inner();
    }

    /// Gracefully shuts down the sandboxed content worker and returns the
    /// broker-owned [`BrowserSession`] (for example so a host shell can persist
    /// the profile to disk).
    pub fn into_session(mut self) -> BrowserSession {
        self.shutdown_inner();
        let replacement = BrowserSession::from_shared(
            self.session.fetcher().clone(),
            std::sync::Arc::clone(self.session.local_storage()),
        );
        std::mem::replace(&mut self.session, replacement)
    }

    fn shutdown_inner(&mut self) {
        if self.shut_down {
            return;
        }
        self.shut_down = true;
        if !self.crashed {
            let encoded = BrokerMessage::Shutdown.encode();
            if self.process.ipc().send(&encoded).is_ok() {
                let _ = self.process.ipc().recv();
            }
            self.process.ipc().close_write();
            if !matches!(self.process.wait_timeout(SHUTDOWN_WAIT), Ok(Some(_))) {
                let _ = self.process.kill();
            }
        } else {
            let _ = self.process.kill();
        }
    }

    fn send_expect_frame(&mut self, msg: &BrokerMessage) -> Result<TabFrameMeta, BrokerError> {
        match self.send_and_pump(msg)? {
            WorkerMessage::FrameResult(meta) => Ok(meta),
            WorkerMessage::Error { message } => Err(BrokerError::WorkerError(message)),
            other => Err(BrokerError::Protocol(format!(
                "expected FrameResult from worker, got {other:?}"
            ))),
        }
    }

    fn send_and_pump(&mut self, msg: &BrokerMessage) -> Result<WorkerMessage, BrokerError> {
        if self.crashed || self.shut_down {
            return Err(BrokerError::WorkerCrashed);
        }
        let encoded = msg.encode();
        if let Err(err) = self.process.ipc().send(&encoded) {
            return Err(self.handle_ipc_failure(err));
        }

        loop {
            let raw = match self.process.ipc().recv() {
                Ok(raw) => raw,
                Err(err) => return Err(self.handle_ipc_failure(err)),
            };
            let decoded = WorkerMessage::decode(&raw).map_err(BrokerError::Protocol)?;
            match decoded {
                WorkerMessage::FetchRequest(fetch_req) => {
                    let response = self.execute_broker_fetch(&fetch_req);
                    let reply_bytes = BrokerMessage::FetchResponse(response).encode();
                    if let Err(err) = self.process.ipc().send(&reply_bytes) {
                        return Err(self.handle_ipc_failure(err));
                    }
                }
                WorkerMessage::Events {
                    console,
                    exceptions,
                    dialogs,
                } => {
                    if let Some(observer) = self.observer.as_ref() {
                        for entry in &console {
                            observer.on_console(entry);
                        }
                        for record in &exceptions {
                            observer.on_exception(record);
                        }
                        for record in &dialogs {
                            observer.on_dialog(record);
                        }
                    }
                }
                other => return Ok(other),
            }
        }
    }

    fn handle_ipc_failure(&mut self, err: IpcError) -> BrokerError {
        let mapped = map_ipc_error(err);
        if mapped == BrokerError::WorkerCrashed {
            self.crashed = true;
        }
        mapped
    }

    fn execute_broker_fetch(&mut self, req: &BrokerFetchRequest) -> BrokerFetchResponse {
        let started = Instant::now();
        let timestamp_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64);

        let mut effective_headers: Vec<(String, String)> = req
            .headers
            .iter()
            .filter(|(k, _)| !k.eq_ignore_ascii_case("cookie"))
            .cloned()
            .collect();
        for (ek, ev) in &self.extra_headers {
            if !effective_headers
                .iter()
                .any(|(k, _)| k.eq_ignore_ascii_case(ek))
            {
                effective_headers.push((ek.clone(), ev.clone()));
            }
        }
        if let Some(ref ua) = self.user_agent_override {
            effective_headers.retain(|(k, _)| !k.eq_ignore_ascii_case("user-agent"));
            effective_headers.push(("User-Agent".to_owned(), ua.clone()));
        }
        if let Some(ref lang) = self.accept_language_override
            && !effective_headers
                .iter()
                .any(|(k, _)| k.eq_ignore_ascii_case("accept-language"))
        {
            effective_headers.push(("Accept-Language".to_owned(), lang.clone()));
        }
        let req_bytes = (req.body_b64.len() / 4) * 3;
        let id = self.next_network_id;
        self.next_network_id = self.next_network_id.saturating_add(1);

        if let Some(observer) = self.observer.as_ref() {
            observer.on_network_request_will_be_sent(
                id,
                &req.method,
                &req.url,
                &effective_headers,
                req.is_subresource,
                timestamp_ms,
            );
        }

        let mut req_cow = req.clone();
        let mut synthetic = None;
        let is_http = req.url.starts_with("http://") || req.url.starts_with("https://");
        if is_http && self.intercept_hub.is_enabled() {
            let resource_type = if req.is_subresource { "Fetch" } else { "Document" };
            let post_data = (!req.body_b64.is_empty())
                .then(|| base64_decode(&req.body_b64))
                .flatten()
                .map(|b| String::from_utf8_lossy(&b).into_owned());
            let observer = self.observer.as_ref();
            if let Some(decision) = self.intercept_hub.pause_if_matched(
                id,
                &req.method,
                &req.url,
                &effective_headers,
                post_data,
                resource_type,
                |paused| {
                    if let Some(obs) = observer {
                        obs.on_fetch_request_paused(paused);
                    }
                },
            ) {
                match decision {
                    FetchDecision::Continue {
                        url,
                        method,
                        headers,
                        post_data,
                    } => {
                        if let Some(u) = url {
                            req_cow.url = u;
                        }
                        if let Some(m) = method {
                            req_cow.method = m;
                        }
                        if let Some(hdrs) = headers {
                            effective_headers = hdrs;
                        }
                        if let Some(pd) = post_data {
                            req_cow.body_b64 = base64_encode(&pd);
                        }
                    }
                    FetchDecision::Fulfill {
                        status,
                        status_text,
                        headers,
                        body,
                    } => {
                        let raw_len = body.len();
                        let preview = extract_text_body_preview(&headers, &body);
                        let resp = BrokerFetchResponse {
                            id: req.id,
                            ok: true,
                            status,
                            status_text,
                            final_url: req.url.clone(),
                            headers,
                            body_b64: base64_encode(&body),
                            error: None,
                            document_cookies: Vec::new(),
                        };
                        synthetic = Some((resp, false, raw_len, preview, Some(body)));
                    }
                    FetchDecision::Fail { error_reason } => {
                        let resp = BrokerFetchResponse {
                            id: req.id,
                            ok: false,
                            status: 0,
                            status_text: String::new(),
                            final_url: req.url.clone(),
                            headers: Vec::new(),
                            body_b64: String::new(),
                            error: Some(format!("net::ERR_{}", error_reason.to_uppercase())),
                            document_cookies: Vec::new(),
                        };
                        synthetic = Some((resp, true, 0, None, None));
                    }
                }
            }
        }

        let (resp, blocked, raw_body_len, body_preview, raw_body) = match synthetic {
            Some(s) => s,
            None => self.execute_broker_fetch_inner(&req_cow, &effective_headers),
        };

        let duration_ms = started.elapsed().as_millis() as u64;
        let finish_ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(timestamp_ms, |d| d.as_millis() as u64);
        let content_type = resp
            .headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("content-type"))
            .map(|(_, v)| v.clone());
        if resp.ok
            && let Some(bytes) = raw_body
        {
            let is_base64 =
                !(is_text_content_type(&resp.headers) && std::str::from_utf8(&bytes).is_ok());
            self.response_bodies.insert(id, bytes, is_base64);
        }
        if self.network_log.len() >= MAX_NETWORK_LOG_ENTRIES {
            self.network_log.pop_front();
        }
        let entry = NetworkLogEntry {
            id,
            method: req.method.clone(),
            url: req.url.clone(),
            final_url: resp.final_url.clone(),
            status: resp.status,
            status_text: resp.status_text.clone(),
            ok: resp.ok,
            blocked,
            is_subresource: req.is_subresource,
            content_type,
            request_headers: effective_headers,
            response_headers: resp.headers.clone(),
            request_bytes: req_bytes,
            response_bytes: raw_body_len,
            duration_ms,
            timestamp_ms,
            error: resp.error.clone(),
            body_preview,
        };
        if let Some(observer) = self.observer.as_ref() {
            if entry.ok {
                observer.on_network_response_received(&entry);
                observer.on_network_loading_finished(id, raw_body_len, finish_ts);
            } else {
                observer.on_network_loading_failed(
                    id,
                    entry.error.as_deref().unwrap_or("request failed"),
                    blocked,
                    finish_ts,
                );
            }
        }
        self.network_log.push_back(entry);
        resp
    }

    fn execute_broker_fetch_inner(
        &mut self,
        req: &BrokerFetchRequest,
        effective_headers: &[(String, String)],
    ) -> (BrokerFetchResponse, bool, usize, Option<String>, Option<Vec<u8>>) {
        let fail = |id: u64, msg: String, blocked: bool| {
            (
                BrokerFetchResponse {
                    id,
                    ok: false,
                    status: 0,
                    status_text: String::new(),
                    final_url: req.url.clone(),
                    headers: Vec::new(),
                    body_b64: String::new(),
                    error: Some(msg),
                    document_cookies: Vec::new(),
                },
                blocked,
                0,
                None,
                None,
            )
        };

        let Ok(url) = Url::parse(&req.url, None) else {
            return fail(req.id, "invalid URL".into(), false);
        };

        match url.scheme() {
            "http" | "https" => {}
            "file" => {
                // Enforce the strict file-origin boundary in the broker so a
                // compromised web content process can never exfiltrate local files.
                if req.is_subresource {
                    let from_file = req
                        .origin_url
                        .as_deref()
                        .and_then(|o| Url::parse(o, None).ok())
                        .is_some_and(|u| u.scheme() == "file");
                    if !from_file {
                        return fail(
                            req.id,
                            "only a page that is a file may read files of this machine".into(),
                            true,
                        );
                    }
                }
                return match crate::resource::fetch_local(&url) {
                    Ok(res) => {
                        if res.body.len() > MAX_BROKER_FETCH_BODY_BYTES {
                            return fail(
                                req.id,
                                "file exceeds broker IPC transfer limit".into(),
                                false,
                            );
                        }
                        let mut headers = Vec::new();
                        if let Some(mt) = res.media_type {
                            headers.push(("Content-Type".to_owned(), mt));
                        }
                        let body_len = res.body.len();
                        let preview = extract_text_body_preview(&headers, &res.body);
                        let body_b64 = base64_encode(&res.body);
                        let stored_body = (body_len <= MAX_RESPONSE_BODY_ENTRY_BYTES)
                            .then_some(res.body);
                        (
                            BrokerFetchResponse {
                                id: req.id,
                                ok: true,
                                status: 200,
                                status_text: "OK".to_owned(),
                                final_url: res.url,
                                headers,
                                body_b64,
                                error: None,
                                document_cookies: Vec::new(),
                            },
                            false,
                            body_len,
                            preview,
                            stored_body,
                        )
                    }
                    Err(e) => fail(req.id, e, false),
                };
            }
            other => {
                return fail(req.id, format!("unsupported URL scheme '{other}'"), false);
            }
        }

        // Enforce the session's ad/tracker blocklist for subresources before hitting
        // the network (when `blocks_top_level()` is true, `Fetcher::fetch` checks it
        // directly so we avoid double-counting).
        if req.is_subresource
            && let Some(blocklist) = self.session.fetcher().blocklist()
            && !blocklist.blocks_top_level()
            && blocklist.check_and_count_host(url.hostname())
        {
            return fail(
                req.id,
                FetchError::BlockedByTracker(url.href_without_fragment().to_owned()).to_string(),
                true,
            );
        }

        let cache_mode = if self.cache_disabled {
            CacheMode::NoStore
        } else {
            match req.cache_mode.as_deref() {
                Some("no-store") => CacheMode::NoStore,
                Some("reload") => CacheMode::Reload,
                Some("no-cache") => CacheMode::NoCache,
                Some("force-cache") => CacheMode::ForceCache,
                _ => CacheMode::Default,
            }
        };

        let mut fetch_req = FetchRequest::new(&req.method, url.href_without_fragment())
            .mode(RequestMode::Navigate)
            .credentials(CredentialsMode::SameOrigin)
            .cache_mode(cache_mode)
            .redirect(if req.manual_redirects {
                RedirectMode::Manual
            } else {
                RedirectMode::Follow
            });

        if let Some(origin_str) = &req.origin_url
            && let Ok(origin_url) = Url::parse(origin_str, None)
        {
            fetch_req = fetch_req.origin_url(&origin_url);
        }

        // Merge any non-`HttpOnly` JS `document.cookie` writes synced from the
        // sandboxed worker into the broker's authoritative `CookieJar` before
        // sending the HTTP request. `set_document_cookie` enforces RFC 6265
        // domain/path rules and prevents overwriting `HttpOnly` cookies.
        if !req.document_cookies.is_empty() {
            let now = crate::current_unix_seconds();
            let mut jar = self.session.fetcher().cookies();
            for entry in &req.document_cookies {
                jar.set_document_cookie(&url, entry, now);
            }
        }

        for (k, v) in effective_headers {
            if !k.eq_ignore_ascii_case("cookie") {
                fetch_req = fetch_req.header(k.as_str(), v.as_str());
            }
        }

        if !req.body_b64.is_empty() {
            let Some(body) = base64_decode(&req.body_b64) else {
                return fail(req.id, "invalid base64 request body".into(), false);
            };
            if body.len() > MAX_BROKER_FETCH_BODY_BYTES {
                return fail(
                    req.id,
                    "request body exceeds broker IPC transfer limit".into(),
                    false,
                );
            }
            fetch_req = fetch_req.body(body);
        }

        match self.session.fetcher().fetch(&fetch_req) {
            Ok(resp) => {
                if resp.body.len() > MAX_BROKER_FETCH_BODY_BYTES {
                    return fail(
                        req.id,
                        "response body exceeds broker IPC transfer limit".into(),
                        false,
                    );
                }
                let document_cookies = Url::parse(&resp.url, None)
                    .map(|final_u| {
                        let now = crate::current_unix_seconds();
                        let jar = self.session.fetcher().cookies();
                        export_document_cookies_for_url(&jar, &final_u, now)
                    })
                    .unwrap_or_default();
                let body_len = resp.body.len();
                let preview = extract_text_body_preview(&resp.headers, &resp.body);
                let body_b64 = base64_encode(&resp.body);
                let stored_body = (body_len <= MAX_RESPONSE_BODY_ENTRY_BYTES)
                    .then_some(resp.body);
                (
                    BrokerFetchResponse {
                        id: req.id,
                        ok: true,
                        status: resp.status,
                        status_text: resp.status_text,
                        final_url: resp.url,
                        headers: resp.headers,
                        body_b64,
                        error: None,
                        document_cookies,
                    },
                    false,
                    body_len,
                    preview,
                    stored_body,
                )
            }
            Err(err) => {
                let blocked = matches!(err, FetchError::BlockedByTracker(_));
                fail(req.id, err.to_string(), blocked)
            }
        }
    }
}

fn is_text_content_type(headers: &[(String, String)]) -> bool {
    let ct = headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("content-type"))
        .map(|(_, v)| v.to_ascii_lowercase())
        .unwrap_or_default();
    ct.is_empty()
        || ct.starts_with("text/")
        || ct.contains("json")
        || ct.contains("javascript")
        || ct.contains("ecmascript")
        || ct.contains("xml")
        || ct.contains("x-www-form-urlencoded")
}

fn extract_text_body_preview(headers: &[(String, String)], body: &[u8]) -> Option<String> {
    if body.is_empty() || !is_text_content_type(headers) {
        return None;
    }
    let slice = &body[..body.len().min(MAX_NETWORK_BODY_PREVIEW_BYTES)];
    let mut text = String::from_utf8_lossy(slice).into_owned();
    if body.len() > MAX_NETWORK_BODY_PREVIEW_BYTES {
        text.push_str("\n…[truncated]");
    }
    Some(text)
}

impl Drop for SandboxedTab {
    fn drop(&mut self) {
        self.shutdown_inner();
    }
}

fn validate_viewport(width: u32, height: u32, scale: f32) -> Result<(), BrokerError> {
    if !(1..=8192).contains(&width) || !(1..=8192).contains(&height) {
        return Err(BrokerError::InvalidArgument(
            "viewport width and height must be in 1..=8192",
        ));
    }
    if !scale.is_finite() || !(0.25..=8.0).contains(&scale) {
        return Err(BrokerError::InvalidArgument(
            "scale must be finite and in 0.25..=8.0",
        ));
    }
    Ok(())
}

fn map_ipc_error(err: IpcError) -> BrokerError {
    match err {
        IpcError::Closed | IpcError::UnexpectedEof | IpcError::Io { .. } => {
            BrokerError::WorkerCrashed
        }
        other => BrokerError::Ipc(other),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn worker_events_message_round_trips() {
        let msg = WorkerMessage::Events {
            console: vec![ConsoleLogEntry {
                id: 1,
                level: "warning".to_owned(),
                text: "be careful".to_owned(),
                url: "http://127.0.0.1/app".to_owned(),
                timestamp_ms: 1234,
            }],
            exceptions: vec![ExceptionRecord {
                id: 2,
                text: "Uncaught TypeError: bad".to_owned(),
                name: "TypeError".to_owned(),
                message: "bad".to_owned(),
                url: "http://127.0.0.1/app.js".to_owned(),
                line: 4,
                column: 9,
                timestamp_ms: 1235,
            }],
            dialogs: vec![DialogRecord {
                id: 3,
                kind: "prompt".to_owned(),
                message: "Name?".to_owned(),
                default_value: Some("Ada".to_owned()),
                accepted: true,
                response: Some("Grace".to_owned()),
                url: "http://127.0.0.1/app".to_owned(),
                timestamp_ms: 1236,
            }],
        };

        let encoded = msg.encode();
        let decoded = WorkerMessage::decode(&encoded).expect("decode Events");
        match decoded {
            WorkerMessage::Events {
                console,
                exceptions,
                dialogs,
            } => {
                assert_eq!(console.len(), 1);
                assert_eq!(console[0].level, "warning");
                assert_eq!(console[0].text, "be careful");

                assert_eq!(exceptions.len(), 1);
                assert_eq!(exceptions[0].name, "TypeError");
                assert_eq!(exceptions[0].message, "bad");
                assert_eq!(exceptions[0].line, 4);
                assert_eq!(exceptions[0].column, 9);

                assert_eq!(dialogs.len(), 1);
                assert_eq!(dialogs[0].kind, "prompt");
                assert_eq!(dialogs[0].response.as_deref(), Some("Grace"));
            }
            other => panic!("expected WorkerMessage::Events, got {other:?}"),
        }
    }

    #[test]
    fn response_body_store_enforces_entry_and_total_caps() {
        let mut store = ResponseBodyStore::new(10, 6);

        // Oversized entry (> 6 bytes) is rejected without disturbing existing entries.
        store.insert(1, vec![b'a'; 7], false);
        assert!(store.get(1).is_none());
        assert_eq!(store.total_bytes, 0);

        // Text entry stored cleanly as UTF-8.
        store.insert(2, b"hello".to_vec(), false);
        assert_eq!(store.get(2), Some(("hello".to_owned(), false)));

        // Binary entry stored as base64 on read.
        store.insert(3, vec![0x89, 0x50, 0x4E, 0x47], true);
        assert_eq!(store.get(3), Some((base64_encode(&[0x89, 0x50, 0x4E, 0x47]), true)));
        assert_eq!(store.total_bytes, 9);

        // Inserting 5 more bytes evicts id=2 (oldest) to stay within 10-byte total cap.
        store.insert(4, b"world".to_vec(), false);
        assert!(store.get(2).is_none());
        assert!(store.get(3).is_some());
        assert_eq!(store.get(4), Some(("world".to_owned(), false)));
        assert_eq!(store.total_bytes, 9);
    }
}
