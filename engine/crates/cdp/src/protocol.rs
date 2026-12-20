//! Chrome DevTools Protocol (CDP) types, backend trait, JSON-RPC framing, and
//! built-in [`MockBackend`].

use std::fmt;
use std::sync::Mutex;

use crate::json::JsonValue;

/// Generates a cryptographically random 32-character uppercase hexadecimal
/// CDP target ID (128 bits of entropy from Windows CNG via
/// `feather_wincrypto::random_bytes`), matching Chromium's target ID format.
pub fn random_target_id() -> Result<String, CdpError> {
    let mut bytes = [0u8; 16];
    feather_wincrypto::random_bytes(&mut bytes).map_err(|err| {
        CdpError::internal_error(format!("failed to generate random target id: {err}"))
    })?;
    Ok(encode_upper_hex(&bytes))
}

/// Generates a cryptographically random 32-character uppercase hexadecimal
/// flattened CDP session ID (128 bits of entropy from Windows CNG).
pub fn random_session_id() -> Result<String, CdpError> {
    let mut bytes = [0u8; 16];
    feather_wincrypto::random_bytes(&mut bytes).map_err(|err| {
        CdpError::internal_error(format!("failed to generate random session id: {err}"))
    })?;
    Ok(encode_upper_hex(&bytes))
}

pub(crate) fn encode_upper_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0F) as usize] as char);
    }
    out
}

/// Standard JSON-RPC 2.0 / CDP error codes.
pub mod error_code {
    pub const PARSE_ERROR: i64 = -32700;
    pub const INVALID_REQUEST: i64 = -32600;
    pub const METHOD_NOT_FOUND: i64 = -32601;
    pub const INVALID_PARAMS: i64 = -32602;
    pub const INTERNAL_ERROR: i64 = -32603;
    pub const SERVER_ERROR: i64 = -32000;
}

/// Browser version metadata advertised over `/json/version` and `Browser.getVersion`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrowserVersion {
    pub protocol_version: String,
    pub product: String,
    pub revision: String,
    pub user_agent: String,
    pub js_version: String,
    pub webkit_version: String,
}

impl Default for BrowserVersion {
    fn default() -> Self {
        Self {
            protocol_version: "1.3".to_owned(),
            product: "Feather/0.1.0".to_owned(),
            revision: "@feather-engine".to_owned(),
            user_agent: "Mozilla/5.0 (Windows NT 10.0; Win64; x64) Feather/0.1.0".to_owned(),
            js_version: "feather-js/0.1.0".to_owned(),
            webkit_version: "537.36 (@feather-engine)".to_owned(),
        }
    }
}

impl BrowserVersion {
    /// Serializes into the CDP `Browser.getVersion` response object.
    pub fn to_browser_get_version_json(&self) -> JsonValue {
        JsonValue::obj([
            ("protocolVersion", JsonValue::from(self.protocol_version.as_str())),
            ("product", JsonValue::from(self.product.as_str())),
            ("revision", JsonValue::from(self.revision.as_str())),
            ("userAgent", JsonValue::from(self.user_agent.as_str())),
            ("jsVersion", JsonValue::from(self.js_version.as_str())),
        ])
    }

    /// Serializes into the HTTP `GET /json/version` discovery object.
    pub fn to_http_version_json(&self, ws_browser_url: &str) -> JsonValue {
        JsonValue::obj([
            ("Browser", JsonValue::from(self.product.as_str())),
            ("Protocol-Version", JsonValue::from(self.protocol_version.as_str())),
            ("User-Agent", JsonValue::from(self.user_agent.as_str())),
            ("V8-Version", JsonValue::from(self.js_version.as_str())),
            ("WebKit-Version", JsonValue::from(self.webkit_version.as_str())),
            ("webSocketDebuggerUrl", JsonValue::from(ws_browser_url)),
        ])
    }
}

/// Metadata describing a debuggable browser target (tab/page, worker, etc.).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TargetInfo {
    pub target_id: String,
    pub target_type: String,
    pub title: String,
    pub url: String,
    pub attached: bool,
    pub browser_context_id: Option<String>,
    /// Marks internal browser chrome/UI targets (e.g. Feather's toolbar) which
    /// are strictly filtered out of every HTTP and WebSocket CDP surface.
    pub internal: bool,
}

impl TargetInfo {
    /// Constructs a regular user-visible `"page"` target.
    pub fn page(
        target_id: impl Into<String>,
        title: impl Into<String>,
        url: impl Into<String>,
    ) -> Self {
        Self {
            target_id: target_id.into(),
            target_type: "page".to_owned(),
            title: title.into(),
            url: url.into(),
            attached: false,
            browser_context_id: None,
            internal: false,
        }
    }

    /// Constructs an internal browser UI/toolbar target (never exposed over CDP).
    pub fn internal_ui(
        target_id: impl Into<String>,
        title: impl Into<String>,
        url: impl Into<String>,
    ) -> Self {
        Self {
            target_id: target_id.into(),
            target_type: "browser_ui".to_owned(),
            title: title.into(),
            url: url.into(),
            attached: false,
            browser_context_id: None,
            internal: true,
        }
    }

    /// Returns `true` iff this target may be exposed to external CDP clients.
    pub fn is_exposed(&self) -> bool {
        if self.internal {
            return false;
        }
        let ty = self.target_type.as_str();
        if ty.eq_ignore_ascii_case("browser_ui")
            || ty.eq_ignore_ascii_case("ui")
            || ty.eq_ignore_ascii_case("toolbar")
            || ty.eq_ignore_ascii_case("chrome_ui")
            || ty.eq_ignore_ascii_case("shell")
        {
            return false;
        }
        let lower_prefix = self.url.get(..18).unwrap_or(&self.url).to_ascii_lowercase();
        if lower_prefix.starts_with("feather://")
            || lower_prefix.starts_with("feather-ui://")
            || lower_prefix.starts_with("feather-internal://")
        {
            return false;
        }
        true
    }

    /// Formats this target for `GET /json`, `GET /json/list`, and `/json/new`.
    pub fn to_http_target_json(&self, port: u16) -> JsonValue {
        let ws_url = format!("ws://127.0.0.1:{port}/devtools/page/{}", self.target_id);
        JsonValue::obj([
            ("description", JsonValue::from("")),
            ("devtoolsFrontendUrl", JsonValue::from("")),
            ("id", JsonValue::from(self.target_id.as_str())),
            ("title", JsonValue::from(self.title.as_str())),
            ("type", JsonValue::from(self.target_type.as_str())),
            ("url", JsonValue::from(self.url.as_str())),
            ("webSocketDebuggerUrl", JsonValue::from(ws_url)),
        ])
    }

    /// Formats this target as a CDP `Target.TargetInfo` object.
    pub fn to_cdp_target_info_json(&self, attached_override: bool) -> JsonValue {
        let mut obj = JsonValue::obj([
            ("targetId", JsonValue::from(self.target_id.as_str())),
            ("type", JsonValue::from(self.target_type.as_str())),
            ("title", JsonValue::from(self.title.as_str())),
            ("url", JsonValue::from(self.url.as_str())),
            ("attached", JsonValue::from(self.attached || attached_override)),
            ("canAccessOpener", JsonValue::from(false)),
        ]);
        if let Some(ctx) = &self.browser_context_id {
            obj.set("browserContextId", JsonValue::from(ctx.as_str()));
        }
        obj
    }
}

/// A CDP / JSON-RPC 2.0 protocol error returned to the client.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CdpError {
    pub code: i64,
    pub message: String,
    pub data: Option<String>,
}

impl CdpError {
    pub fn new(code: i64, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            data: None,
        }
    }

    pub fn with_data(mut self, data: impl Into<String>) -> Self {
        self.data = Some(data.into());
        self
    }

    pub fn parse_error(message: impl Into<String>) -> Self {
        Self::new(error_code::PARSE_ERROR, message)
    }

    pub fn invalid_request(message: impl Into<String>) -> Self {
        Self::new(error_code::INVALID_REQUEST, message)
    }

    pub fn method_not_found(method: &str) -> Self {
        Self::new(
            error_code::METHOD_NOT_FOUND,
            format!("'{method}' wasn't found"),
        )
    }

    pub fn invalid_params(message: impl Into<String>) -> Self {
        Self::new(error_code::INVALID_PARAMS, message)
    }

    pub fn internal_error(message: impl Into<String>) -> Self {
        Self::new(error_code::INTERNAL_ERROR, message)
    }

    pub fn server_error(message: impl Into<String>) -> Self {
        Self::new(error_code::SERVER_ERROR, message)
    }

    pub fn to_json(&self) -> JsonValue {
        let mut obj = JsonValue::obj([
            ("code", JsonValue::from(self.code)),
            ("message", JsonValue::from(self.message.as_str())),
        ]);
        if let Some(data) = &self.data {
            obj.set("data", JsonValue::from(data.as_str()));
        }
        obj
    }
}

impl fmt::Display for CdpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "CDP error {}: {}", self.code, self.message)
    }
}

impl std::error::Error for CdpError {}

/// Thread-safe backend interface connecting the CDP transport server to the
/// browser / engine controller.
pub trait CdpBackend: Send + Sync + 'static {
    /// Returns browser version metadata.
    fn browser_version(&self) -> BrowserVersion;

    /// Lists known targets. Internal targets (`!target.is_exposed()`) are
    /// automatically filtered out by the server before returning to clients.
    fn list_targets(&self) -> Vec<TargetInfo>;

    /// Creates a new page target navigated to `url`.
    fn create_target(&self, url: &str) -> Result<TargetInfo, CdpError>;

    /// Closes the target with `target_id`, returning `Ok(true)` if it existed.
    fn close_target(&self, target_id: &str) -> Result<bool, CdpError>;

    /// Activates (brings to front) the target with `target_id`.
    ///
    /// Default implementation is a no-op so backends without tab focus state
    /// remain source-compatible.
    fn activate_target(&self, _target_id: &str) -> Result<(), CdpError> {
        Ok(())
    }

    /// Dispatches a CDP command (`Page.navigate`, `Runtime.evaluate`, etc.)
    /// either to a specific target (`Some(target_id)`) or at browser scope (`None`).
    fn dispatch_command(
        &self,
        target_id: Option<&str>,
        method: &str,
        params: &JsonValue,
    ) -> Result<JsonValue, CdpError>;

    /// Returns `true` when at least one target has active `Fetch.*` request
    /// interception enabled so blocking commands (`Page.navigate`,
    /// `Runtime.evaluate`, etc.) can run on a helper thread while the
    /// WebSocket read loop stays responsive to `Fetch.continueRequest` /
    /// `Fetch.fulfillRequest` / `Fetch.failRequest` / `Fetch.disable`.
    fn has_active_interception(&self) -> bool {
        false
    }

    /// Invoked when a client calls `Browser.close`.
    fn on_browser_close(&self) {}
}

/// A parsed incoming CDP JSON-RPC command message.
#[derive(Debug, Clone)]
pub struct CdpRequest {
    pub id: JsonValue,
    pub method: String,
    pub params: JsonValue,
    pub session_id: Option<String>,
}

/// Failure details from parsing an incoming JSON-RPC request, retaining any
/// parsed `id` / `sessionId` so the client receives a correlated error reply.
#[derive(Debug, Clone)]
pub struct RequestParseError {
    pub id: Option<JsonValue>,
    pub session_id: Option<String>,
    pub error: CdpError,
}

/// Parses a raw UTF-8 JSON-RPC command payload received over a CDP WebSocket.
pub fn parse_request(raw: &str) -> Result<CdpRequest, RequestParseError> {
    let val = JsonValue::parse(raw).map_err(|e| RequestParseError {
        id: None,
        session_id: None,
        error: CdpError::parse_error(format!("Parse error: {e}")),
    })?;

    if val.as_object().is_none() {
        return Err(RequestParseError {
            id: None,
            session_id: None,
            error: CdpError::invalid_request("JSON-RPC message must be a JSON object"),
        });
    }

    let id = match val.get("id") {
        Some(v @ JsonValue::Number(n)) if n.is_finite() => v.clone(),
        Some(v @ JsonValue::String(_)) => v.clone(),
        _ => {
            return Err(RequestParseError {
                id: None,
                session_id: None,
                error: CdpError::invalid_request("missing or invalid 'id' field"),
            });
        }
    };

    let session_id = match val.get("sessionId") {
        None | Some(JsonValue::Null) => None,
        Some(JsonValue::String(s)) => Some(s.clone()),
        Some(_) => {
            return Err(RequestParseError {
                id: Some(id),
                session_id: None,
                error: CdpError::invalid_params("'sessionId' must be a string"),
            });
        }
    };

    let method = match val.get("method").and_then(JsonValue::as_str) {
        Some(m) if !m.is_empty() => m.to_owned(),
        _ => {
            return Err(RequestParseError {
                id: Some(id),
                session_id,
                error: CdpError::invalid_request("missing or invalid 'method' field"),
            });
        }
    };

    let params = match val.get("params") {
        None | Some(JsonValue::Null) => JsonValue::empty_object(),
        Some(obj @ JsonValue::Object(_)) => obj.clone(),
        Some(_) => {
            return Err(RequestParseError {
                id: Some(id),
                session_id,
                error: CdpError::invalid_params("'params' must be a JSON object"),
            });
        }
    };

    Ok(CdpRequest {
        id,
        method,
        params,
        session_id,
    })
}

/// Formats a successful CDP JSON-RPC response message.
pub fn format_response_ok(id: JsonValue, result: JsonValue, session_id: Option<&str>) -> String {
    let mut obj = JsonValue::obj([("id", id), ("result", result)]);
    if let Some(sid) = session_id {
        obj.set("sessionId", JsonValue::from(sid));
    }
    obj.to_json_string()
}

/// Formats an error CDP JSON-RPC response message.
pub fn format_response_err(
    id: Option<JsonValue>,
    error: &CdpError,
    session_id: Option<&str>,
) -> String {
    let mut obj = JsonValue::empty_object();
    if let Some(id_val) = id {
        obj.set("id", id_val);
    }
    obj.set("error", error.to_json());
    if let Some(sid) = session_id {
        obj.set("sessionId", JsonValue::from(sid));
    }
    obj.to_json_string()
}

/// Formats an asynchronous CDP event notification (no `id`).
pub fn format_event(method: &str, params: &JsonValue, session_id: Option<&str>) -> String {
    let mut obj = JsonValue::obj([
        ("method", JsonValue::from(method)),
        ("params", params.clone()),
    ]);
    if let Some(sid) = session_id {
        obj.set("sessionId", JsonValue::from(sid));
    }
    obj.to_json_string()
}

/// Returns a minimal valid CDP protocol descriptor JSON for `GET /json/protocol`.
pub fn protocol_descriptor_json() -> JsonValue {
    let domain = |name: &str, commands: &[&str], events: &[&str]| {
        let cmd_list: Vec<JsonValue> = commands
            .iter()
            .map(|c| JsonValue::obj([("name", JsonValue::from(*c))]))
            .collect();
        let mut obj = JsonValue::obj([
            ("domain", JsonValue::from(name)),
            ("commands", JsonValue::Array(cmd_list)),
        ]);
        if !events.is_empty() {
            let ev_list: Vec<JsonValue> = events
                .iter()
                .map(|e| JsonValue::obj([("name", JsonValue::from(*e))]))
                .collect();
            obj.set("events", JsonValue::Array(ev_list));
        }
        obj
    };

    JsonValue::obj([
        (
            "version",
            JsonValue::obj([
                ("major", JsonValue::from("1")),
                ("minor", JsonValue::from("3")),
            ]),
        ),
        (
            "domains",
            JsonValue::Array(vec![
                domain("Browser", &["getVersion", "close", "setDownloadBehavior"], &[]),
                domain(
                    "Target",
                    &[
                        "getTargets",
                        "getTargetInfo",
                        "getBrowserContexts",
                        "setDiscoverTargets",
                        "setAutoAttach",
                        "activateTarget",
                        "createTarget",
                        "closeTarget",
                        "attachToTarget",
                        "detachFromTarget",
                    ],
                    &[
                        "targetCreated",
                        "targetInfoChanged",
                        "targetDestroyed",
                        "attachedToTarget",
                        "detachedFromTarget",
                    ],
                ),
                domain(
                    "Page",
                    &[
                        "enable",
                        "disable",
                        "navigate",
                        "setDocumentContent",
                        "reload",
                        "captureScreenshot",
                        "printToPDF",
                        "getFrameTree",
                        "getNavigationHistory",
                        "navigateToHistoryEntry",
                        "handleJavaScriptDialog",
                        "addScriptToEvaluateOnNewDocument",
                        "removeScriptToEvaluateOnNewDocument",
                        "setLifecycleEventsEnabled",
                        "createIsolatedWorld",
                        "bringToFront",
                    ],
                    &[
                        "frameNavigated",
                        "domContentEventFired",
                        "loadEventFired",
                        "lifecycleEvent",
                        "javascriptDialogOpening",
                        "javascriptDialogClosed",
                    ],
                ),
                domain(
                    "Runtime",
                    &[
                        "enable",
                        "disable",
                        "evaluate",
                        "callFunctionOn",
                        "releaseObject",
                        "releaseObjectGroup",
                        "addBinding",
                    ],
                    &[
                        "executionContextCreated",
                        "executionContextDestroyed",
                        "consoleAPICalled",
                        "exceptionThrown",
                    ],
                ),
                domain(
                    "DOM",
                    &[
                        "enable",
                        "disable",
                        "getDocument",
                        "describeNode",
                        "focus",
                        "setFileInputFiles",
                        "querySelector",
                        "querySelectorAll",
                        "getOuterHTML",
                        "getBoxModel",
                        "resolveNode",
                        "requestNode",
                    ],
                    &[],
                ),
                domain(
                    "Input",
                    &["dispatchMouseEvent", "dispatchKeyEvent", "insertText"],
                    &[],
                ),
                domain(
                    "Emulation",
                    &[
                        "setDeviceMetricsOverride",
                        "clearDeviceMetricsOverride",
                        "setUserAgentOverride",
                        "setEmulatedMedia",
                        "setScriptExecutionDisabled",
                        "setTimezoneOverride",
                        "setLocaleOverride",
                        "setGeolocationOverride",
                        "clearGeolocationOverride",
                    ],
                    &[],
                ),
                domain(
                    "Fetch",
                    &[
                        "enable",
                        "disable",
                        "continueRequest",
                        "fulfillRequest",
                        "failRequest",
                    ],
                    &["requestPaused"],
                ),
                domain(
                    "Network",
                    &[
                        "enable",
                        "disable",
                        "getCookies",
                        "setCookie",
                        "setCookies",
                        "deleteCookies",
                        "clearBrowserCookies",
                        "setExtraHTTPHeaders",
                        "setUserAgentOverride",
                        "getResponseBody",
                        "setCacheDisabled",
                        "clearBrowserCache",
                    ],
                    &[
                        "requestWillBeSent",
                        "responseReceived",
                        "loadingFinished",
                        "loadingFailed",
                    ],
                ),
            ]),
        ),
    ])
}

/// Recorded command invocation captured by [`MockBackend`].
#[derive(Debug, Clone, PartialEq)]
pub struct RecordedCommand {
    pub target_id: Option<String>,
    pub method: String,
    pub params: JsonValue,
}

#[derive(Debug)]
struct MockState {
    version: BrowserVersion,
    targets: Vec<TargetInfo>,
    commands: Vec<RecordedCommand>,
    active_target: Option<String>,
    browser_closed: bool,
}

/// Built-in in-memory [`CdpBackend`] implementation for end-to-end tests and
/// live Node.js / Playwright transport verification.
#[derive(Debug)]
pub struct MockBackend {
    state: Mutex<MockState>,
}

impl Default for MockBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl MockBackend {
    /// Creates a mock backend pre-populated with a single `"page"` target (`"page-1"`).
    pub fn new() -> Self {
        Self::with_targets(vec![TargetInfo::page(
            "page-1",
            "Blank Page",
            "about:blank",
        )])
    }

    /// Creates a mock backend with the exact initial target list.
    pub fn with_targets(targets: Vec<TargetInfo>) -> Self {
        Self {
            state: Mutex::new(MockState {
                version: BrowserVersion::default(),
                targets,
                commands: Vec::new(),
                active_target: None,
                browser_closed: false,
            }),
        }
    }

    /// Overrides the reported [`BrowserVersion`].
    pub fn set_version(&self, version: BrowserVersion) {
        if let Ok(mut guard) = self.state.lock() {
            guard.version = version;
        }
    }

    /// Adds a target directly to the mock backend (including internal targets for testing).
    pub fn add_target(&self, target: TargetInfo) {
        if let Ok(mut guard) = self.state.lock() {
            guard.targets.push(target);
        }
    }

    /// Returns a snapshot of all commands dispatched to `dispatch_command`.
    pub fn recorded_commands(&self) -> Vec<RecordedCommand> {
        self.state
            .lock()
            .map(|g| g.commands.clone())
            .unwrap_or_default()
    }

    /// Returns the most recently activated target id (via `Target.activateTarget`).
    pub fn active_target(&self) -> Option<String> {
        self.state
            .lock()
            .ok()
            .and_then(|g| g.active_target.clone())
    }

    /// Returns `true` if `Browser.close` has been invoked.
    pub fn browser_closed(&self) -> bool {
        self.state
            .lock()
            .map(|g| g.browser_closed)
            .unwrap_or(false)
    }
}

impl CdpBackend for MockBackend {
    fn browser_version(&self) -> BrowserVersion {
        self.state
            .lock()
            .map(|g| g.version.clone())
            .unwrap_or_default()
    }

    fn list_targets(&self) -> Vec<TargetInfo> {
        self.state
            .lock()
            .map(|g| g.targets.clone())
            .unwrap_or_default()
    }

    fn create_target(&self, url: &str) -> Result<TargetInfo, CdpError> {
        let mut guard = self
            .state
            .lock()
            .map_err(|_| CdpError::internal_error("mock backend lock poisoned"))?;
        let mut id = random_target_id()?;
        while guard.targets.iter().any(|t| t.target_id == id) {
            id = random_target_id()?;
        }
        let target = TargetInfo::page(id, "", url);
        guard.targets.push(target.clone());
        Ok(target)
    }

    fn close_target(&self, target_id: &str) -> Result<bool, CdpError> {
        let mut guard = self
            .state
            .lock()
            .map_err(|_| CdpError::internal_error("mock backend lock poisoned"))?;
        let before = guard.targets.len();
        guard.targets.retain(|t| t.target_id != target_id);
        Ok(guard.targets.len() != before)
    }

    fn activate_target(&self, target_id: &str) -> Result<(), CdpError> {
        let mut guard = self
            .state
            .lock()
            .map_err(|_| CdpError::internal_error("mock backend lock poisoned"))?;
        guard.active_target = Some(target_id.to_owned());
        Ok(())
    }

    fn dispatch_command(
        &self,
        target_id: Option<&str>,
        method: &str,
        params: &JsonValue,
    ) -> Result<JsonValue, CdpError> {
        let mut guard = self
            .state
            .lock()
            .map_err(|_| CdpError::internal_error("mock backend lock poisoned"))?;
        guard.commands.push(RecordedCommand {
            target_id: target_id.map(str::to_owned),
            method: method.to_owned(),
            params: params.clone(),
        });

        match method {
            "Page.enable" | "Page.reload" | "Runtime.enable"
            | "Emulation.setDeviceMetricsOverride" => Ok(JsonValue::empty_object()),
            "Page.navigate" => {
                let url = params
                    .get("url")
                    .and_then(JsonValue::as_str)
                    .ok_or_else(|| CdpError::invalid_params("missing 'url' parameter"))?;
                if let Some(tid) = target_id
                    && let Some(target) = guard.targets.iter_mut().find(|t| t.target_id == tid)
                {
                    target.url = url.to_owned();
                }
                Ok(JsonValue::obj([
                    ("frameId", JsonValue::from(target_id.unwrap_or("main"))),
                    ("loaderId", JsonValue::from("mock-loader-1")),
                ]))
            }
            "Runtime.evaluate" => {
                let expr = params
                    .get("expression")
                    .and_then(JsonValue::as_str)
                    .ok_or_else(|| CdpError::invalid_params("missing 'expression' parameter"))?;
                let current_url = target_id
                    .and_then(|tid| guard.targets.iter().find(|t| t.target_id == tid))
                    .map(|t| t.url.clone())
                    .unwrap_or_default();
                let value = match expr {
                    "location.href" => JsonValue::from(current_url),
                    "1 + 1" => JsonValue::from(2_i64),
                    _ => JsonValue::from(format!("eval:{expr}")),
                };
                Ok(JsonValue::obj([(
                    "result",
                    JsonValue::obj([
                        (
                            "type",
                            JsonValue::from(match &value {
                                JsonValue::Number(_) => "number",
                                _ => "string",
                            }),
                        ),
                        ("value", value),
                    ]),
                )]))
            }
            "SystemInfo.getProcessInfo" => Ok(JsonValue::obj([(
                "processInfo",
                JsonValue::Array(vec![JsonValue::obj([
                    ("type", JsonValue::from("browser")),
                    ("id", JsonValue::from(1_i64)),
                    ("cpuTime", JsonValue::Number(0.0)),
                ])]),
            )])),
            _ => Err(CdpError::method_not_found(method)),
        }
    }

    fn on_browser_close(&self) {
        if let Ok(mut guard) = self.state.lock() {
            guard.browser_closed = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn internal_targets_are_filtered_out() {
        assert!(TargetInfo::page("1", "Example", "https://example.com").is_exposed());
        assert!(TargetInfo::page("2", "", "about:blank").is_exposed());
        assert!(!TargetInfo::internal_ui("ui-1", "Toolbar", "about:blank").is_exposed());
        assert!(!TargetInfo::page("ui-2", "Chrome", "feather://toolbar").is_exposed());

        let mut custom_ui = TargetInfo::page("ui-3", "Shell", "http://127.0.0.1/");
        custom_ui.internal = true;
        assert!(!custom_ui.is_exposed());
    }

    #[test]
    fn parse_and_format_json_rpc() {
        let req = parse_request(
            r#"{"id":42,"method":"Page.navigate","params":{"url":"https://example.com"},"sessionId":"sess-1"}"#,
        )
        .unwrap();
        assert_eq!(req.id.as_i64(), Some(42));
        assert_eq!(req.method, "Page.navigate");
        assert_eq!(req.session_id.as_deref(), Some("sess-1"));
        assert_eq!(
            req.params.get("url").and_then(JsonValue::as_str),
            Some("https://example.com")
        );

        let reply = format_response_ok(
            req.id,
            JsonValue::obj([("frameId", JsonValue::from("f1"))]),
            req.session_id.as_deref(),
        );
        let parsed = JsonValue::parse(&reply).unwrap();
        assert_eq!(parsed.get("id").and_then(JsonValue::as_i64), Some(42));
        assert_eq!(
            parsed.get("sessionId").and_then(JsonValue::as_str),
            Some("sess-1")
        );
        assert_eq!(
            parsed
                .get("result")
                .and_then(|r| r.get("frameId"))
                .and_then(JsonValue::as_str),
            Some("f1")
        );

        let err = parse_request("{bad json").unwrap_err();
        assert_eq!(err.error.code, error_code::PARSE_ERROR);
    }

    #[test]
    fn random_target_and_session_ids_are_32_upper_hex_and_unique() {
        let t1 = random_target_id().unwrap();
        let t2 = random_target_id().unwrap();
        let s1 = random_session_id().unwrap();
        let s2 = random_session_id().unwrap();

        for id in [&t1, &t2, &s1, &s2] {
            assert_eq!(id.len(), 32, "expected 32 hex chars, got {id:?}");
            assert!(
                id.bytes()
                    .all(|b| b.is_ascii_digit() || (b'A'..=b'F').contains(&b)),
                "expected uppercase hex, got {id:?}"
            );
        }
        assert_ne!(t1, t2);
        assert_ne!(s1, s2);
    }
}
