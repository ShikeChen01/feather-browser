//! Live Chrome DevTools Protocol (CDP) backend driving the real Feather engine.
//!
//! Because [`feather_gfx`] (`Surface`, `FontLibrary`, `Image`) is single-threaded
//! and binds COM resources to its owning thread, [`ViewerCdpBackend`] runs a
//! dedicated engine worker thread that exclusively owns all [`BrowserSession`],
//! [`Page`], [`RenderCache`], and [`Rendered`] tab state. Multi-threaded CDP
//! HTTP/WebSocket handlers in [`feather_cdp`] forward commands to the worker
//! over a channel and wait synchronously for the JSON-RPC response.

use std::collections::{HashMap, VecDeque};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use feather_cdp::{
    BrowserVersion, CdpBackend, CdpError, CdpServer, CdpServerConfig, EventSink, JsonValue,
    ServerHandle, TargetInfo,
};
use feather_dom::{Document, Namespace, NodeId, NodeKind, QuirksMode};
use feather_fetch::{CdpCookieParams, Cookie, DomainBlocklist, Fetcher, SameSite, Transport};
use feather_net::{CancelToken, Client, Redirects};
use feather_url::Url;

use crate::interact::{
    Action, Interaction, Key, Modifiers, Outcome, Pointer, PointerKind, fragment_scroll_target,
    hit_at, key, scroll_key_target,
};
use crate::{
    BrowserSession, MAX_HISTORY, Page, PageScript, RenderCache, RenderOptions, Rendered,
    descendants, title,
};

const DEFAULT_USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/134.0.0.0 Safari/537.36 Feather/0.1";
const ABOUT_BLANK_DATA_URL: &str =
    "data:text/html;charset=utf-8,<!doctype html><html><head></head><body></body></html>";

/// Maximum concurrent page targets (tabs) allowed in a CDP session.
const MAX_CDP_TABS: usize = 64;

/// Maximum number of `Page.addScriptToEvaluateOnNewDocument` scripts per tab.
const MAX_NEW_DOC_SCRIPTS: usize = 128;

/// Maximum DOM tree depth serialized by `DOM.getDocument`.
/// Each DOM level adds two JSON nesting levels (node object + `children` array),
/// keeping output strictly below `feather_cdp::MAX_JSON_DEPTH` (128).
const MAX_DOM_SERIALIZE_DEPTH: usize = 48;

/// Default browserContextId advertised on page targets (required by Playwright's
/// `CRBrowser._onAttachedToTarget` so it attaches to the default context).
const DEFAULT_BROWSER_CONTEXT_ID: &str = "00000000000000000000000000000001";

/// Maximum total DOM nodes serialized in a single `DOM.getDocument` response.
const MAX_DOM_SERIALIZE_NODES: usize = 10_000;

/// Maximum depth and nodes serialized by `Accessibility.getFullAXTree`.
const MAX_AX_DEPTH: usize = 48;
const MAX_AX_NODES: usize = 4_096;

/// Maximum depth and nodes serialized by `DOMSnapshot.captureSnapshot`.
const MAX_SNAPSHOT_DEPTH: usize = 48;
const MAX_SNAPSHOT_NODES: usize = 4_096;

/// Options for [`start_cdp_server_with_options`].
#[derive(Debug, Clone, Default)]
pub struct CdpViewerOptions {
    /// Loopback server configuration (port, `--remote-allow-origins`, limits).
    pub server: CdpServerConfig,
    /// Optional profile directory persisted across sessions (`cookies.bin`,
    /// `cache.bin`, `storage.bin`).
    pub profile_dir: Option<PathBuf>,
    /// Optional shared ad/tracker blocklist attached to every tab's session.
    pub blocklist: Option<Arc<DomainBlocklist>>,
}

enum EngineRequest {
    ListTargets {
        reply: mpsc::SyncSender<Vec<TargetInfo>>,
    },
    CreateTarget {
        url: String,
        reply: mpsc::SyncSender<Result<TargetInfo, CdpError>>,
    },
    CloseTarget {
        target_id: String,
        reply: mpsc::SyncSender<Result<bool, CdpError>>,
    },
    ActivateTarget {
        target_id: String,
        reply: mpsc::SyncSender<Result<(), CdpError>>,
    },
    ActiveTarget {
        reply: mpsc::SyncSender<Option<String>>,
    },
    DispatchCommand {
        target_id: Option<String>,
        method: String,
        params: JsonValue,
        reply: mpsc::SyncSender<Result<JsonValue, CdpError>>,
    },
    Shutdown,
}

/// Thread-safe [`feather_cdp::CdpBackend`] backed by a dedicated single-threaded
/// Feather engine worker thread.
pub struct ViewerCdpBackend {
    tx: Mutex<Option<mpsc::Sender<EngineRequest>>>,
    closed: AtomicBool,
    fetch_hubs: Arc<Mutex<HashMap<String, Arc<crate::FetchInterceptHub>>>>,
}

impl ViewerCdpBackend {
    fn hub_for(&self, target_id: Option<&str>) -> Arc<crate::FetchInterceptHub> {
        let key = target_id.unwrap_or("__default__").to_owned();
        let mut map = self
            .fetch_hubs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Arc::clone(map.entry(key).or_default())
    }

    fn send(&self, req: EngineRequest) -> Result<(), CdpError> {
        let guard = self
            .tx
            .lock()
            .map_err(|_| CdpError::internal_error("viewer CDP backend lock poisoned"))?;
        let Some(tx) = guard.as_ref() else {
            return Err(CdpError::server_error("viewer CDP engine has shut down"));
        };
        tx.send(req)
            .map_err(|_| CdpError::server_error("viewer CDP engine worker exited"))
    }

    fn shutdown_worker(&self) {
        let hubs: Vec<Arc<crate::FetchInterceptHub>> = {
            let map = self
                .fetch_hubs
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            map.values().cloned().collect()
        };
        for hub in hubs {
            hub.disable();
        }
        if let Ok(mut guard) = self.tx.lock()
            && let Some(tx) = guard.take()
        {
            let _ = tx.send(EngineRequest::Shutdown);
        }
    }

    /// Returns `true` if a CDP client invoked `Browser.close`.
    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Acquire)
    }

    /// Returns the currently active (frontmost) target ID, if any.
    pub fn active_target(&self) -> Option<String> {
        let (reply, rx) = mpsc::sync_channel(1);
        if self.send(EngineRequest::ActiveTarget { reply }).is_err() {
            return None;
        }
        rx.recv().unwrap_or(None)
    }
}

impl CdpBackend for ViewerCdpBackend {
    fn browser_version(&self) -> BrowserVersion {
        BrowserVersion {
            protocol_version: "1.3".to_owned(),
            product: "Feather/0.1.0".to_owned(),
            revision: "@feather-viewer".to_owned(),
            user_agent: DEFAULT_USER_AGENT.to_owned(),
            js_version: "feather-js/0.1.0".to_owned(),
            webkit_version: "537.36 (@feather-engine)".to_owned(),
        }
    }

    fn list_targets(&self) -> Vec<TargetInfo> {
        let (reply, rx) = mpsc::sync_channel(1);
        if self.send(EngineRequest::ListTargets { reply }).is_err() {
            return Vec::new();
        }
        rx.recv().unwrap_or_default()
    }

    fn create_target(&self, url: &str) -> Result<TargetInfo, CdpError> {
        let (reply, rx) = mpsc::sync_channel(1);
        self.send(EngineRequest::CreateTarget {
            url: url.to_owned(),
            reply,
        })?;
        rx.recv()
            .map_err(|_| CdpError::internal_error("viewer CDP engine worker dropped reply"))?
    }

    fn close_target(&self, target_id: &str) -> Result<bool, CdpError> {
        let (reply, rx) = mpsc::sync_channel(1);
        self.send(EngineRequest::CloseTarget {
            target_id: target_id.to_owned(),
            reply,
        })?;
        rx.recv()
            .map_err(|_| CdpError::internal_error("viewer CDP engine worker dropped reply"))?
    }

    fn activate_target(&self, target_id: &str) -> Result<(), CdpError> {
        let (reply, rx) = mpsc::sync_channel(1);
        self.send(EngineRequest::ActivateTarget {
            target_id: target_id.to_owned(),
            reply,
        })?;
        rx.recv()
            .map_err(|_| CdpError::internal_error("viewer CDP engine worker dropped reply"))?
    }

    fn dispatch_command(
        &self,
        target_id: Option<&str>,
        method: &str,
        params: &JsonValue,
    ) -> Result<JsonValue, CdpError> {
        match method {
            "Fetch.enable" => {
                let patterns = crate::parse_fetch_patterns(params);
                self.hub_for(target_id).enable(patterns);
                return Ok(JsonValue::empty_object());
            }
            "Fetch.disable" => {
                self.hub_for(target_id).disable();
                return Ok(JsonValue::empty_object());
            }
            "Fetch.continueRequest" => {
                let (req_id, dec) = crate::parse_fetch_continue_decision(params)
                    .map_err(CdpError::invalid_params)?;
                self.hub_for(target_id)
                    .resolve(&req_id, dec)
                    .map_err(CdpError::invalid_params)?;
                return Ok(JsonValue::empty_object());
            }
            "Fetch.fulfillRequest" => {
                let (req_id, dec) = crate::parse_fetch_fulfill_decision(params)
                    .map_err(CdpError::invalid_params)?;
                self.hub_for(target_id)
                    .resolve(&req_id, dec)
                    .map_err(CdpError::invalid_params)?;
                return Ok(JsonValue::empty_object());
            }
            "Fetch.failRequest" => {
                let (req_id, dec) = crate::parse_fetch_fail_decision(params)
                    .map_err(CdpError::invalid_params)?;
                self.hub_for(target_id)
                    .resolve(&req_id, dec)
                    .map_err(CdpError::invalid_params)?;
                return Ok(JsonValue::empty_object());
            }
            _ => {}
        }
        let (reply, rx) = mpsc::sync_channel(1);
        self.send(EngineRequest::DispatchCommand {
            target_id: target_id.map(str::to_owned),
            method: method.to_owned(),
            params: params.clone(),
            reply,
        })?;
        rx.recv()
            .map_err(|_| CdpError::internal_error("viewer CDP engine worker dropped reply"))?
    }

    fn has_active_interception(&self) -> bool {
        let map = self
            .fetch_hubs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        map.values().any(|h| h.is_enabled())
    }

    fn on_browser_close(&self) {
        self.closed.store(true, Ordering::Release);
    }
}

/// Handle to a live CDP server driving a real Feather viewer engine thread.
///
/// Calling [`shutdown`](Self::shutdown) or dropping the handle stops accepting
/// new connections, closes active sockets, joins all CDP server threads, and
/// cleanly shuts down and joins the single-threaded engine worker (releasing
/// all Direct2D/COM resources before the worker thread exits).
pub struct CdpViewerHandle {
    server: Option<ServerHandle>,
    backend: Arc<ViewerCdpBackend>,
    worker: Option<JoinHandle<()>>,
    addr: SocketAddr,
    browser_id: String,
}

impl CdpViewerHandle {
    /// Bound loopback socket address (`127.0.0.1:<port>`).
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// Bound loopback TCP port.
    pub fn port(&self) -> u16 {
        self.addr.port()
    }

    /// HTTP discovery base URL (`http://127.0.0.1:<port>`).
    pub fn http_url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port())
    }

    /// Browser-level WebSocket debugger URL.
    pub fn ws_browser_url(&self) -> String {
        format!(
            "ws://127.0.0.1:{}/devtools/browser/{}",
            self.port(),
            self.browser_id
        )
    }

    /// Unique browser ID segment in `/devtools/browser/<browser_id>`.
    pub fn browser_id(&self) -> &str {
        &self.browser_id
    }

    /// Returns `true` if a CDP client sent `Browser.close`.
    pub fn is_closed(&self) -> bool {
        self.backend.is_closed()
    }

    /// Returns the currently active (frontmost) target ID, if any.
    pub fn active_target(&self) -> Option<String> {
        self.backend.active_target()
    }

    /// Shuts down the CDP server and joins all server and engine worker threads.
    pub fn shutdown(mut self) {
        self.shutdown_inner();
    }

    fn shutdown_inner(&mut self) {
        // 1. Stop CDP TCP accept/client threads first so no new requests arrive.
        if let Some(server) = self.server.take() {
            server.shutdown();
        }
        // 2. Shut down and join the single-threaded engine worker.
        self.backend.shutdown_worker();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

impl Drop for CdpViewerHandle {
    fn drop(&mut self) {
        self.shutdown_inner();
    }
}

/// Starts a live Chrome DevTools Protocol server on `127.0.0.1:<port>` (pass
/// `0` for an ephemeral OS port) driving a real Feather engine worker thread.
///
/// Opens an initial page target loaded at `initial_url` (or `"about:blank"`
/// when `None`) before returning so clients immediately discover a ready tab
/// on `/json/list`.
pub fn start_cdp_server(
    port: u16,
    initial_url: Option<&str>,
) -> Result<CdpViewerHandle, String> {
    start_cdp_server_with_options(
        CdpViewerOptions {
            server: CdpServerConfig::with_port(port),
            profile_dir: None,
            blocklist: None,
        },
        initial_url,
    )
}

/// Like [`start_cdp_server`], with explicit [`CdpViewerOptions`] (including
/// `--remote-allow-origins`, `--profile-dir`, and `--block-trackers`).
pub fn start_cdp_server_with_options(
    options: CdpViewerOptions,
    initial_url: Option<&str>,
) -> Result<CdpViewerHandle, String> {
    let event_sink = Arc::new(OnceLock::new());
    let worker_sink = Arc::clone(&event_sink);
    let (tx, rx) = mpsc::channel::<EngineRequest>();

    let profile_dir = options.profile_dir;
    let blocklist = options.blocklist;
    let server_config = options.server;
    let port = server_config.port;

    let fetch_hubs: Arc<Mutex<HashMap<String, Arc<crate::FetchInterceptHub>>>> =
        Arc::new(Mutex::new(HashMap::new()));
    let worker_hubs = Arc::clone(&fetch_hubs);

    let worker = thread::Builder::new()
        .name("feather-viewer-cdp-engine".to_owned())
        .spawn(move || run_engine_worker(rx, worker_sink, profile_dir, blocklist, worker_hubs))
        .map_err(|e| format!("failed to spawn viewer CDP engine worker: {e}"))?;

    let backend = Arc::new(ViewerCdpBackend {
        tx: Mutex::new(Some(tx)),
        closed: AtomicBool::new(false),
        fetch_hubs,
    });

    // Create and load the initial page target before accepting TCP clients.
    let start_url = initial_url.unwrap_or("about:blank");
    if let Err(err) = backend.create_target(start_url) {
        backend.shutdown_worker();
        let _ = worker.join();
        return Err(format!("failed to open initial CDP target '{start_url}': {err}"));
    }

    let backend_dyn: Arc<dyn CdpBackend> = backend.clone();
    let server = match CdpServer::start(backend_dyn, server_config) {
        Ok(server) => server,
        Err(err) => {
            backend.shutdown_worker();
            let _ = worker.join();
            return Err(format!("failed to start CDP server on 127.0.0.1:{port}: {err}"));
        }
    };

    let _ = event_sink.set(server.event_sink());
    let addr = server.addr();
    let browser_id = server.browser_id().to_owned();

    Ok(CdpViewerHandle {
        server: Some(server),
        backend,
        worker: Some(worker),
        addr,
        browser_id,
    })
}

// =========================================================================
// Single-Threaded Engine Worker (owns all !Send feather_gfx state)
// =========================================================================

struct HistoryEntry {
    id: u64,
    url: String,
    title: String,
}

#[derive(Clone, Copy)]
enum InstallHistory {
    Push,
    Reload,
    GoTo(usize),
}

struct TabState {
    id: String,
    url: String,
    title: String,
    session: BrowserSession,
    page: Option<Page>,
    node_map: HashMap<u32, NodeId>,
    cache: RenderCache,
    rendered: Option<Rendered>,
    options: RenderOptions,
    page_events_enabled: bool,
    lifecycle_events_enabled: bool,
    runtime_events_enabled: bool,
    network_events_enabled: bool,
    execution_context_id: i64,
    next_request_id: u64,
    next_exception_id: u64,
    response_bodies: VecDeque<(u64, String, bool)>,
    response_body_bytes: usize,
    event_sink: Arc<OnceLock<EventSink>>,
    started_at: Instant,
    scripts_on_new_document: Vec<(String, String)>,
    next_new_doc_script_id: u64,
    scroll: (f32, f32),
    container_scrolls: HashMap<NodeId, (f32, f32)>,
    history: Vec<HistoryEntry>,
    history_index: Option<usize>,
    next_history_id: u64,
    loader_seq: u64,
    /// Hover, press, focus and form state driven by `Input.*` events.
    interaction: Interaction,
    script_execution_disabled: bool,
    saved_scripting: Option<crate::Scripting>,
}

impl TabState {
    fn new(
        id: String,
        session: BrowserSession,
        event_sink: Arc<OnceLock<EventSink>>,
        started_at: Instant,
    ) -> Self {
        Self {
            id,
            url: "about:blank".to_owned(),
            title: String::new(),
            session,
            page: None,
            node_map: HashMap::new(),
            cache: RenderCache::new(),
            rendered: None,
            options: RenderOptions::default(),
            page_events_enabled: false,
            lifecycle_events_enabled: false,
            runtime_events_enabled: false,
            network_events_enabled: false,
            execution_context_id: 1,
            next_request_id: 1,
            next_exception_id: 1,
            response_bodies: VecDeque::new(),
            response_body_bytes: 0,
            event_sink,
            started_at,
            scripts_on_new_document: Vec::new(),
            next_new_doc_script_id: 1,
            scroll: (0.0, 0.0),
            container_scrolls: HashMap::new(),
            history: Vec::new(),
            history_index: None,
            next_history_id: 1,
            loader_seq: 0,
            interaction: Interaction::new(),
            script_execution_disabled: false,
            saved_scripting: None,
        }
    }

    fn target_info(&self) -> TargetInfo {
        let mut info = TargetInfo::page(self.id.clone(), self.title.clone(), self.url.clone());
        info.browser_context_id = Some(DEFAULT_BROWSER_CONTEXT_ID.to_owned());
        info
    }

    fn security_origin(&self) -> String {
        if self.url.eq_ignore_ascii_case("about:blank") {
            return "null".to_owned();
        }
        Url::parse(&self.url, None)
            .map(|u| u.origin())
            .unwrap_or_else(|_| "null".to_owned())
    }

    fn mime_type(&self) -> &'static str {
        match self.page.as_ref().map(|p| p.syntax) {
            Some(crate::Syntax::Xml) => "application/xhtml+xml",
            _ => "text/html",
        }
    }

    fn execution_context_params(&self) -> JsonValue {
        self.execution_context_params_for(self.execution_context_id, "", true, &self.id)
    }

    fn execution_context_params_for(
        &self,
        ctx_id: i64,
        world_name: &str,
        is_default: bool,
        frame_id: &str,
    ) -> JsonValue {
        let origin = self.security_origin();
        let unique_id = format!("{}.{ctx_id}", self.id);
        let ctx_type = if is_default { "default" } else { "isolated" };
        JsonValue::obj([(
            "context",
            JsonValue::obj([
                ("id", JsonValue::from(ctx_id)),
                ("origin", JsonValue::from(origin)),
                ("name", JsonValue::from(world_name)),
                ("uniqueId", JsonValue::from(unique_id)),
                (
                    "auxData",
                    JsonValue::obj([
                        ("isDefault", JsonValue::Bool(is_default)),
                        ("type", JsonValue::from(ctx_type)),
                        ("frameId", JsonValue::from(frame_id)),
                    ]),
                ),
            ]),
        )])
    }

    fn store_response_body(&mut self, id: u64, body: String, is_base64: bool) {
        let len = body.len();
        if len > crate::MAX_RESPONSE_BODY_ENTRY_BYTES || len > crate::MAX_RESPONSE_BODY_TOTAL_BYTES
        {
            return;
        }
        while self.response_body_bytes.saturating_add(len) > crate::MAX_RESPONSE_BODY_TOTAL_BYTES {
            let Some((_, old, _)) = self.response_bodies.pop_front() else {
                self.response_body_bytes = 0;
                break;
            };
            self.response_body_bytes = self.response_body_bytes.saturating_sub(old.len());
        }
        self.response_body_bytes = self.response_body_bytes.saturating_add(len);
        self.response_bodies.push_back((id, body, is_base64));
    }

    fn emit_script_events(&mut self) {
        let Some(page) = self.page.as_mut() else {
            return;
        };
        let Some(script) = page.script.as_mut() else {
            return;
        };
        let console = script.take_console();
        let exceptions = script.take_exceptions();
        let dialogs = script.take_dialogs();
        let Some(sink) = self.event_sink.get() else {
            return;
        };
        let ts_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0.0, |d| d.as_secs_f64() * 1000.0);
        if self.runtime_events_enabled {
            for msg in console {
                sink.emit_event(
                    Some(&self.id),
                    "Runtime.consoleAPICalled",
                    JsonValue::obj([
                        ("type", JsonValue::from(msg.level.as_str())),
                        (
                            "args",
                            JsonValue::Array(vec![JsonValue::obj([
                                ("type", JsonValue::from("string")),
                                ("value", JsonValue::from(msg.text.as_str())),
                            ])]),
                        ),
                        (
                            "executionContextId",
                            JsonValue::from(self.execution_context_id),
                        ),
                        ("timestamp", JsonValue::from(ts_ms)),
                    ]),
                );
            }
            for exc in exceptions {
                let exc_id = self.next_exception_id;
                self.next_exception_id = self.next_exception_id.saturating_add(1);
                let exc_url = if exc.url.is_empty() {
                    self.url.as_str()
                } else {
                    exc.url.as_str()
                };
                let exc_obj = if exc.name.is_empty() {
                    JsonValue::obj([
                        ("type", JsonValue::from("string")),
                        ("value", JsonValue::from(exc.message.as_str())),
                        ("description", JsonValue::from(exc.message.as_str())),
                    ])
                } else {
                    let desc = if exc.message.is_empty() {
                        exc.name.clone()
                    } else {
                        format!("{}: {}", exc.name, exc.message)
                    };
                    JsonValue::obj([
                        ("type", JsonValue::from("object")),
                        ("subtype", JsonValue::from("error")),
                        ("className", JsonValue::from(exc.name.as_str())),
                        ("description", JsonValue::from(desc)),
                    ])
                };
                sink.emit_event(
                    Some(&self.id),
                    "Runtime.exceptionThrown",
                    JsonValue::obj([
                        ("timestamp", JsonValue::from(ts_ms)),
                        (
                            "exceptionDetails",
                            JsonValue::obj([
                                ("exceptionId", JsonValue::from(exc_id)),
                                ("text", JsonValue::from(exc.text.as_str())),
                                ("lineNumber", JsonValue::from(u64::from(exc.line))),
                                ("columnNumber", JsonValue::from(u64::from(exc.column))),
                                ("url", JsonValue::from(exc_url)),
                                (
                                    "executionContextId",
                                    JsonValue::from(self.execution_context_id),
                                ),
                                ("exception", exc_obj),
                            ]),
                        ),
                    ]),
                );
            }
        }
        if self.page_events_enabled {
            for dlg in dialogs {
                sink.emit_event(
                    Some(&self.id),
                    "Page.javascriptDialogOpening",
                    JsonValue::obj([
                        ("url", JsonValue::from(self.url.as_str())),
                        ("message", JsonValue::from(dlg.message.as_str())),
                        ("type", JsonValue::from(dlg.kind.as_str())),
                        ("hasBrowserHandler", JsonValue::Bool(true)),
                        (
                            "defaultPrompt",
                            JsonValue::from(dlg.default_value.as_deref().unwrap_or("")),
                        ),
                    ]),
                );
                sink.emit_event(
                    Some(&self.id),
                    "Page.javascriptDialogClosed",
                    JsonValue::obj([
                        ("result", JsonValue::Bool(dlg.accepted)),
                        (
                            "userInput",
                            JsonValue::from(dlg.response.as_deref().unwrap_or("")),
                        ),
                    ]),
                );
            }
        }
    }

    fn load_and_render(&mut self, raw_url: &str, is_reload: bool) -> Result<(), CdpError> {
        let trimmed = raw_url.trim();
        let is_blank = trimmed.is_empty() || trimmed.eq_ignore_ascii_case("about:blank");
        let req_id = self.next_request_id;
        self.next_request_id = self.next_request_id.saturating_add(1);
        let loader_id = format!("loader-{}", self.loader_seq.saturating_add(1));

        if !is_blank && self.network_events_enabled
            && let Some(sink) = self.event_sink.get()
        {
            let ts = self.started_at.elapsed().as_secs_f64();
            let wall = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0.0, |d| d.as_secs_f64());
            sink.emit_event(
                Some(&self.id),
                "Network.requestWillBeSent",
                JsonValue::obj([
                    ("requestId", JsonValue::from(req_id.to_string())),
                    ("loaderId", JsonValue::from(loader_id.as_str())),
                    ("documentURL", JsonValue::from(trimmed)),
                    (
                        "request",
                        JsonValue::obj([
                            ("url", JsonValue::from(trimmed)),
                            ("method", JsonValue::from("GET")),
                            ("headers", JsonValue::empty_object()),
                            ("initialPriority", JsonValue::from("VeryHigh")),
                            (
                                "referrerPolicy",
                                JsonValue::from("strict-origin-when-cross-origin"),
                            ),
                        ]),
                    ),
                    ("timestamp", JsonValue::from(ts)),
                    ("wallTime", JsonValue::from(wall)),
                    (
                        "initiator",
                        JsonValue::obj([("type", JsonValue::from("other"))]),
                    ),
                    ("type", JsonValue::from("Document")),
                ]),
            );
        }

        let page_res = if is_blank {
            self.session
                .load(ABOUT_BLANK_DATA_URL)
                .map(|mut blank| {
                    if let Ok(about_url) = Url::parse("about:blank", None) {
                        blank.url = about_url.clone();
                        blank.base = about_url;
                    }
                    blank
                })
                .map_err(|e| CdpError::internal_error(format!("about:blank load failed: {e}")))
        } else if is_reload {
            match self.session.reload() {
                Some(res) => {
                    res.map_err(|e| CdpError::server_error(format!("reload failed: {e}")))
                }
                None => self
                    .session
                    .navigate(trimmed)
                    .map_err(|e| CdpError::server_error(format!("navigation failed: {e}"))),
            }
        } else {
            self.session
                .navigate(trimmed)
                .map_err(|e| CdpError::server_error(format!("navigation failed: {e}")))
        };

        let page = match page_res {
            Ok(p) => p,
            Err(err) => {
                if !is_blank && self.network_events_enabled
                    && let Some(sink) = self.event_sink.get()
                {
                    let ts = self.started_at.elapsed().as_secs_f64();
                    sink.emit_event(
                        Some(&self.id),
                        "Network.loadingFailed",
                        JsonValue::obj([
                            ("requestId", JsonValue::from(req_id.to_string())),
                            ("timestamp", JsonValue::from(ts)),
                            ("type", JsonValue::from("Document")),
                            ("errorText", JsonValue::from(err.message.as_str())),
                            ("canceled", JsonValue::Bool(false)),
                        ]),
                    );
                }
                return Err(err);
            }
        };

        if !is_blank {
            let body_html = page.document.outer_html(page.document.root());
            let body_len = body_html.len();
            let final_url = page.url.href().to_owned();
            let mime = match page.syntax {
                crate::Syntax::Xml => "application/xhtml+xml",
                crate::Syntax::Html => "text/html",
            };
            self.store_response_body(req_id, body_html, false);
            if self.network_events_enabled
                && let Some(sink) = self.event_sink.get()
            {
                let ts = self.started_at.elapsed().as_secs_f64();
                sink.emit_event(
                    Some(&self.id),
                    "Network.responseReceived",
                    JsonValue::obj([
                        ("requestId", JsonValue::from(req_id.to_string())),
                        ("loaderId", JsonValue::from(loader_id.as_str())),
                        ("timestamp", JsonValue::from(ts)),
                        ("type", JsonValue::from("Document")),
                        (
                            "response",
                            JsonValue::obj([
                                ("url", JsonValue::from(final_url.as_str())),
                                ("status", JsonValue::from(200_u64)),
                                ("statusText", JsonValue::from("OK")),
                                ("headers", JsonValue::empty_object()),
                                ("mimeType", JsonValue::from(mime)),
                                ("encodedDataLength", JsonValue::from(body_len as u64)),
                            ]),
                        ),
                        ("frameId", JsonValue::from(self.id.as_str())),
                    ]),
                );
                sink.emit_event(
                    Some(&self.id),
                    "Network.loadingFinished",
                    JsonValue::obj([
                        ("requestId", JsonValue::from(req_id.to_string())),
                        ("timestamp", JsonValue::from(ts)),
                        ("encodedDataLength", JsonValue::from(body_len as u64)),
                    ]),
                );
            }
        }

        let mode = if is_reload {
            InstallHistory::Reload
        } else {
            InstallHistory::Push
        };
        self.install(page, is_blank, mode)
    }

    fn navigate_to_history_index(&mut self, target: usize) -> Result<bool, CdpError> {
        let Some(entry_url) = self.history.get(target).map(|e| e.url.clone()) else {
            return Ok(false);
        };
        if self.history_index == Some(target) {
            return Ok(false);
        }
        let is_blank =
            entry_url.trim().is_empty() || entry_url.trim().eq_ignore_ascii_case("about:blank");
        let page = if is_blank {
            let mut blank = self
                .session
                .load(ABOUT_BLANK_DATA_URL)
                .map_err(|e| CdpError::internal_error(format!("about:blank load failed: {e}")))?;
            if let Ok(about_url) = Url::parse("about:blank", None) {
                blank.url = about_url.clone();
                blank.base = about_url;
            }
            blank
        } else {
            self.session
                .load(&entry_url)
                .map_err(|e| CdpError::server_error(format!("history navigation failed: {e}")))?
        };
        self.install(page, is_blank, InstallHistory::GoTo(target))?;
        Ok(true)
    }

    fn navigate_history_delta(&mut self, delta: i32) -> Result<bool, CdpError> {
        let Some(current) = self.history_index else {
            return Ok(false);
        };
        if delta == 0 {
            let current_url = self.url.clone();
            self.load_and_render(&current_url, true)?;
            return Ok(true);
        }
        let target_isize = (current as isize).saturating_add(delta as isize);
        let Ok(target) = usize::try_from(target_isize) else {
            return Ok(false);
        };
        if target >= self.history.len() {
            return Ok(false);
        }
        self.navigate_to_history_index(target)
    }

    /// Sends a form and shows the page that answers.
    fn submit_and_render(
        &mut self,
        submission: &feather_forms::FormSubmission,
    ) -> Result<(), CdpError> {
        let page = self
            .session
            .submit(submission)
            .map_err(|e| CdpError::server_error(format!("form submission failed: {e}")))?;
        self.install(page, false, InstallHistory::Push)
    }

    /// Draws a page just loaded and makes it the tab's page.
    fn install(
        &mut self,
        mut page: Page,
        is_blank: bool,
        history_mode: InstallHistory,
    ) -> Result<(), CdpError> {
        // Run any non-empty `Page.addScriptToEvaluateOnNewDocument` scripts before painting.
        let has_non_empty_script = self
            .scripts_on_new_document
            .iter()
            .any(|(_, s)| !s.trim().is_empty());
        if has_non_empty_script && page.syntax == crate::Syntax::Html {
            if page.script.is_none()
                && let Some(scripting) = self.session.scripting.as_ref()
            {
                page.script = self
                    .session
                    .attach_script(&page.url, scripting, feather_forms::FormState::new());
            }
            if let Some(script) = page.script.as_mut() {
                for (_, source) in &self.scripts_on_new_document {
                    if !source.trim().is_empty() {
                        let _ = script.evaluate(&mut page.document, source);
                    }
                }
                script.run_due(&mut page.document, false);
            }
            self.session.refresh_sheets(&mut page);
        }

        let mut cache = RenderCache::new();
        let interaction = Interaction::for_page(&page);
        let rendered = self
            .session
            .render_interactive(&page, &self.options, &mut cache, &interaction, None)
            .map_err(|e| CdpError::internal_error(format!("render failed: {e}")))?;
        if let Some(script) = page.script.as_mut() {
            script.sync_rendered(&page.document, &rendered);
            script.mark_drawn(&page.document);
        }

        let final_url = if is_blank {
            "about:blank".to_owned()
        } else {
            page.url.href().to_owned()
        };
        let page_title = title(&page.document).unwrap_or_default();
        let node_map = build_node_map(&page.document);

        match history_mode {
            InstallHistory::Push => {
                if let Some(idx) = self.history_index {
                    self.history.truncate(idx + 1);
                }
                if self.history.len() >= MAX_HISTORY {
                    self.history.remove(0);
                }
                let entry_id = self.next_history_id;
                self.next_history_id = self.next_history_id.saturating_add(1);
                self.history.push(HistoryEntry {
                    id: entry_id,
                    url: final_url.clone(),
                    title: page_title.clone(),
                });
                self.history_index = Some(self.history.len() - 1);
            }
            InstallHistory::GoTo(idx) => {
                self.history_index = Some(idx);
                if let Some(entry) = self.history.get_mut(idx) {
                    entry.url = final_url.clone();
                    entry.title = page_title.clone();
                }
            }
            InstallHistory::Reload => {
                if let Some(idx) = self.history_index
                    && let Some(entry) = self.history.get_mut(idx)
                {
                    entry.url = final_url.clone();
                    entry.title = page_title.clone();
                }
            }
        }
        if let Some(script) = page.script.as_mut() {
            script.set_history_length(self.history.len());
            script.set_viewport((self.options.width, self.options.height));
        }

        let initial_fragment = if is_blank {
            String::new()
        } else {
            page.url.hash().to_owned()
        };

        // Preserve `page` cleanly now that everything succeeded.
        if is_blank && let Ok(about_url) = Url::parse("about:blank", None) {
            page.url = about_url;
        }
        self.url = final_url;
        self.title = page_title;
        self.node_map = node_map;
        self.cache = cache;
        self.rendered = Some(rendered);
        self.page = Some(page);
        self.scroll = (0.0, 0.0);
        self.container_scrolls.clear();
        self.interaction = interaction;
        self.loader_seq = self.loader_seq.saturating_add(1);

        let mut scrolled = self.sync_script_scrolls();
        if !scrolled
            && !initial_fragment.is_empty()
            && let (Some(page), Some(rendered)) = (self.page.as_ref(), self.rendered.as_ref())
            && let Some(pos) =
                fragment_scroll_target(&page.document, &rendered.layout, &initial_fragment)
        {
            self.scroll = pos;
            self.clamp_scrolls();
            if self.scroll != (0.0, 0.0) {
                if let Some(page) = self.page.as_mut()
                    && let Some(script) = page.script.as_mut()
                {
                    script.set_scroll_silent(
                        None,
                        (f64::from(self.scroll.0), f64::from(self.scroll.1)),
                    );
                }
                scrolled = true;
            }
        }
        if scrolled {
            self.repaint()?;
        }
        self.emit_script_events();
        Ok(())
    }

    fn container_scroll_pairs(&self) -> Vec<(NodeId, (f32, f32))> {
        self.container_scrolls
            .iter()
            .map(|(&node, &offset)| (node, offset))
            .collect()
    }

    fn clamp_scrolls(&mut self) {
        let Some(rendered) = self.rendered.as_ref() else {
            return;
        };
        let (page_w, page_h) = rendered.layout.size();
        let max_x = (page_w - self.options.width as f32).max(0.0);
        let max_y = (page_h - self.options.height as f32).max(0.0);
        self.scroll.0 = self.scroll.0.clamp(0.0, max_x);
        self.scroll.1 = self.scroll.1.clamp(0.0, max_y);

        let containers = rendered.layout.scroll_containers();
        self.container_scrolls.retain(|node, offset| {
            let Some(c) = containers.iter().find(|c| c.node == *node) else {
                return false;
            };
            let cx = (c.content_size.0 - c.viewport[2]).max(0.0);
            let cy = (c.content_size.1 - c.viewport[3]).max(0.0);
            offset.0 = offset.0.clamp(0.0, cx);
            offset.1 = offset.1.clamp(0.0, cy);
            offset.0 > 0.0 || offset.1 > 0.0
        });
    }

    fn sync_script_url_and_history(&mut self) -> bool {
        let mut info_changed = false;
        if let Some(page) = self.page.as_mut()
            && let Some(script) = page.script.as_mut()
        {
            let script_url = script.url();
            if !script_url.is_empty() && script_url != self.url {
                self.url = script_url.clone();
                if let Ok(parsed) = Url::parse(&script_url, None) {
                    page.url = parsed;
                }
                info_changed = true;
            }
            script.set_history_length(self.history.len());
        }
        if let Some(idx) = self.history_index
            && let Some(entry) = self.history.get_mut(idx)
        {
            entry.url = self.url.clone();
            entry.title = self.title.clone();
        }
        info_changed
    }

    fn sync_script_scrolls(&mut self) -> bool {
        let (vp_req, el_reqs) = match self.page.as_mut().and_then(|p| p.script.as_mut()) {
            Some(script) => (
                script.take_scroll_request(),
                script.take_element_scroll_requests(),
            ),
            None => return false,
        };
        if vp_req.is_none() && el_reqs.is_empty() {
            return false;
        }
        let prev_scroll = self.scroll;
        let prev_containers = self.container_scrolls.clone();

        if let Some((sx, sy)) = vp_req {
            self.scroll = (sx as f32, sy as f32);
        }
        for (node, (sx, sy)) in &el_reqs {
            let off = (*sx as f32, *sy as f32);
            if off.0 <= 0.0 && off.1 <= 0.0 {
                self.container_scrolls.remove(node);
            } else {
                self.container_scrolls.insert(*node, off);
            }
        }
        self.clamp_scrolls();

        if let Some(page) = self.page.as_mut()
            && let Some(script) = page.script.as_mut()
        {
            if vp_req.is_some() {
                script.set_scroll_silent(
                    None,
                    (f64::from(self.scroll.0), f64::from(self.scroll.1)),
                );
            }
            for (node, _) in &el_reqs {
                let clamped = self
                    .container_scrolls
                    .get(node)
                    .copied()
                    .unwrap_or((0.0, 0.0));
                script.set_scroll_silent(
                    Some(*node),
                    (f64::from(clamped.0), f64::from(clamped.1)),
                );
            }
        }

        (self.scroll.0 - prev_scroll.0).abs() > 0.001
            || (self.scroll.1 - prev_scroll.1).abs() > 0.001
            || self.container_scrolls != prev_containers
    }

    fn try_same_document_fragment(&mut self, target: &Url) -> Result<bool, CdpError> {
        let is_same_doc = self.page.as_ref().is_some_and(|p| {
            !target.hash().is_empty()
                && target.href_without_fragment() == p.url.href_without_fragment()
        });
        if !is_same_doc {
            return Ok(false);
        }
        let hash = target.hash().to_owned();
        let next_pos = match (self.page.as_ref(), self.rendered.as_ref()) {
            (Some(page), Some(rendered)) => {
                fragment_scroll_target(&page.document, &rendered.layout, &hash)
            }
            _ => None,
        };
        let href = target.href().to_owned();
        let url_changed = href != self.url;
        if let Some(page) = self.page.as_mut() {
            page.url = target.clone();
        }
        self.url = href.clone();
        if url_changed {
            if let Some(idx) = self.history_index {
                self.history.truncate(idx + 1);
            }
            if self.history.len() >= MAX_HISTORY {
                self.history.remove(0);
            }
            let entry_id = self.next_history_id;
            self.next_history_id = self.next_history_id.saturating_add(1);
            self.history.push(HistoryEntry {
                id: entry_id,
                url: href,
                title: self.title.clone(),
            });
            self.history_index = Some(self.history.len() - 1);
        }
        if let Some(pos) = next_pos {
            let prev = self.scroll;
            self.scroll = pos;
            self.clamp_scrolls();
            if (self.scroll.0 - prev.0).abs() > 0.001 || (self.scroll.1 - prev.1).abs() > 0.001 {
                if let Some(page) = self.page.as_mut() {
                    self.interaction.scrolled(page, None, self.scroll);
                }
                self.repaint()?;
            }
        }
        if let Some(page) = self.page.as_mut()
            && let Some(script) = page.script.as_mut()
        {
            script.set_history_length(self.history.len());
        }
        Ok(true)
    }

    fn script_wakeup(&self) -> Option<Duration> {
        self.page
            .as_ref()
            .and_then(|p| p.script.as_ref())
            .and_then(PageScript::wakeup)
    }

    /// Paints the tab's picture at its scroll position.
    fn repaint(&mut self) -> Result<(), CdpError> {
        let scrolls = self.container_scroll_pairs();
        if let Some(rendered) = self.rendered.as_mut()
            && let Some(page) = self.page.as_ref()
        {
            rendered
                .layout
                .paint_document_with_scrolls(
                    &page.document,
                    &mut rendered.surface,
                    self.scroll,
                    &scrolls,
                )
                .map_err(|e| CdpError::internal_error(format!("repaint failed: {e}")))?;
        }
        Ok(())
    }

    /// What is at viewport point `(x, y)`.
    fn hit(&self, x: f32, y: f32) -> crate::Hit {
        let scrolls = self.container_scroll_pairs();
        match (self.page.as_ref(), self.rendered.as_ref()) {
            (Some(page), Some(rendered)) => {
                hit_at(&page.document, &rendered.layout, x, y, self.scroll, &scrolls)
            }
            _ => crate::Hit::default(),
        }
    }

    /// Draws the page again if `outcome` changed how it looks, then
    /// follows the link or sends the form it asked for. Returns whether a
    /// new page was loaded.
    fn apply(&mut self, outcome: Outcome) -> Result<bool, CdpError> {
        let mut action = outcome.action;
        let mut history_req: Option<i32> = None;
        let mut script_changed = false;
        let mut sheets_changed = false;

        if let Some(page) = self.page.as_mut() {
            if let Some(script) = page.script.as_mut() {
                script.run_due(&mut page.document, false);
                if matches!(action, Action::None) {
                    if let Some(submission) = script.take_submission()
                        && crate::may_navigate(&page.url, &submission.url)
                    {
                        action = Action::Submit(submission);
                    } else if let Some(addr) = script.take_navigation_request()
                        && let Ok(url) = page.base.join(&addr)
                        && crate::may_navigate(&page.url, &url)
                    {
                        action = Action::Navigate(url);
                    } else {
                        history_req = script.take_history_request();
                    }
                }
                script_changed = script.changed(&page.document);
            }
            sheets_changed = self.session.refresh_sheets(page);
            self.interaction.sync(page);
            if script_changed || sheets_changed {
                self.node_map = build_node_map(&page.document);
                self.title = title(&page.document).unwrap_or_default();
            }
        }
        let _ = self.sync_script_url_and_history();

        match action {
            Action::None => {}
            Action::Navigate(url) => {
                if self.try_same_document_fragment(&url)? {
                    return Ok(false);
                }
                self.load_and_render(url.href(), false)?;
                return Ok(true);
            }
            Action::Submit(submission) => {
                self.submit_and_render(&submission)?;
                return Ok(true);
            }
        }
        if let Some(delta) = history_req {
            return self.navigate_history_delta(delta);
        }

        let mut redrawn = false;
        if script_changed || sheets_changed {
            self.rerender()?;
            if self.sync_script_scrolls() {
                self.repaint()?;
            }
            redrawn = true;
        } else if let (Some(page), Some(rendered)) = (self.page.as_mut(), self.rendered.as_mut()) {
            let did = self
                .session
                .refresh(
                    page,
                    rendered,
                    &self.options,
                    &mut self.cache,
                    &self.interaction,
                    outcome.changes,
                )
                .map_err(|e| CdpError::internal_error(format!("render failed: {e}")))?;
            if did {
                if let Some(script) = page.script.as_mut() {
                    script.sync_rendered(&page.document, rendered);
                    script.mark_drawn(&page.document);
                }
                self.clamp_scrolls();
                let _ = self.sync_script_scrolls();
                if self.scroll != (0.0, 0.0) || !self.container_scrolls.is_empty() {
                    self.repaint()?;
                }
                redrawn = true;
            }
        }
        if !redrawn && self.sync_script_scrolls() {
            self.repaint()?;
        }
        self.emit_script_events();
        Ok(false)
    }

    fn rerender(&mut self) -> Result<(), CdpError> {
        let rendered = {
            let Some(page) = self.page.as_mut() else {
                return Ok(());
            };
            let rendered = self
                .session
                .render_interactive(page, &self.options, &mut self.cache, &self.interaction, None)
                .map_err(|e| CdpError::internal_error(format!("render failed: {e}")))?;
            if let Some(script) = page.script.as_mut() {
                script.sync_rendered(&page.document, &rendered);
                script.mark_drawn(&page.document);
            }
            rendered
        };
        self.rendered = Some(rendered);
        self.clamp_scrolls();
        if self.scroll != (0.0, 0.0) || !self.container_scrolls.is_empty() {
            self.repaint()?;
        }
        Ok(())
    }

    fn resolve_node(&self, node_id: i64) -> Result<NodeId, CdpError> {
        let Ok(raw) = u32::try_from(node_id) else {
            return Err(CdpError::server_error("Could not find node with given id"));
        };
        self.node_map
            .get(&raw)
            .copied()
            .ok_or_else(|| CdpError::server_error("Could not find node with given id"))
    }
}

struct CdpInterceptTransport {
    client: Client,
    fetch_hubs: Arc<Mutex<HashMap<String, Arc<crate::FetchInterceptHub>>>>,
    event_sink: Arc<OnceLock<EventSink>>,
    current_target: Arc<Mutex<Option<String>>>,
    next_net_id: AtomicU64,
}

impl CdpInterceptTransport {
    fn active_hub(&self) -> Option<(Option<String>, Arc<crate::FetchInterceptHub>)> {
        let cur = self
            .current_target
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let map = self
            .fetch_hubs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(ref tid) = cur
            && let Some(hub) = map.get(tid)
            && hub.is_enabled()
        {
            return Some((Some(tid.clone()), Arc::clone(hub)));
        }
        if let Some(hub) = map.get("__default__")
            && hub.is_enabled()
        {
            return Some((cur, Arc::clone(hub)));
        }
        for (k, hub) in map.iter() {
            if hub.is_enabled() {
                let tid = if k == "__default__" {
                    cur
                } else {
                    Some(k.clone())
                };
                return Some((tid, Arc::clone(hub)));
            }
        }
        None
    }

    fn send_impl(
        &self,
        request: &feather_net::Request<'_>,
        cancel: Option<&CancelToken>,
    ) -> Result<feather_net::Response, feather_net::Error> {
        if let Some((target_id, hub)) = self.active_hub() {
            let net_id = self.next_net_id.fetch_add(1, Ordering::Relaxed);
            let hdrs: Vec<(String, String)> = request
                .headers
                .iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                .collect();
            let post_data = request
                .body
                .filter(|b| !b.is_empty())
                .map(|b| String::from_utf8_lossy(b).into_owned());
            let frame_id = target_id.as_deref().unwrap_or("");
            if let Some(decision) = hub.pause_if_matched(
                net_id,
                request.method,
                request.url,
                &hdrs,
                post_data,
                "Fetch",
                |info| {
                    if let Some(sink) = self.event_sink.get() {
                        sink.emit_event(
                            target_id.as_deref(),
                            "Fetch.requestPaused",
                            crate::paused_request_to_cdp_json(info, frame_id),
                        );
                    }
                },
            ) {
                match decision {
                    crate::FetchDecision::Fulfill {
                        status,
                        status_text,
                        headers,
                        body,
                    } => {
                        return Ok(feather_net::Response {
                            url: request.url.to_owned(),
                            status,
                            status_text,
                            headers,
                            body,
                        });
                    }
                    crate::FetchDecision::Fail { .. } => {
                        return Err(feather_net::Error::Connect { code: 0 });
                    }
                    crate::FetchDecision::Continue {
                        url,
                        method,
                        headers,
                        post_data,
                    } => {
                        let eff_url = url.as_deref().unwrap_or(request.url);
                        let eff_method = method.as_deref().unwrap_or(request.method);
                        let owned_headers: Vec<(String, String)>;
                        let header_refs: Vec<(&str, &str)> = if let Some(override_hdrs) = headers {
                            owned_headers = override_hdrs;
                            owned_headers
                                .iter()
                                .map(|(k, v)| (k.as_str(), v.as_str()))
                                .collect()
                        } else {
                            request.headers.clone()
                        };
                        let eff_body: Option<&[u8]> = match post_data.as_deref() {
                            Some(b) => Some(b),
                            None => request.body,
                        };
                        let next_req = feather_net::Request {
                            method: eff_method,
                            url: eff_url,
                            headers: header_refs,
                            body: eff_body,
                        };
                        return match cancel {
                            Some(tok) => self.client.send_cancellable(
                                &next_req,
                                Redirects::Manual,
                                tok,
                            ),
                            None => self.client.send_with_redirects(&next_req, Redirects::Manual),
                        };
                    }
                }
            }
        }
        match cancel {
            Some(tok) => self
                .client
                .send_cancellable(request, Redirects::Manual, tok),
            None => self.client.send_with_redirects(request, Redirects::Manual),
        }
    }
}

impl Transport for CdpInterceptTransport {
    fn send(
        &self,
        request: &feather_net::Request<'_>,
    ) -> Result<feather_net::Response, feather_net::Error> {
        self.send_impl(request, None)
    }

    fn send_cancellable(
        &self,
        request: &feather_net::Request<'_>,
        cancel: &CancelToken,
    ) -> Result<feather_net::Response, feather_net::Error> {
        if cancel.is_canceled() {
            return Err(feather_net::Error::Canceled);
        }
        self.send_impl(request, Some(cancel))
    }
}

struct EngineWorker {
    tabs: Vec<TabState>,
    active_target_id: Option<String>,
    shared_session: Option<BrowserSession>,
    profile_dir: Option<PathBuf>,
    blocklist: Option<Arc<DomainBlocklist>>,
    event_sink: Arc<OnceLock<EventSink>>,
    fetch_hubs: Arc<Mutex<HashMap<String, Arc<crate::FetchInterceptHub>>>>,
    current_target: Arc<Mutex<Option<String>>>,
    started_at: Instant,
}

impl EngineWorker {
    fn build_session(
        fetch_hubs: &Arc<Mutex<HashMap<String, Arc<crate::FetchInterceptHub>>>>,
        event_sink: &Arc<OnceLock<EventSink>>,
        current_target: &Arc<Mutex<Option<String>>>,
    ) -> Result<BrowserSession, String> {
        let client = Client::new(DEFAULT_USER_AGENT).map_err(|e| e.to_string())?;
        let transport = Arc::new(CdpInterceptTransport {
            client,
            fetch_hubs: Arc::clone(fetch_hubs),
            event_sink: Arc::clone(event_sink),
            current_target: Arc::clone(current_target),
            next_net_id: AtomicU64::new(1),
        });
        let fetcher = Fetcher::new(DEFAULT_USER_AGENT)
            .map_err(|e| e.to_string())?
            .with_transport(transport);
        Ok(BrowserSession::from_fetcher(fetcher))
    }

    fn new(
        event_sink: Arc<OnceLock<EventSink>>,
        profile_dir: Option<PathBuf>,
        blocklist: Option<Arc<DomainBlocklist>>,
        fetch_hubs: Arc<Mutex<HashMap<String, Arc<crate::FetchInterceptHub>>>>,
    ) -> Self {
        let current_target = Arc::new(Mutex::new(None));
        let mut shared_session = Self::build_session(&fetch_hubs, &event_sink, &current_target).ok();
        if let Some(session) = shared_session.as_mut() {
            if let Some(ref dir) = profile_dir {
                let _ = session.load_profile(dir);
            }
            if let Some(ref bl) = blocklist {
                session.set_blocklist(Some(Arc::clone(bl)));
            }
        }
        Self {
            tabs: Vec::new(),
            active_target_id: None,
            shared_session,
            profile_dir,
            blocklist,
            event_sink,
            fetch_hubs,
            current_target,
            started_at: Instant::now(),
        }
    }

    fn set_current_target(&self, target_id: Option<&str>) {
        *self
            .current_target
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = target_id.map(str::to_owned);
    }

    fn new_tab_session(&mut self) -> Result<BrowserSession, CdpError> {
        if let Some(base) = self.shared_session.as_ref() {
            let mut session = BrowserSession::from_shared(
                base.fetcher().clone(),
                Arc::clone(base.local_storage()),
            );
            if let Some(ref bl) = self.blocklist {
                session.set_blocklist(Some(Arc::clone(bl)));
            }
            return Ok(session);
        }
        let mut session =
            Self::build_session(&self.fetch_hubs, &self.event_sink, &self.current_target)
                .map_err(|e| CdpError::internal_error(format!("failed to create session: {e}")))?;
        if let Some(ref dir) = self.profile_dir {
            let _ = session.load_profile(dir);
        }
        if let Some(ref bl) = self.blocklist {
            session.set_blocklist(Some(Arc::clone(bl)));
        }
        self.shared_session = Some(BrowserSession::from_shared(
            session.fetcher().clone(),
            Arc::clone(session.local_storage()),
        ));
        Ok(session)
    }

    fn save_profile_if_configured(&self) {
        if let (Some(dir), Some(session)) = (self.profile_dir.as_ref(), self.shared_session.as_ref()) {
            let _ = session.save_profile(dir);
        }
    }

    fn list_targets(&self) -> Vec<TargetInfo> {
        self.tabs.iter().map(TabState::target_info).collect()
    }

    fn create_target(&mut self, url: &str) -> Result<TargetInfo, CdpError> {
        if self.tabs.len() >= MAX_CDP_TABS {
            return Err(CdpError::server_error("maximum number of open targets reached"));
        }
        let id = loop {
            let id = feather_cdp::random_target_id()?;
            if !self.tabs.iter().any(|tab| tab.id == id) {
                break id;
            }
        };
        let session = self.new_tab_session()?;
        self.set_current_target(Some(&id));
        let mut tab = TabState::new(id, session, Arc::clone(&self.event_sink), self.started_at);
        tab.load_and_render(url, false)?;
        let info = tab.target_info();
        self.active_target_id = Some(tab.id.clone());
        self.tabs.push(tab);
        Ok(info)
    }

    fn close_target(&mut self, target_id: &str) -> Result<bool, CdpError> {
        if let Some(hub) = self
            .fetch_hubs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(target_id)
        {
            hub.disable();
        }
        let before = self.tabs.len();
        self.tabs.retain(|t| t.id != target_id);
        let closed = self.tabs.len() != before;
        if closed && self.active_target_id.as_deref() == Some(target_id) {
            self.active_target_id = self.tabs.last().map(|t| t.id.clone());
        }
        Ok(closed)
    }

    fn activate_target(&mut self, target_id: &str) -> Result<(), CdpError> {
        if !self.tabs.iter().any(|t| t.id == target_id) {
            return Err(CdpError::server_error(format!(
                "No target with given id found: {target_id}"
            )));
        }
        self.active_target_id = Some(target_id.to_owned());
        Ok(())
    }

    fn emit_target_info_changed(&self, info: &TargetInfo) {
        if let Some(sink) = self.event_sink.get() {
            sink.notify_target_info_changed(info);
        }
    }

    fn emit_execution_context_created(&self, target_id: &str, params: JsonValue) {
        if let Some(sink) = self.event_sink.get() {
            sink.emit_event(Some(target_id), "Runtime.executionContextCreated", params);
        }
    }

    fn emit_after_navigation(
        &self,
        info: &TargetInfo,
        page_events_enabled: bool,
        runtime_transition: Option<(i64, JsonValue)>,
    ) {
        self.emit_target_info_changed(info);
        if let Some((old_ctx_id, new_ctx_params)) = runtime_transition
            && let Some(sink) = self.event_sink.get()
        {
            sink.emit_event(
                Some(&info.target_id),
                "Runtime.executionContextDestroyed",
                JsonValue::obj([("executionContextId", JsonValue::from(old_ctx_id))]),
            );
            sink.emit_event(
                Some(&info.target_id),
                "Runtime.executionContextCreated",
                new_ctx_params,
            );
        }
        self.emit_load_event(&info.target_id, page_events_enabled);
    }

    fn emit_load_event(&self, target_id: &str, enabled: bool) {
        if enabled && let Some(sink) = self.event_sink.get() {
            let timestamp = self.started_at.elapsed().as_secs_f64();
            sink.emit_event(
                Some(target_id),
                "Page.loadEventFired",
                JsonValue::obj([("timestamp", JsonValue::from(timestamp))]),
            );
        }
    }

    fn find_tab_mut(&mut self, target_id: Option<&str>) -> Result<&mut TabState, CdpError> {
        let Some(tid) = target_id else {
            return Err(CdpError::invalid_request(
                "command requires a page target session",
            ));
        };
        self.tabs
            .iter_mut()
            .find(|t| t.id == tid)
            .ok_or_else(|| CdpError::server_error(format!("No target with given id found: {tid}")))
    }

    fn dispatch(
        &mut self,
        target_id: Option<&str>,
        method: &str,
        params: &JsonValue,
    ) -> Result<JsonValue, CdpError> {
        if let Some(tid) = target_id {
            self.set_current_target(Some(tid));
        }
        match method {
            "Page.enable" => {
                let tab = self.find_tab_mut(target_id)?;
                tab.page_events_enabled = true;
                Ok(JsonValue::empty_object())
            }
            "Page.disable" => {
                let tab = self.find_tab_mut(target_id)?;
                tab.page_events_enabled = false;
                Ok(JsonValue::empty_object())
            }
            "Page.setLifecycleEventsEnabled" => {
                let enabled = params
                    .get("enabled")
                    .and_then(JsonValue::as_bool)
                    .unwrap_or(false);
                let tab = self.find_tab_mut(target_id)?;
                tab.lifecycle_events_enabled = enabled;
                Ok(JsonValue::empty_object())
            }
            "Page.setBypassCSP" => {
                let _ = self.find_tab_mut(target_id)?;
                Ok(JsonValue::empty_object())
            }
            "Page.getFrameTree" => {
                let tab = self.find_tab_mut(target_id)?;
                let loader_id = format!("loader-{}", tab.loader_seq);
                let frame = JsonValue::obj([
                    ("id", JsonValue::from(tab.id.as_str())),
                    ("loaderId", JsonValue::from(loader_id)),
                    ("url", JsonValue::from(tab.url.as_str())),
                    ("securityOrigin", JsonValue::from(tab.security_origin())),
                    ("mimeType", JsonValue::from(tab.mime_type())),
                ]);
                Ok(JsonValue::obj([(
                    "frameTree",
                    JsonValue::obj([("frame", frame)]),
                )]))
            }
            "Page.addScriptToEvaluateOnNewDocument" => {
                let source = params
                    .get("source")
                    .and_then(JsonValue::as_str)
                    .ok_or_else(|| {
                        CdpError::invalid_params("missing or invalid 'source' string parameter")
                    })?;
                let tab = self.find_tab_mut(target_id)?;
                if tab.scripts_on_new_document.len() >= MAX_NEW_DOC_SCRIPTS {
                    return Err(CdpError::server_error(
                        "maximum number of new-document scripts reached",
                    ));
                }
                let identifier = tab.next_new_doc_script_id.to_string();
                tab.next_new_doc_script_id = tab.next_new_doc_script_id.saturating_add(1);
                tab.scripts_on_new_document
                    .push((identifier.clone(), source.to_owned()));
                Ok(JsonValue::obj([("identifier", JsonValue::from(identifier))]))
            }
            "Page.removeScriptToEvaluateOnNewDocument" => {
                let identifier = params
                    .get("identifier")
                    .and_then(JsonValue::as_str)
                    .ok_or_else(|| {
                        CdpError::invalid_params("missing or invalid 'identifier' string parameter")
                    })?;
                let tab = self.find_tab_mut(target_id)?;
                tab.scripts_on_new_document
                    .retain(|(id, _)| id != identifier);
                Ok(JsonValue::empty_object())
            }
            "Page.navigate" => {
                let url = params
                    .get("url")
                    .and_then(JsonValue::as_str)
                    .ok_or_else(|| CdpError::invalid_params("missing or invalid 'url' parameter"))?;
                let (info, loader_id, emit, runtime_transition) = {
                    let tab = self.find_tab_mut(target_id)?;
                    let old_ctx = tab.execution_context_id;
                    tab.load_and_render(url, false)?;
                    tab.execution_context_id = tab.execution_context_id.saturating_add(1);
                    let transition = tab
                        .runtime_events_enabled
                        .then(|| (old_ctx, tab.execution_context_params()));
                    (
                        tab.target_info(),
                        format!("loader-{}", tab.loader_seq),
                        tab.page_events_enabled,
                        transition,
                    )
                };
                self.emit_after_navigation(&info, emit, runtime_transition);
                Ok(JsonValue::obj([
                    ("frameId", JsonValue::from(info.target_id)),
                    ("loaderId", JsonValue::from(loader_id)),
                ]))
            }
            "Page.setDocumentContent" => {
                let html = params
                    .get("html")
                    .and_then(JsonValue::as_str)
                    .ok_or_else(|| {
                        CdpError::invalid_params("missing or invalid 'html' parameter")
                    })?;
                let data_url = format!(
                    "data:text/html;charset=utf-8;base64,{}",
                    feather_security::base64_encode(html.as_bytes())
                );
                let (info, emit, runtime_transition) = {
                    let tab = self.find_tab_mut(target_id)?;
                    let preserved_url = if tab.url.is_empty() {
                        "about:blank".to_owned()
                    } else {
                        tab.url.clone()
                    };
                    let old_ctx = tab.execution_context_id;
                    tab.load_and_render(&data_url, false)?;
                    tab.url = preserved_url.clone();
                    if let Some(page) = tab.page.as_mut()
                        && let Ok(parsed) = Url::parse(&preserved_url, None)
                    {
                        page.url = parsed.clone();
                        page.base = parsed;
                    }
                    tab.execution_context_id = tab.execution_context_id.saturating_add(1);
                    let transition = tab
                        .runtime_events_enabled
                        .then(|| (old_ctx, tab.execution_context_params()));
                    (tab.target_info(), tab.page_events_enabled, transition)
                };
                self.emit_after_navigation(&info, emit, runtime_transition);
                Ok(JsonValue::empty_object())
            }
            "Page.reload" => {
                let (info, emit, runtime_transition) = {
                    let tab = self.find_tab_mut(target_id)?;
                    let old_ctx = tab.execution_context_id;
                    let current = tab.url.clone();
                    tab.load_and_render(&current, true)?;
                    tab.execution_context_id = tab.execution_context_id.saturating_add(1);
                    let transition = tab
                        .runtime_events_enabled
                        .then(|| (old_ctx, tab.execution_context_params()));
                    (tab.target_info(), tab.page_events_enabled, transition)
                };
                self.emit_after_navigation(&info, emit, runtime_transition);
                Ok(JsonValue::empty_object())
            }
            "Page.getNavigationHistory" => {
                let tab = self.find_tab_mut(target_id)?;
                let current_index = tab.history_index.map_or(-1_i64, |i| i as i64);
                let entries: Vec<JsonValue> = tab
                    .history
                    .iter()
                    .map(|entry| {
                        JsonValue::obj([
                            ("id", JsonValue::from(entry.id)),
                            ("url", JsonValue::from(entry.url.as_str())),
                            ("userTypedURL", JsonValue::from(entry.url.as_str())),
                            ("title", JsonValue::from(entry.title.as_str())),
                            ("transitionType", JsonValue::from("typed")),
                        ])
                    })
                    .collect();
                Ok(JsonValue::obj([
                    ("currentIndex", JsonValue::from(current_index)),
                    ("entries", JsonValue::Array(entries)),
                ]))
            }
            "Page.navigateToHistoryEntry" => {
                let raw_id = params
                    .get("entryId")
                    .and_then(JsonValue::as_i64)
                    .ok_or_else(|| {
                        CdpError::invalid_params("missing integer 'entryId' parameter")
                    })?;
                let entry_id = u64::try_from(raw_id)
                    .map_err(|_| CdpError::invalid_params("No entry with passed id"))?;
                let nav = {
                    let tab = self.find_tab_mut(target_id)?;
                    let Some(target) = tab.history.iter().position(|e| e.id == entry_id) else {
                        return Err(CdpError::invalid_params("No entry with passed id"));
                    };
                    let old_ctx = tab.execution_context_id;
                    let navigated = tab.navigate_to_history_index(target)?;
                    if navigated {
                        tab.execution_context_id = tab.execution_context_id.saturating_add(1);
                        let transition = tab
                            .runtime_events_enabled
                            .then(|| (old_ctx, tab.execution_context_params()));
                        Some((tab.target_info(), tab.page_events_enabled, transition))
                    } else {
                        None
                    }
                };
                if let Some((info, emit, transition)) = nav {
                    self.emit_after_navigation(&info, emit, transition);
                }
                Ok(JsonValue::empty_object())
            }
            "Page.captureScreenshot" => {
                if let Some(format) = params.get("format").and_then(JsonValue::as_str)
                    && !format.eq_ignore_ascii_case("png")
                {
                    return Err(CdpError::invalid_params(
                        "only 'png' screenshot format is supported",
                    ));
                }
                let tab = self.find_tab_mut(target_id)?;
                let Some(rendered) = tab.rendered.as_ref() else {
                    return Err(CdpError::server_error("no rendered page to capture"));
                };
                let png_bytes = capture_surface_png(&rendered.surface)?;
                let data = feather_security::base64_encode(&png_bytes);
                Ok(JsonValue::obj([("data", JsonValue::from(data))]))
            }
            "Page.printToPDF" => {
                let pdf_opts = crate::PdfOptions::parse_from_cdp(params)
                    .map_err(CdpError::invalid_params)?;
                let tab = self.find_tab_mut(target_id)?;
                let saved_options = tab.options;
                let Some(page) = tab.page.as_mut() else {
                    return Err(CdpError::server_error("no loaded page to print"));
                };
                let pdf_bytes = tab
                    .session
                    .print_to_pdf(
                        page,
                        &mut tab.cache,
                        &tab.interaction,
                        &saved_options,
                        &pdf_opts,
                    )
                    .map_err(CdpError::server_error)?;
                let data = feather_security::base64_encode(&pdf_bytes);
                Ok(JsonValue::obj([("data", JsonValue::from(data))]))
            }
            "Emulation.setDeviceMetricsOverride" => {
                let tab = self.find_tab_mut(target_id)?;
                let raw_width = params
                    .get("width")
                    .and_then(JsonValue::as_i64)
                    .ok_or_else(|| CdpError::invalid_params("missing integer 'width' parameter"))?;
                let raw_height = params
                    .get("height")
                    .and_then(JsonValue::as_i64)
                    .ok_or_else(|| {
                        CdpError::invalid_params("missing integer 'height' parameter")
                    })?;
                let raw_scale = params
                    .get("deviceScaleFactor")
                    .and_then(JsonValue::as_f64)
                    .ok_or_else(|| {
                        CdpError::invalid_params("missing numeric 'deviceScaleFactor' parameter")
                    })?;

                let width = if raw_width == 0 {
                    tab.options.width
                } else if (1..=16384).contains(&raw_width) {
                    raw_width as u32
                } else {
                    return Err(CdpError::invalid_params("'width' must be in 0..=16384"));
                };
                let height = if raw_height == 0 {
                    tab.options.height
                } else if (1..=16384).contains(&raw_height) {
                    raw_height as u32
                } else {
                    return Err(CdpError::invalid_params("'height' must be in 0..=16384"));
                };
                let scale = if !raw_scale.is_finite() || !(0.0..=8.0).contains(&raw_scale) {
                    return Err(CdpError::invalid_params(
                        "'deviceScaleFactor' must be finite and in 0.0..=8.0",
                    ));
                } else if raw_scale == 0.0 {
                    1.0
                } else {
                    (raw_scale as f32).max(0.25)
                };

                tab.options = RenderOptions {
                    width,
                    height,
                    scale,
                    media: tab.options.media,
                };
                if let Some(scripting) = tab.session.scripting.as_mut() {
                    scripting.viewport = (width, height);
                }
                if let Some(page) = tab.page.as_mut()
                    && let Some(script) = page.script.as_mut()
                {
                    script.set_viewport((width, height));
                }
                tab.rerender()?;
                Ok(JsonValue::empty_object())
            }
            "Emulation.clearDeviceMetricsOverride" => {
                let tab = self.find_tab_mut(target_id)?;
                let saved_media = tab.options.media;
                tab.options = RenderOptions {
                    media: saved_media,
                    ..RenderOptions::default()
                };
                if let Some(scripting) = tab.session.scripting.as_mut() {
                    scripting.viewport = (tab.options.width, tab.options.height);
                }
                if let Some(page) = tab.page.as_mut()
                    && let Some(script) = page.script.as_mut()
                {
                    script.set_viewport((tab.options.width, tab.options.height));
                }
                tab.rerender()?;
                Ok(JsonValue::empty_object())
            }
            "DOM.enable" => {
                let _ = self.find_tab_mut(target_id)?;
                Ok(JsonValue::empty_object())
            }
            "DOM.getDocument" => {
                let tab = self.find_tab_mut(target_id)?;
                let Some(page) = tab.page.as_ref() else {
                    return Err(CdpError::server_error("no document loaded"));
                };
                let max_depth = match params.get("depth") {
                    None | Some(JsonValue::Null) => MAX_DOM_SERIALIZE_DEPTH,
                    Some(v) => match v.as_i64() {
                        Some(d) if d < 0 => MAX_DOM_SERIALIZE_DEPTH,
                        Some(d) => (d as usize).min(MAX_DOM_SERIALIZE_DEPTH),
                        None => {
                            return Err(CdpError::invalid_params("'depth' must be an integer"));
                        }
                    },
                };
                let root = serialize_dom_tree(
                    &page.document,
                    page.document.root(),
                    &tab.url,
                    page.base.href(),
                    max_depth,
                );
                Ok(JsonValue::obj([("root", root)]))
            }
            "DOM.querySelector" => {
                let selector = params
                    .get("selector")
                    .and_then(JsonValue::as_str)
                    .ok_or_else(|| {
                        CdpError::invalid_params("missing or invalid 'selector' parameter")
                    })?;
                let tab = self.find_tab_mut(target_id)?;
                let Some(page) = tab.page.as_ref() else {
                    return Err(CdpError::server_error("no document loaded"));
                };
                let scope = match params.get("nodeId") {
                    None | Some(JsonValue::Null) => page.document.root(),
                    Some(v) => {
                        let id = v.as_i64().ok_or_else(|| {
                            CdpError::invalid_params("'nodeId' must be an integer")
                        })?;
                        tab.resolve_node(id)?
                    }
                };
                let matched = feather_style::query_selector(&page.document, scope, selector)
                    .map_err(|e| CdpError::server_error(format!("DOM.querySelector error: {e}")))?;
                let node_id = matched.map_or(0_i64, |n| i64::from(n.get()));
                Ok(JsonValue::obj([("nodeId", JsonValue::from(node_id))]))
            }
            "DOM.querySelectorAll" => {
                let selector = params
                    .get("selector")
                    .and_then(JsonValue::as_str)
                    .ok_or_else(|| {
                        CdpError::invalid_params("missing or invalid 'selector' parameter")
                    })?;
                let tab = self.find_tab_mut(target_id)?;
                let Some(page) = tab.page.as_ref() else {
                    return Err(CdpError::server_error("no document loaded"));
                };
                let scope = match params.get("nodeId") {
                    None | Some(JsonValue::Null) => page.document.root(),
                    Some(v) => {
                        let id = v.as_i64().ok_or_else(|| {
                            CdpError::invalid_params("'nodeId' must be an integer")
                        })?;
                        tab.resolve_node(id)?
                    }
                };
                let matches = feather_style::query_selector_all(&page.document, scope, selector)
                    .map_err(|e| {
                        CdpError::server_error(format!("DOM.querySelectorAll error: {e}"))
                    })?;
                let node_ids: Vec<JsonValue> = matches
                    .into_iter()
                    .map(|n| JsonValue::from(i64::from(n.get())))
                    .collect();
                Ok(JsonValue::obj([("nodeIds", JsonValue::Array(node_ids))]))
            }
            "DOM.getOuterHTML" => {
                let tab = self.find_tab_mut(target_id)?;
                let Some(page) = tab.page.as_ref() else {
                    return Err(CdpError::server_error("no document loaded"));
                };
                let node_id = params
                    .get("nodeId")
                    .or_else(|| params.get("backendNodeId"))
                    .and_then(JsonValue::as_i64)
                    .ok_or_else(|| {
                        CdpError::invalid_params("missing integer 'nodeId' parameter")
                    })?;
                let node = tab.resolve_node(node_id)?;
                let outer_html = page.document.outer_html(node);
                Ok(JsonValue::obj([("outerHTML", JsonValue::from(outer_html))]))
            }
            "DOM.describeNode" => {
                let tab = self.find_tab_mut(target_id)?;
                let target_node = resolve_tab_target_node(tab, params)?;
                let max_depth = match params.get("depth") {
                    None | Some(JsonValue::Null) => 1_usize,
                    Some(v) => match v.as_i64() {
                        Some(d) if d < 0 => MAX_DOM_SERIALIZE_DEPTH,
                        Some(d) => (d as usize).min(MAX_DOM_SERIALIZE_DEPTH),
                        None => {
                            return Err(CdpError::invalid_params("'depth' must be an integer"));
                        }
                    },
                };
                let pierce = params
                    .get("pierce")
                    .and_then(JsonValue::as_bool)
                    .unwrap_or(false);
                let Some(page) = tab.page.as_ref() else {
                    return Err(CdpError::server_error("no document loaded"));
                };
                let node_json = serialize_dom_tree_with_options(
                    &page.document,
                    target_node,
                    &tab.url,
                    page.base.href(),
                    max_depth,
                    pierce,
                );
                Ok(JsonValue::obj([("node", node_json)]))
            }
            "DOM.focus" => {
                let tab = self.find_tab_mut(target_id)?;
                let target_node = resolve_tab_target_node(tab, params)?;
                if let Some(page) = tab.page.as_mut() {
                    if let Some(script) = page.script.as_mut() {
                        let _ = script.focus(&mut page.document, Some(target_node));
                        script.run_due(&mut page.document, false);
                    } else {
                        let _ = tab.interaction.forms.focus(&page.document, target_node);
                    }
                    tab.interaction.sync(page);
                    tab.rerender()?;
                }
                Ok(JsonValue::empty_object())
            }
            "DOM.setFileInputFiles" => {
                let raw_files = params
                    .get("files")
                    .and_then(JsonValue::as_array)
                    .ok_or_else(|| CdpError::invalid_params("missing array 'files' parameter"))?;
                let mut paths = Vec::with_capacity(raw_files.len());
                for item in raw_files {
                    let s = item
                        .as_str()
                        .ok_or_else(|| CdpError::invalid_params("'files' entries must be strings"))?;
                    paths.push(s.to_owned());
                }
                let validated = crate::read_validated_upload_files(&paths)
                    .map_err(CdpError::invalid_params)?;
                let fn_decl = crate::build_set_file_input_files_fn_declaration(&validated);
                let tab = self.find_tab_mut(target_id)?;
                let target_node = resolve_tab_target_node(tab, params)?;
                if let Some(page) = tab.page.as_mut()
                    && page.script.is_none()
                    && page.syntax == crate::Syntax::Html
                {
                    let scripting = tab
                        .session
                        .scripting
                        .clone()
                        .or_else(|| tab.saved_scripting.clone())
                        .unwrap_or_default();
                    page.script = tab.session.attach_script(
                        &page.url,
                        &scripting,
                        tab.interaction.forms.clone(),
                    );
                }
                let Some(page) = tab.page.as_mut() else {
                    return Err(CdpError::server_error("no document loaded"));
                };
                let Some(script) = page.script.as_mut() else {
                    return Err(CdpError::server_error("scripting unavailable"));
                };
                let remote = script
                    .resolve_node_to_object(&mut page.document, target_node, None)
                    .map_err(CdpError::server_error)?;
                let oid = remote
                    .object_id
                    .ok_or_else(|| CdpError::server_error("failed to resolve node handle"))?;
                let outcome = script
                    .call_function_on(
                        &mut page.document,
                        &fn_decl,
                        Some(&oid),
                        &[],
                        crate::CdpEvalOptions {
                            return_by_value: true,
                            await_promise: false,
                            object_group: None,
                            silent: true,
                        },
                    )
                    .map_err(CdpError::server_error)?;
                let _ = script.release_object(&oid);
                let eval = settle_cdp_outcome_in_tab(script, &mut page.document, outcome)?;
                if let Some(ex) = eval.exception {
                    return Err(CdpError::invalid_params(ex));
                }
                script.run_due(&mut page.document, false);
                tab.interaction.sync(page);
                tab.rerender()?;
                Ok(JsonValue::empty_object())
            }
            "DOM.resolveNode" => {
                let node_id = params
                    .get("nodeId")
                    .or_else(|| params.get("backendNodeId"))
                    .and_then(JsonValue::as_i64)
                    .ok_or_else(|| {
                        CdpError::invalid_params("missing integer 'nodeId' or 'backendNodeId'")
                    })?;
                let object_group = params
                    .get("objectGroup")
                    .and_then(JsonValue::as_str)
                    .map(str::to_owned);
                let tab = self.find_tab_mut(target_id)?;
                let target_node = u32::try_from(node_id)
                    .ok()
                    .and_then(|raw| tab.node_map.get(&raw).copied().or_else(|| NodeId::from_raw(raw)))
                    .ok_or_else(|| CdpError::invalid_params("No node with given id found"))?;
                if let Some(page) = tab.page.as_mut()
                    && page.script.is_none()
                    && page.syntax == crate::Syntax::Html
                {
                    let scripting = tab
                        .session
                        .scripting
                        .clone()
                        .or_else(|| tab.saved_scripting.clone())
                        .unwrap_or_default();
                    page.script = tab.session.attach_script(
                        &page.url,
                        &scripting,
                        tab.interaction.forms.clone(),
                    );
                }
                let Some(page) = tab.page.as_mut() else {
                    return Err(CdpError::server_error("no document loaded"));
                };
                let Some(script) = page.script.as_mut() else {
                    return Err(CdpError::server_error("scripting unavailable"));
                };
                let obj = script
                    .resolve_node_to_object(&mut page.document, target_node, object_group)
                    .map_err(CdpError::server_error)?;
                Ok(JsonValue::obj([(
                    "object",
                    crate::cdp_remote_object_to_json(&obj),
                )]))
            }
            "DOM.requestNode" => {
                let object_id = params
                    .get("objectId")
                    .and_then(JsonValue::as_str)
                    .ok_or_else(|| {
                        CdpError::invalid_params("missing string 'objectId' parameter")
                    })?;
                let tab = self.find_tab_mut(target_id)?;
                let Some(page) = tab.page.as_ref() else {
                    return Err(CdpError::server_error("no document loaded"));
                };
                let Some(script) = page.script.as_ref() else {
                    return Err(CdpError::invalid_params("Could not find object with given id"));
                };
                let Some(node) = script.object_to_node(object_id) else {
                    return Err(CdpError::invalid_params("Object does not refer to a DOM node"));
                };
                Ok(JsonValue::obj([(
                    "nodeId",
                    JsonValue::from(i64::from(node.get())),
                )]))
            }
            "DOM.getBoxModel" => {
                let tab = self.find_tab_mut(target_id)?;
                let Some(rendered) = tab.rendered.as_ref() else {
                    return Err(CdpError::server_error("no layout available"));
                };
                let node_id = params
                    .get("nodeId")
                    .or_else(|| params.get("backendNodeId"))
                    .and_then(JsonValue::as_i64)
                    .ok_or_else(|| {
                        CdpError::invalid_params("missing integer 'nodeId' parameter")
                    })?;
                let node = tab.resolve_node(node_id)?;
                let Some(rect) = rendered.layout.border_box(node) else {
                    return Err(CdpError::server_error("Could not compute box model."));
                };
                let style = rendered.styles.get(node);
                let cb_w = rendered
                    .layout
                    .size()
                    .0
                    .max(tab.options.width as f32)
                    .max(1.0);

                let bx0 = rect.x - tab.scroll.0;
                let by0 = rect.y - tab.scroll.1;
                let bx1 = bx0 + rect.width;
                let by1 = by0 + rect.height;

                let px0 = (bx0 + style.border.left.width.max(0.0)).min(bx1);
                let py0 = (by0 + style.border.top.width.max(0.0)).min(by1);
                let px1 = (bx1 - style.border.right.width.max(0.0)).max(px0);
                let py1 = (by1 - style.border.bottom.width.max(0.0)).max(py0);

                let cx0 = (px0 + style.padding.left.resolve(cb_w).max(0.0)).min(px1);
                let cy0 = (py0 + style.padding.top.resolve(cb_w).max(0.0)).min(py1);
                let cx1 = (px1 - style.padding.right.resolve(cb_w).max(0.0)).max(cx0);
                let cy1 = (py1 - style.padding.bottom.resolve(cb_w).max(0.0)).max(cy0);

                let mx0 = bx0 - style.margin.left.resolve(cb_w).unwrap_or(0.0);
                let my0 = by0 - style.margin.top.resolve(cb_w).unwrap_or(0.0);
                let mx1 = bx1 + style.margin.right.resolve(cb_w).unwrap_or(0.0);
                let my1 = by1 + style.margin.bottom.resolve(cb_w).unwrap_or(0.0);

                let model = JsonValue::obj([
                    ("content", quad_json(cx0, cy0, cx1, cy1)),
                    ("padding", quad_json(px0, py0, px1, py1)),
                    ("border", quad_json(bx0, by0, bx1, by1)),
                    ("margin", quad_json(mx0, my0, mx1, my1)),
                    ("width", JsonValue::from((cx1 - cx0).round() as i64)),
                    ("height", JsonValue::from((cy1 - cy0).round() as i64)),
                ]);
                Ok(JsonValue::obj([("model", model)]))
            }
            "Input.dispatchMouseEvent" => {
                let event_type = params
                    .get("type")
                    .and_then(JsonValue::as_str)
                    .ok_or_else(|| CdpError::invalid_params("missing 'type' parameter"))?;
                let x = params
                    .get("x")
                    .and_then(JsonValue::as_f64)
                    .filter(|v| v.is_finite())
                    .ok_or_else(|| CdpError::invalid_params("missing numeric 'x' parameter"))?;
                let y = params
                    .get("y")
                    .and_then(JsonValue::as_f64)
                    .filter(|v| v.is_finite())
                    .ok_or_else(|| CdpError::invalid_params("missing numeric 'y' parameter"))?;
                let button = match params.get("button").and_then(JsonValue::as_str) {
                    Some("middle") => 1,
                    Some("right") => 2,
                    Some("back") => 3,
                    Some("forward") => 4,
                    _ => 0,
                };
                let modifiers = cdp_modifiers(params);

                match event_type {
                    "mousePressed" | "mouseReleased" | "mouseMoved" => {
                        let kind = match event_type {
                            "mousePressed" => PointerKind::Down,
                            "mouseReleased" => PointerKind::Up,
                            _ => PointerKind::Move,
                        };
                        let nav = {
                            let tab = self.find_tab_mut(target_id)?;
                            let old_ctx = tab.execution_context_id;
                            let pointer = Pointer {
                                hit: tab.hit(x as f32, y as f32),
                                x: x as f32,
                                y: y as f32,
                                button,
                                modifiers,
                            };
                            let outcome = match tab.page.as_mut() {
                                Some(page) => tab.interaction.pointer(page, kind, &pointer),
                                None => Outcome::default(),
                            };
                            let navigated = tab.apply(outcome)?;
                            if navigated {
                                tab.execution_context_id = tab.execution_context_id.saturating_add(1);
                                let transition = tab
                                    .runtime_events_enabled
                                    .then(|| (old_ctx, tab.execution_context_params()));
                                Some((tab.target_info(), tab.page_events_enabled, transition))
                            } else {
                                None
                            }
                        };
                        if let Some((info, emit, transition)) = nav {
                            self.emit_after_navigation(&info, emit, transition);
                        }
                        Ok(JsonValue::empty_object())
                    }
                    "mouseWheel" => {
                        let delta = |name: &str| {
                            params
                                .get(name)
                                .and_then(JsonValue::as_f64)
                                .filter(|v| v.is_finite())
                                .unwrap_or(0.0) as f32
                        };
                        let (delta_x, delta_y) = (delta("deltaX"), delta("deltaY"));
                        let nav = {
                            let tab = self.find_tab_mut(target_id)?;
                            let old_ctx = tab.execution_context_id;
                            let pointer = Pointer {
                                hit: tab.hit(x as f32, y as f32),
                                x: x as f32,
                                y: y as f32,
                                button: 0,
                                modifiers,
                            };
                            // A `wheel` listener that is not passive may
                            // cancel the scroll.
                            let (outcome, prevented) = match tab.page.as_mut() {
                                Some(page) => {
                                    tab.interaction.wheel(page, &pointer, (delta_x, delta_y))
                                }
                                None => (Outcome::default(), false),
                            };
                            let navigated = tab.apply(outcome)?;
                            if !navigated
                                && !prevented
                                && let Some(rendered) = tab.rendered.as_ref()
                            {
                                let scrolls = tab.container_scroll_pairs();
                                let mut scrolled_container = false;
                                if let Some(sc_node) = rendered.layout.scroll_container_at(
                                    x as f32,
                                    y as f32,
                                    tab.scroll,
                                    &scrolls,
                                ) && let Some(sc) = rendered
                                    .layout
                                    .scroll_containers()
                                    .iter()
                                    .find(|c| c.node == sc_node)
                                {
                                    let max_x = (sc.content_size.0 - sc.viewport[2]).max(0.0);
                                    let max_y = (sc.content_size.1 - sc.viewport[3]).max(0.0);
                                    let (cur_x, cur_y) = tab
                                        .container_scrolls
                                        .get(&sc_node)
                                        .copied()
                                        .unwrap_or((0.0, 0.0));
                                    let next_x = (cur_x + delta_x).clamp(0.0, max_x);
                                    let next_y = (cur_y + delta_y).clamp(0.0, max_y);
                                    if (next_x - cur_x).abs() > 0.001
                                        || (next_y - cur_y).abs() > 0.001
                                    {
                                        if next_x > 0.0 || next_y > 0.0 {
                                            tab.container_scrolls
                                                .insert(sc_node, (next_x, next_y));
                                        } else {
                                            tab.container_scrolls.remove(&sc_node);
                                        }
                                        tab.repaint()?;
                                        if let Some(page) = tab.page.as_mut() {
                                            tab.interaction.scrolled(
                                                page,
                                                Some(sc_node),
                                                (next_x, next_y),
                                            );
                                        }
                                        scrolled_container = true;
                                    }
                                }
                                if !scrolled_container
                                    && let Some(rendered) = tab.rendered.as_ref()
                                {
                                    let (page_w, page_h) = rendered.layout.size();
                                    let max_x = (page_w - tab.options.width as f32).max(0.0);
                                    let max_y = (page_h - tab.options.height as f32).max(0.0);
                                    let next_x = (tab.scroll.0 + delta_x).clamp(0.0, max_x);
                                    let next_y = (tab.scroll.1 + delta_y).clamp(0.0, max_y);
                                    if (next_x - tab.scroll.0).abs() > 0.001
                                        || (next_y - tab.scroll.1).abs() > 0.001
                                    {
                                        tab.scroll = (next_x, next_y);
                                        tab.repaint()?;
                                        if let Some(page) = tab.page.as_mut() {
                                            tab.interaction.scrolled(page, None, tab.scroll);
                                        }
                                    }
                                }
                            }
                            if navigated {
                                tab.execution_context_id = tab.execution_context_id.saturating_add(1);
                                let transition = tab
                                    .runtime_events_enabled
                                    .then(|| (old_ctx, tab.execution_context_params()));
                                Some((tab.target_info(), tab.page_events_enabled, transition))
                            } else {
                                None
                            }
                        };
                        if let Some((info, emit, transition)) = nav {
                            self.emit_after_navigation(&info, emit, transition);
                        }
                        Ok(JsonValue::empty_object())
                    }
                    other => Err(CdpError::invalid_params(format!(
                        "unsupported mouse event type '{other}'"
                    ))),
                }
            }
            "Input.dispatchKeyEvent" => {
                let event_type = params
                    .get("type")
                    .and_then(JsonValue::as_str)
                    .ok_or_else(|| CdpError::invalid_params("missing 'type' parameter"))?;
                if !matches!(event_type, "keyDown" | "rawKeyDown" | "keyUp" | "char") {
                    return Err(CdpError::invalid_params(format!(
                        "unsupported key event type '{event_type}'"
                    )));
                }
                let mods = cdp_modifiers(params);
                let vk = params
                    .get("windowsVirtualKeyCode")
                    .and_then(JsonValue::as_i64)
                    .and_then(|code| u32::try_from(code).ok())
                    .filter(|&code| code != 0)
                    .or_else(|| {
                        params
                            .get("key")
                            .and_then(JsonValue::as_str)
                            .and_then(virtual_key)
                    });
                let text = params
                    .get("text")
                    .and_then(JsonValue::as_str)
                    .unwrap_or("")
                    .to_owned();
                let dom_key = params.get("key").and_then(JsonValue::as_str).map(str::to_owned);
                let input = Key {
                    vk: vk.unwrap_or(0),
                    code: params.get("code").and_then(JsonValue::as_str).map(str::to_owned),
                    location: params
                        .get("location")
                        .and_then(JsonValue::as_i64)
                        .and_then(|l| u32::try_from(l).ok())
                        .unwrap_or(0)
                        .min(3),
                    repeat: params
                        .get("autoRepeat")
                        .and_then(JsonValue::as_bool)
                        .unwrap_or(false),
                    modifiers: mods,
                    key: dom_key,
                };
                let nav = {
                    let tab = self.find_tab_mut(target_id)?;
                    let old_ctx = tab.execution_context_id;
                    let mut navigated = false;
                    let mut key_handled = false;
                    if matches!(event_type, "keyDown" | "rawKeyDown")
                        && (vk.is_some() || input.key.is_some())
                        && let Some(page) = tab.page.as_mut()
                    {
                        let (outcome, handled) = tab.interaction.key(page, &input);
                        key_handled = handled;
                        navigated = tab.apply(outcome)?;
                    }
                    // Unhandled scrolling keys (`PageDown`, `ArrowDown`, `End`,
                    // `Home`, `Space`, etc.) scroll the viewport.
                    if !navigated
                        && !key_handled
                        && matches!(event_type, "keyDown" | "rawKeyDown")
                    {
                        let page_size = tab
                            .rendered
                            .as_ref()
                            .map_or((0.0, 0.0), |r| r.layout.size());
                        if let Some((next_x, next_y)) = scroll_key_target(
                            input.vk,
                            input.key.as_deref(),
                            mods,
                            tab.scroll,
                            (tab.options.width as f32, tab.options.height as f32),
                            page_size,
                        ) && ((next_x - tab.scroll.0).abs() > 0.001
                            || (next_y - tab.scroll.1).abs() > 0.001)
                        {
                            tab.scroll = (next_x, next_y);
                            if let Some(page) = tab.page.as_mut() {
                                tab.interaction.scrolled(page, None, tab.scroll);
                            }
                            tab.repaint()?;
                        }
                    }
                    // `keyDown` with text types it (as Chrome does); so does
                    // a `char` event. Ctrl or Alt held means a shortcut.
                    if !navigated
                        && matches!(event_type, "keyDown" | "char")
                        && !text.is_empty()
                        && !mods.ctrl
                        && !mods.alt
                        && let Some(page) = tab.page.as_mut()
                    {
                        let outcome = tab.interaction.typed(page, &text, mods);
                        navigated = tab.apply(outcome)?;
                    }
                    if !navigated
                        && event_type == "keyUp"
                        && let Some(page) = tab.page.as_mut()
                    {
                        let outcome = tab.interaction.key_up(page, &input);
                        navigated = tab.apply(outcome)?;
                    }
                    if navigated {
                        tab.execution_context_id = tab.execution_context_id.saturating_add(1);
                        let transition = tab
                            .runtime_events_enabled
                            .then(|| (old_ctx, tab.execution_context_params()));
                        Some((tab.target_info(), tab.page_events_enabled, transition))
                    } else {
                        None
                    }
                };
                if let Some((info, emit, transition)) = nav {
                    self.emit_after_navigation(&info, emit, transition);
                }
                Ok(JsonValue::empty_object())
            }
            "Input.insertText" => {
                let text = params
                    .get("text")
                    .and_then(JsonValue::as_str)
                    .ok_or_else(|| CdpError::invalid_params("missing 'text' parameter"))?;
                let nav = {
                    let tab = self.find_tab_mut(target_id)?;
                    let old_ctx = tab.execution_context_id;
                    let outcome = match tab.page.as_mut() {
                        Some(page) => tab.interaction.typed(page, text, Modifiers::default()),
                        None => Outcome::default(),
                    };
                    let navigated = tab.apply(outcome)?;
                    if navigated {
                        tab.execution_context_id = tab.execution_context_id.saturating_add(1);
                        let transition = tab
                            .runtime_events_enabled
                            .then(|| (old_ctx, tab.execution_context_params()));
                        Some((tab.target_info(), tab.page_events_enabled, transition))
                    } else {
                        None
                    }
                };
                if let Some((info, emit, transition)) = nav {
                    self.emit_after_navigation(&info, emit, transition);
                }
                Ok(JsonValue::empty_object())
            }
            "Accessibility.getFullAXTree" => {
                let max_depth = match params.get("depth") {
                    None | Some(JsonValue::Null) => MAX_AX_DEPTH,
                    Some(v) => match v.as_i64() {
                        Some(d) if d < 0 => MAX_AX_DEPTH,
                        Some(d) => (d as usize).min(MAX_AX_DEPTH),
                        None => {
                            return Err(CdpError::invalid_params("'depth' must be an integer"));
                        }
                    },
                };
                let tab = self.find_tab_mut(target_id)?;
                let Some(page) = tab.page.as_ref() else {
                    return Err(CdpError::server_error("no document loaded"));
                };
                let nodes = build_full_ax_tree(&page.document, &tab.title, max_depth);
                Ok(JsonValue::obj([("nodes", JsonValue::Array(nodes))]))
            }
            "DOMSnapshot.captureSnapshot" => {
                let computed_styles: Vec<String> = match params.get("computedStyles") {
                    None | Some(JsonValue::Null) => Vec::new(),
                    Some(JsonValue::Array(items)) => items
                        .iter()
                        .filter_map(|v| v.as_str().map(str::to_owned))
                        .take(64)
                        .collect(),
                    Some(_) => {
                        return Err(CdpError::invalid_params(
                            "'computedStyles' must be an array of strings",
                        ));
                    }
                };
                let tab = self.find_tab_mut(target_id)?;
                let Some(page) = tab.page.as_ref() else {
                    return Err(CdpError::server_error("no document loaded"));
                };
                Ok(build_dom_snapshot(
                    &page.document,
                    tab.rendered.as_ref(),
                    &tab.url,
                    page.base.href(),
                    &tab.title,
                    &tab.id,
                    &computed_styles,
                ))
            }
            "Page.createIsolatedWorld" => {
                let frame_id_param = params.get("frameId").and_then(JsonValue::as_str);
                let world_name = params
                    .get("worldName")
                    .and_then(JsonValue::as_str)
                    .unwrap_or("");
                let (tid, ctx_id, ctx_params) = {
                    let tab = self.find_tab_mut(target_id)?;
                    let frame_id = frame_id_param.unwrap_or(tab.id.as_str()).to_owned();
                    tab.execution_context_id = tab.execution_context_id.saturating_add(1);
                    let id = tab.execution_context_id;
                    let params = tab.execution_context_params_for(id, world_name, false, &frame_id);
                    (tab.id.clone(), id, params)
                };
                self.emit_execution_context_created(&tid, ctx_params);
                Ok(JsonValue::obj([(
                    "executionContextId",
                    JsonValue::from(ctx_id),
                )]))
            }
            "Page.bringToFront" => {
                let tab = self.find_tab_mut(target_id)?;
                let tid = tab.id.clone();
                self.active_target_id = Some(tid);
                Ok(JsonValue::empty_object())
            }
            "Runtime.addBinding" => {
                let name = params
                    .get("name")
                    .and_then(JsonValue::as_str)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        CdpError::invalid_params("missing or invalid 'name' string parameter")
                    })?;
                let tab = self.find_tab_mut(target_id)?;
                if let Some(page) = tab.page.as_mut()
                    && let Some(script) = page.script.as_mut()
                {
                    let escaped = JsonValue::from(name).to_json_string();
                    let stub = format!(
                        "if (typeof window[{escaped}] !== 'function') {{ window[{escaped}] = function() {{}}; }}"
                    );
                    let _ = script.evaluate(&mut page.document, &stub);
                }
                Ok(JsonValue::empty_object())
            }
            "SystemInfo.getProcessInfo" => {
                let procs = vec![JsonValue::obj([
                    ("type", JsonValue::from("browser")),
                    ("id", JsonValue::from(i64::from(std::process::id()))),
                    ("cpuTime", JsonValue::Number(0.0)),
                ])];
                Ok(JsonValue::obj([("processInfo", JsonValue::Array(procs))]))
            }
            "Performance.getMetrics" => {
                if target_id.is_some() {
                    let _ = self.find_tab_mut(target_id)?;
                }
                let mem = crate::process_memory().map_or(0_u64, |m| m.private_bytes as u64);
                Ok(JsonValue::obj([(
                    "metrics",
                    JsonValue::Array(vec![JsonValue::obj([
                        ("name", JsonValue::from("JSHeapUsedSize")),
                        ("value", JsonValue::from(mem as f64)),
                    ])]),
                )]))
            }
            "Network.getCookies" => {
                let now = crate::current_unix_seconds();
                let cookies_json: Vec<JsonValue> = if let Some(tid) = target_id {
                    let tab = self.find_tab_mut(Some(tid))?;
                    let jar = tab.session.fetcher().cookies();
                    collect_cdp_cookies(&jar, params, now)?
                } else if let Some(shared) = self.shared_session.as_ref() {
                    let jar = shared.fetcher().cookies();
                    collect_cdp_cookies(&jar, params, now)?
                } else {
                    Vec::new()
                };
                Ok(JsonValue::obj([(
                    "cookies",
                    JsonValue::Array(cookies_json),
                )]))
            }
            "Network.setCookie" => {
                let parsed = parse_cdp_cookie_param(params)?;
                let now = crate::current_unix_seconds();
                let cdp_params = parsed.as_params();
                let success = if let Some(tid) = target_id {
                    let tab = self.find_tab_mut(Some(tid))?;
                    tab.session.fetcher().cookies().set_cdp_cookie(&cdp_params, now)
                } else if let Some(shared) = self.shared_session.as_ref() {
                    shared.fetcher().cookies().set_cdp_cookie(&cdp_params, now)
                } else {
                    false
                };
                Ok(JsonValue::obj([("success", JsonValue::Bool(success))]))
            }
            "Network.setCookies" => {
                let arr = params
                    .get("cookies")
                    .and_then(JsonValue::as_array)
                    .ok_or_else(|| {
                        CdpError::invalid_params("missing array 'cookies' parameter")
                    })?;
                let mut parsed_list = Vec::with_capacity(arr.len());
                for item in arr {
                    parsed_list.push(parse_cdp_cookie_param(item)?);
                }
                let now = crate::current_unix_seconds();
                let mut all_ok = true;
                if let Some(tid) = target_id {
                    let tab = self.find_tab_mut(Some(tid))?;
                    let mut jar = tab.session.fetcher().cookies();
                    for item in &parsed_list {
                        if !jar.set_cdp_cookie(&item.as_params(), now) {
                            all_ok = false;
                        }
                    }
                } else if let Some(shared) = self.shared_session.as_ref() {
                    let mut jar = shared.fetcher().cookies();
                    for item in &parsed_list {
                        if !jar.set_cdp_cookie(&item.as_params(), now) {
                            all_ok = false;
                        }
                    }
                }
                if !all_ok {
                    return Err(CdpError::invalid_params("Invalid cookie fields"));
                }
                Ok(JsonValue::empty_object())
            }
            "Network.deleteCookies" => {
                let name = params
                    .get("name")
                    .and_then(JsonValue::as_str)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        CdpError::invalid_params("missing or invalid 'name' parameter")
                    })?;
                let parsed_url = match params.get("url").and_then(JsonValue::as_str) {
                    Some(raw) if !raw.is_empty() => Some(
                        Url::parse(raw, None)
                            .map_err(|_| CdpError::invalid_params("invalid 'url' parameter"))?,
                    ),
                    _ => None,
                };
                let domain = params.get("domain").and_then(JsonValue::as_str);
                let path = params.get("path").and_then(JsonValue::as_str);
                if let Some(tid) = target_id {
                    let tab = self.find_tab_mut(Some(tid))?;
                    tab.session
                        .fetcher()
                        .cookies()
                        .delete_cookies(name, parsed_url.as_ref(), domain, path);
                } else if let Some(shared) = self.shared_session.as_ref() {
                    shared
                        .fetcher()
                        .cookies()
                        .delete_cookies(name, parsed_url.as_ref(), domain, path);
                }
                Ok(JsonValue::empty_object())
            }
            "Network.setCacheDisabled" => {
                let disabled = params
                    .get("cacheDisabled")
                    .and_then(JsonValue::as_bool)
                    .ok_or_else(|| {
                        CdpError::invalid_params("missing boolean 'cacheDisabled' parameter")
                    })?;
                if let Some(tid) = target_id {
                    let tab = self.find_tab_mut(Some(tid))?;
                    tab.session.set_cache_disabled(disabled);
                } else {
                    for tab in &mut self.tabs {
                        tab.session.set_cache_disabled(disabled);
                    }
                }
                Ok(JsonValue::empty_object())
            }
            "Network.clearBrowserCache" => {
                if target_id.is_some() {
                    let _ = self.find_tab_mut(target_id)?;
                }
                if let Some(shared) = self.shared_session.as_ref() {
                    shared.fetcher().cache().clear();
                }
                for tab in &self.tabs {
                    tab.session.fetcher().cache().clear();
                }
                Ok(JsonValue::empty_object())
            }
            "Network.enable" => {
                if target_id.is_some() {
                    let tab = self.find_tab_mut(target_id)?;
                    tab.network_events_enabled = true;
                }
                Ok(JsonValue::empty_object())
            }
            "Network.disable" => {
                if target_id.is_some() {
                    let tab = self.find_tab_mut(target_id)?;
                    tab.network_events_enabled = false;
                }
                Ok(JsonValue::empty_object())
            }
            "Network.getResponseBody" => {
                let req_id = params
                    .get("requestId")
                    .and_then(|v| {
                        v.as_str()
                            .and_then(|s| s.parse::<u64>().ok())
                            .or_else(|| v.as_u64())
                    })
                    .ok_or_else(|| {
                        CdpError::invalid_params("missing or invalid 'requestId' parameter")
                    })?;
                let tab = self.find_tab_mut(target_id)?;
                let Some((_, body, is_b64)) = tab.response_bodies.iter().find(|(id, _, _)| *id == req_id)
                else {
                    return Err(CdpError::server_error(
                        "No resource with given identifier found",
                    ));
                };
                Ok(JsonValue::obj([
                    ("body", JsonValue::from(body.as_str())),
                    ("base64Encoded", JsonValue::Bool(*is_b64)),
                ]))
            }
            "Page.handleJavaScriptDialog" => {
                let accept = params
                    .get("accept")
                    .and_then(JsonValue::as_bool)
                    .ok_or_else(|| {
                        CdpError::invalid_params("missing boolean 'accept' parameter")
                    })?;
                let prompt_text = params
                    .get("promptText")
                    .and_then(JsonValue::as_str)
                    .map(str::to_owned);
                let policy = feather_runtime::DialogPolicy {
                    accept,
                    prompt_text,
                };
                let tab = self.find_tab_mut(target_id)?;
                if let Some(scripting) = tab.session.scripting.as_mut() {
                    scripting.dialog_policy = policy.clone();
                }
                if let Some(page) = tab.page.as_mut()
                    && let Some(script) = page.script.as_mut()
                {
                    script.set_dialog_policy(policy);
                }
                Ok(JsonValue::empty_object())
            }
            "Emulation.setTimezoneOverride" => {
                let raw_tz = params
                    .get("timezoneId")
                    .and_then(JsonValue::as_str)
                    .ok_or_else(|| {
                        CdpError::invalid_params("missing string 'timezoneId' parameter")
                    })?;
                let tz = if raw_tz.is_empty() {
                    None
                } else {
                    let canonical = crate::validate_timezone_id(raw_tz).ok_or_else(|| {
                        CdpError::invalid_params(format!("Invalid timezone ID: '{raw_tz}'"))
                    })?;
                    Some(canonical)
                };
                let tab = self.find_tab_mut(target_id)?;
                if let Some(s) = tab.session.scripting.as_mut() {
                    s.timezone_override = tz.clone();
                }
                if let Some(s) = tab.saved_scripting.as_mut() {
                    s.timezone_override = tz.clone();
                }
                if let Some(page) = tab.page.as_mut()
                    && let Some(script) = page.script.as_mut()
                {
                    script.set_timezone_override(tz);
                }
                Ok(JsonValue::empty_object())
            }
            "Emulation.setLocaleOverride" => {
                let locale = params
                    .get("locale")
                    .and_then(JsonValue::as_str)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                let tab = self.find_tab_mut(target_id)?;
                if let Some(s) = tab.session.scripting.as_mut() {
                    s.locale_override = locale.clone();
                }
                if let Some(s) = tab.saved_scripting.as_mut() {
                    s.locale_override = locale.clone();
                }
                if let Some(page) = tab.page.as_mut()
                    && let Some(script) = page.script.as_mut()
                {
                    script.set_locale_override(locale);
                }
                Ok(JsonValue::empty_object())
            }
            "Emulation.setGeolocationOverride" => {
                let geo = match (
                    params.get("latitude").and_then(JsonValue::as_f64),
                    params.get("longitude").and_then(JsonValue::as_f64),
                ) {
                    (Some(lat), Some(lon)) => {
                        if !lat.is_finite()
                            || !lon.is_finite()
                            || !(-90.0..=90.0).contains(&lat)
                            || !(-180.0..=180.0).contains(&lon)
                        {
                            return Err(CdpError::invalid_params(
                                "latitude must be in -90..=90 and longitude in -180..=180",
                            ));
                        }
                        let acc = params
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
                    (None, None) => None,
                    _ => {
                        return Err(CdpError::invalid_params(
                            "both 'latitude' and 'longitude' must be provided together",
                        ));
                    }
                };
                let tab = self.find_tab_mut(target_id)?;
                if let Some(s) = tab.session.scripting.as_mut() {
                    s.geolocation_override = geo;
                }
                if let Some(s) = tab.saved_scripting.as_mut() {
                    s.geolocation_override = geo;
                }
                if let Some(page) = tab.page.as_mut()
                    && let Some(script) = page.script.as_mut()
                {
                    script.set_geolocation_override(geo);
                }
                Ok(JsonValue::empty_object())
            }
            "Emulation.clearGeolocationOverride" => {
                let tab = self.find_tab_mut(target_id)?;
                if let Some(s) = tab.session.scripting.as_mut() {
                    s.geolocation_override = None;
                }
                if let Some(s) = tab.saved_scripting.as_mut() {
                    s.geolocation_override = None;
                }
                if let Some(page) = tab.page.as_mut()
                    && let Some(script) = page.script.as_mut()
                {
                    script.set_geolocation_override(None);
                }
                Ok(JsonValue::empty_object())
            }
            "Emulation.setEmulatedMedia" => {
                let media = params
                    .get("media")
                    .and_then(JsonValue::as_str)
                    .map(str::to_owned);
                let features = params
                    .get("features")
                    .and_then(JsonValue::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|item| {
                                let name = item.get("name").and_then(JsonValue::as_str)?;
                                let value = item
                                    .get("value")
                                    .and_then(JsonValue::as_str)
                                    .unwrap_or("");
                                Some((name.to_owned(), value.to_owned()))
                            })
                            .collect::<Vec<_>>()
                    });
                let tab = self.find_tab_mut(target_id)?;
                tab.options
                    .media
                    .apply_cdp(media.as_deref(), features.as_deref());
                if let Some(scripting) = tab.session.scripting.as_mut() {
                    scripting.emulated_media = tab.options.media;
                }
                if let Some(saved) = tab.saved_scripting.as_mut() {
                    saved.emulated_media = tab.options.media;
                }
                if let Some(page) = tab.page.as_mut()
                    && let Some(script) = page.script.as_mut()
                {
                    script.set_emulated_media(tab.options.media);
                }
                if tab.page.is_some() {
                    tab.rerender()?;
                }
                Ok(JsonValue::empty_object())
            }
            "Emulation.setScriptExecutionDisabled" => {
                let disabled = params
                    .get("value")
                    .and_then(JsonValue::as_bool)
                    .ok_or_else(|| {
                        CdpError::invalid_params("missing boolean 'value' parameter")
                    })?;
                let tab = self.find_tab_mut(target_id)?;
                tab.script_execution_disabled = disabled;
                if disabled {
                    if let Some(s) = tab.session.scripting.take() {
                        tab.saved_scripting = Some(s);
                    }
                } else if tab.session.scripting.is_none() {
                    tab.session.scripting = Some(
                        tab.saved_scripting
                            .take()
                            .unwrap_or_else(|| crate::Scripting {
                                viewport: (tab.options.width, tab.options.height),
                                emulated_media: tab.options.media,
                                ..crate::Scripting::default()
                            }),
                    );
                }
                if let Some(page) = tab.page.as_mut() {
                    page.scripting_enabled = !disabled && page.syntax == crate::Syntax::Html;
                    if let Some(script) = page.script.as_mut() {
                        script.set_script_execution_disabled(disabled);
                    }
                    tab.rerender()?;
                }
                Ok(JsonValue::empty_object())
            }
            "Network.setUserAgentOverride" | "Emulation.setUserAgentOverride" => {
                let user_agent = params
                    .get("userAgent")
                    .and_then(JsonValue::as_str)
                    .ok_or_else(|| {
                        CdpError::invalid_params("missing string 'userAgent' parameter")
                    })?
                    .to_owned();
                let accept_language = params
                    .get("acceptLanguage")
                    .and_then(JsonValue::as_str)
                    .map(str::to_owned);
                let platform = params
                    .get("platform")
                    .and_then(JsonValue::as_str)
                    .map(str::to_owned);
                let tab = self.find_tab_mut(target_id)?;
                tab.session.set_user_agent_override(
                    user_agent.clone(),
                    accept_language.clone(),
                    platform.clone(),
                );
                let effective_ua = if user_agent.is_empty() {
                    DEFAULT_USER_AGENT.to_owned()
                } else {
                    user_agent
                };
                if let Some(page) = tab.page.as_mut()
                    && let Some(script) = page.script.as_mut()
                {
                    script.set_user_agent_override(effective_ua, accept_language, platform);
                }
                Ok(JsonValue::empty_object())
            }
            "Network.setExtraHTTPHeaders"
            | "Network.setBypassServiceWorker"
            | "Network.emulateNetworkConditions"
            | "DOM.disable"
            | "Accessibility.enable"
            | "Accessibility.disable"
            | "DOMSnapshot.enable"
            | "DOMSnapshot.disable"
            | "Page.setInterceptFileChooserDialog"
            | "Page.setFontFamilies"
            | "Page.setFontSizes"
            | "Page.setAdBlockingEnabled"
            | "Emulation.setFocusEmulationEnabled"
            | "Emulation.setDefaultBackgroundColorOverride"
            | "Emulation.setTouchEmulationEnabled"
            | "Emulation.setEmitTouchEventsForMouse"
            | "Overlay.setInspectMode"
            | "CSS.enable"
            | "CSS.disable"
            | "Debugger.enable"
            | "Debugger.disable"
            | "Inspector.enable"
            | "Inspector.disable"
            | "Performance.enable"
            | "Performance.disable"
            | "Log.enable"
            | "Log.disable"
            | "Security.enable"
            | "Security.disable"
            | "Security.setIgnoreCertificateErrors"
            | "HeapProfiler.collectGarbage"
            | "Runtime.runIfWaitingForDebugger" => {
                if target_id.is_some() {
                    let _ = self.find_tab_mut(target_id)?;
                }
                Ok(JsonValue::empty_object())
            }
            "Network.clearBrowserCookies" => {
                if target_id.is_some() {
                    let _ = self.find_tab_mut(target_id)?;
                }
                if let Some(shared) = self.shared_session.as_ref() {
                    shared.fetcher().cookies().clear();
                }
                for tab in &self.tabs {
                    tab.session.fetcher().cookies().clear();
                }
                Ok(JsonValue::empty_object())
            }
            "Runtime.enable" => {
                let (tid, ctx_params) = {
                    let tab = self.find_tab_mut(target_id)?;
                    tab.runtime_events_enabled = true;
                    (tab.id.clone(), tab.execution_context_params())
                };
                self.emit_execution_context_created(&tid, ctx_params);
                Ok(JsonValue::empty_object())
            }
            "Runtime.disable" => {
                let tab = self.find_tab_mut(target_id)?;
                tab.runtime_events_enabled = false;
                Ok(JsonValue::empty_object())
            }
            "Runtime.releaseObject" => {
                let object_id = params
                    .get("objectId")
                    .and_then(JsonValue::as_str)
                    .ok_or_else(|| {
                        CdpError::invalid_params("missing string 'objectId' parameter")
                    })?;
                let tab = self.find_tab_mut(target_id)?;
                if let Some(page) = tab.page.as_mut()
                    && let Some(script) = page.script.as_mut()
                {
                    let _ = script.release_object(object_id);
                }
                Ok(JsonValue::empty_object())
            }
            "Runtime.releaseObjectGroup" => {
                let group = params
                    .get("objectGroup")
                    .and_then(JsonValue::as_str)
                    .ok_or_else(|| {
                        CdpError::invalid_params("missing string 'objectGroup' parameter")
                    })?;
                let tab = self.find_tab_mut(target_id)?;
                if let Some(page) = tab.page.as_mut()
                    && let Some(script) = page.script.as_mut()
                {
                    script.release_object_group(group);
                }
                Ok(JsonValue::empty_object())
            }
            "Runtime.callFunctionOn" => {
                let fn_decl = params
                    .get("functionDeclaration")
                    .and_then(JsonValue::as_str)
                    .ok_or_else(|| {
                        CdpError::invalid_params(
                            "missing or invalid 'functionDeclaration' parameter",
                        )
                    })?;
                let object_id = params
                    .get("objectId")
                    .and_then(JsonValue::as_str)
                    .map(str::to_owned);
                let arguments = crate::parse_cdp_call_arguments(params);
                let eval_opts = crate::parse_cdp_eval_options(params);
                let (eval_reply, nav_event, info_changed) = {
                    let tab = self.find_tab_mut(target_id)?;
                    if let Some(page) = tab.page.as_mut()
                        && page.script.is_none()
                        && page.syntax == crate::Syntax::Html
                    {
                        let scripting = tab
                            .session
                            .scripting
                            .clone()
                            .or_else(|| tab.saved_scripting.clone())
                            .unwrap_or_default();
                        page.script = tab.session.attach_script(
                            &page.url,
                            &scripting,
                            tab.interaction.forms.clone(),
                        );
                    }
                    let Some(page) = tab.page.as_mut() else {
                        return Err(CdpError::server_error("no document loaded"));
                    };
                    let Some(script) = page.script.as_mut() else {
                        return Err(CdpError::server_error("scripting unavailable"));
                    };
                    let outcome = script
                        .call_function_on(
                            &mut page.document,
                            fn_decl,
                            object_id.as_deref(),
                            &arguments,
                            eval_opts,
                        )
                        .map_err(CdpError::server_error)?;
                    let cdp_eval = settle_cdp_outcome_in_tab(script, &mut page.document, outcome)?;
                    script.run_due(&mut page.document, false);
                    let changed = script.changed(&page.document);
                    let sheets_changed = tab.session.refresh_sheets(page);
                    tab.interaction.sync(page);
                    let mut info_dirty = false;
                    if changed || sheets_changed {
                        tab.node_map = build_node_map(&page.document);
                        let new_title = title(&page.document).unwrap_or_default();
                        if new_title != tab.title {
                            tab.title = new_title;
                            info_dirty = true;
                        }
                        tab.rerender()?;
                    }
                    info_dirty |= tab.sync_script_url_and_history();
                    tab.emit_script_events();
                    (
                        crate::cdp_eval_result_to_json(&cdp_eval),
                        None::<(TargetInfo, bool, Option<(i64, JsonValue)>)>,
                        info_dirty.then(|| tab.target_info()),
                    )
                };
                if let Some((info, emit, transition)) = nav_event {
                    self.emit_after_navigation(&info, emit, transition);
                } else if let Some(info) = info_changed {
                    self.emit_target_info_changed(&info);
                }
                Ok(eval_reply)
            }
            "Runtime.evaluate" => {
                let expr = params
                    .get("expression")
                    .and_then(JsonValue::as_str)
                    .ok_or_else(|| {
                        CdpError::invalid_params("missing or invalid 'expression' parameter")
                    })?;
                let eval_opts = crate::parse_cdp_eval_options(params);
                let (eval_reply, nav_event, info_changed) = {
                    let tab = self.find_tab_mut(target_id)?;
                    // A page whose text has no script got no runtime when it
                    // loaded: it gets one now, as a complete document.
                    let history_len = tab.history.len();
                    let cur_scroll = tab.scroll;
                    let cur_containers = tab.container_scroll_pairs();
                    if let Some(page) = tab.page.as_mut()
                        && page.script.is_none()
                        && page.syntax == crate::Syntax::Html
                        && let Some(scripting) = tab.session.scripting.as_ref()
                    {
                        page.script = tab.session.attach_script(
                            &page.url,
                            scripting,
                            tab.interaction.forms.clone(),
                        );
                        if let Some(script) = page.script.as_mut() {
                            script.set_viewport((tab.options.width, tab.options.height));
                            script.set_history_length(history_len);
                            script.set_scroll_silent(
                                None,
                                (f64::from(cur_scroll.0), f64::from(cur_scroll.1)),
                            );
                            for &(node, (sx, sy)) in &cur_containers {
                                script.set_scroll_silent(
                                    Some(node),
                                    (f64::from(sx), f64::from(sy)),
                                );
                            }
                            if let Some(rendered) = tab.rendered.as_ref() {
                                script.sync_rendered(&page.document, rendered);
                            }
                            script.mark_drawn(&page.document);
                        }
                    }
                    // A page with scripts: the engine evaluates it.
                    let eval_out = if let Some(page) = tab.page.as_mut()
                        && let Some(script) = page.script.as_mut()
                    {
                        let outcome = script
                            .evaluate_cdp(&mut page.document, expr, eval_opts)
                            .map_err(CdpError::server_error)?;
                        let cdp_eval =
                            settle_cdp_outcome_in_tab(script, &mut page.document, outcome)?;
                        script.run_due(&mut page.document, false);
                        let changed = script.changed(&page.document);
                        let nav_url = script.take_navigation_request();
                        let submission = script.take_submission();
                        let history_req = script.take_history_request();
                        let sheets_changed = tab.session.refresh_sheets(page);
                        tab.interaction.sync(page);
                        let mut info_dirty = false;
                        if changed || sheets_changed {
                            tab.node_map = build_node_map(&page.document);
                            let new_title = title(&page.document).unwrap_or_default();
                            if new_title != tab.title {
                                tab.title = new_title;
                                info_dirty = true;
                            }
                        }
                        Some((
                            crate::cdp_eval_result_to_json(&cdp_eval),
                            changed,
                            sheets_changed,
                            nav_url,
                            submission,
                            history_req,
                            info_dirty,
                        ))
                    } else {
                        None
                    };

                    if let Some((
                        reply,
                        changed,
                        sheets_changed,
                        nav_url,
                        submission,
                        history_req,
                        mut info_dirty,
                    )) = eval_out
                    {
                        info_dirty |= tab.sync_script_url_and_history();
                        tab.emit_script_events();
                        let submission_target = submission.filter(|sub| {
                            tab.page
                                .as_ref()
                                .is_some_and(|p| crate::may_navigate(&p.url, &sub.url))
                        });
                        let nav_target = if submission_target.is_none() {
                            nav_url.and_then(|addr| {
                                let page = tab.page.as_ref()?;
                                let url = page.base.join(&addr).ok()?;
                                crate::may_navigate(&page.url, &url).then_some(url)
                            })
                        } else {
                            None
                        };

                        let old_ctx = tab.execution_context_id;
                        let mut navigated = false;
                        if let Some(sub) = submission_target {
                            if let Err(err) = tab.submit_and_render(&sub) {
                                if changed || sheets_changed {
                                    let _ = tab.rerender();
                                }
                                return Err(err);
                            }
                            navigated = true;
                        } else if let Some(url) = nav_target {
                            if !tab.try_same_document_fragment(&url)? {
                                if let Err(err) = tab.load_and_render(url.href(), false) {
                                    if changed || sheets_changed {
                                        let _ = tab.rerender();
                                    }
                                    return Err(err);
                                }
                                navigated = true;
                            } else {
                                info_dirty = true;
                            }
                        } else if let Some(delta) = history_req {
                            match tab.navigate_history_delta(delta) {
                                Ok(did) => navigated = did,
                                Err(err) => {
                                    if changed || sheets_changed {
                                        let _ = tab.rerender();
                                    }
                                    return Err(err);
                                }
                            }
                        }

                        if navigated {
                            tab.execution_context_id = tab.execution_context_id.saturating_add(1);
                            let transition = tab
                                .runtime_events_enabled
                                .then(|| (old_ctx, tab.execution_context_params()));
                            (
                                Some(reply),
                                Some((tab.target_info(), tab.page_events_enabled, transition)),
                                None,
                            )
                        } else {
                            if changed || sheets_changed {
                                tab.rerender()?;
                                if tab.sync_script_scrolls() {
                                    tab.repaint()?;
                                }
                            } else if tab.sync_script_scrolls() {
                                tab.repaint()?;
                            }
                            (
                                Some(reply),
                                None,
                                info_dirty.then(|| tab.target_info()),
                            )
                        }
                    } else {
                        (None, None, None)
                    }
                };
                if let Some((info, emit, transition)) = nav_event {
                    self.emit_after_navigation(&info, emit, transition);
                } else if let Some(info) = info_changed {
                    self.emit_target_info_changed(&info);
                }
                if let Some(reply) = eval_reply {
                    return Ok(reply);
                }
                let tab = self.find_tab_mut(target_id)?;
                let normalized = expr.trim().trim_end_matches(';').trim();
                let result = match normalized {
                    "document.title" => remote_string(&tab.title),
                    "location.href" | "window.location.href" | "document.URL" => {
                        remote_string(&tab.url)
                    }
                    "document.compatMode" => {
                        let mode = match tab.page.as_ref().map(|p| p.document.quirks_mode()) {
                            Some(QuirksMode::Quirks) => "BackCompat",
                            _ => "CSS1Compat",
                        };
                        remote_string(mode)
                    }
                    "document.readyState" => remote_string("complete"),
                    "window.innerWidth" => remote_number(f64::from(tab.options.width)),
                    "window.innerHeight" => remote_number(f64::from(tab.options.height)),
                    "window.devicePixelRatio" => remote_number(f64::from(tab.options.scale)),
                    _ => {
                        return Err(CdpError::server_error(
                            "JS runtime not yet wired into viewer",
                        ));
                    }
                };
                Ok(JsonValue::obj([("result", result)]))
            }
            _ => Err(CdpError::method_not_found(method)),
        }
    }
    fn next_script_wakeup(&self) -> Option<Duration> {
        self.tabs.iter().filter_map(TabState::script_wakeup).min()
    }

    /// Advances due timers, `fetch()` callbacks, and `requestAnimationFrame`
    /// callbacks across open CDP tabs even while no CDP command is arriving.
    fn tick_tabs(&mut self, waited: Duration) {
        let mut nav_events = Vec::new();
        let mut info_events = Vec::new();
        let threshold = waited.saturating_add(Duration::from_millis(3));
        for tab in &mut self.tabs {
            let Some(wakeup) = tab.script_wakeup() else {
                continue;
            };
            // Skip tabs whose next timer is still well in the future.
            if wakeup > threshold {
                continue;
            }
            let tick_out = if let Some(page) = tab.page.as_mut()
                && let Some(script) = page.script.as_mut()
            {
                let dirty = script.run_due(&mut page.document, true);
                let nav_url = script.take_navigation_request();
                let submission = script.take_submission();
                let history_req = script.take_history_request();
                let sheets_changed = tab.session.refresh_sheets(page);
                tab.interaction.sync(page);
                let mut info_dirty = false;
                if dirty || sheets_changed {
                    tab.node_map = build_node_map(&page.document);
                    let new_title = title(&page.document).unwrap_or_default();
                    if new_title != tab.title {
                        tab.title = new_title;
                        info_dirty = true;
                    }
                }
                Some((dirty, sheets_changed, nav_url, submission, history_req, info_dirty))
            } else {
                None
            };

            let Some((dirty, sheets_changed, nav_url, submission, history_req, mut info_dirty)) =
                tick_out
            else {
                continue;
            };
            info_dirty |= tab.sync_script_url_and_history();
            tab.emit_script_events();

            let submission_target = submission.filter(|sub| {
                tab.page
                    .as_ref()
                    .is_some_and(|p| crate::may_navigate(&p.url, &sub.url))
            });
            let nav_target = if submission_target.is_none() {
                nav_url.and_then(|addr| {
                    let page = tab.page.as_ref()?;
                    let url = page.base.join(&addr).ok()?;
                    crate::may_navigate(&page.url, &url).then_some(url)
                })
            } else {
                None
            };

            let old_ctx = tab.execution_context_id;
            let mut navigated = false;
            if let Some(sub) = submission_target {
                navigated = tab.submit_and_render(&sub).is_ok();
            } else if let Some(url) = nav_target {
                if tab.try_same_document_fragment(&url).unwrap_or(false) {
                    info_dirty = true;
                } else {
                    navigated = tab.load_and_render(url.href(), false).is_ok();
                }
            } else if let Some(delta) = history_req {
                navigated = tab.navigate_history_delta(delta).unwrap_or(false);
            }

            if navigated {
                tab.execution_context_id = tab.execution_context_id.saturating_add(1);
                let transition = tab
                    .runtime_events_enabled
                    .then(|| (old_ctx, tab.execution_context_params()));
                nav_events.push((tab.target_info(), tab.page_events_enabled, transition));
            } else {
                if dirty || sheets_changed {
                    let _ = tab.rerender();
                    if tab.sync_script_scrolls() {
                        let _ = tab.repaint();
                    }
                } else if tab.sync_script_scrolls() {
                    let _ = tab.repaint();
                }
                if info_dirty {
                    info_events.push(tab.target_info());
                }
            }
        }
        for (info, emit, transition) in nav_events {
            self.emit_after_navigation(&info, emit, transition);
        }
        for info in info_events {
            self.emit_target_info_changed(&info);
        }
    }
}

struct ParsedCdpCookie {
    name: String,
    value: String,
    url: Option<Url>,
    domain: Option<String>,
    path: Option<String>,
    secure: Option<bool>,
    http_only: bool,
    same_site: Option<SameSite>,
    expires: Option<i64>,
}

impl ParsedCdpCookie {
    fn as_params(&self) -> CdpCookieParams<'_> {
        CdpCookieParams {
            name: &self.name,
            value: &self.value,
            url: self.url.as_ref(),
            domain: self.domain.as_deref(),
            path: self.path.as_deref(),
            secure: self.secure,
            http_only: self.http_only,
            same_site: self.same_site,
            expires: self.expires,
        }
    }
}

fn parse_cdp_cookie_param(obj: &JsonValue) -> Result<ParsedCdpCookie, CdpError> {
    let name = obj
        .get("name")
        .and_then(JsonValue::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| CdpError::invalid_params("missing or invalid 'name' parameter"))?
        .to_owned();
    let value = obj
        .get("value")
        .and_then(JsonValue::as_str)
        .ok_or_else(|| CdpError::invalid_params("missing or invalid 'value' parameter"))?
        .to_owned();
    let url = match obj.get("url") {
        None | Some(JsonValue::Null) => None,
        Some(v) => {
            let raw = v
                .as_str()
                .ok_or_else(|| CdpError::invalid_params("'url' must be a string"))?;
            if raw.is_empty() {
                None
            } else {
                Some(
                    Url::parse(raw, None)
                        .map_err(|_| CdpError::invalid_params("invalid 'url' parameter"))?,
                )
            }
        }
    };
    let domain = match obj.get("domain") {
        None | Some(JsonValue::Null) => None,
        Some(v) => Some(
            v.as_str()
                .ok_or_else(|| CdpError::invalid_params("'domain' must be a string"))?
                .to_owned(),
        ),
    };
    let path = match obj.get("path") {
        None | Some(JsonValue::Null) => None,
        Some(v) => Some(
            v.as_str()
                .ok_or_else(|| CdpError::invalid_params("'path' must be a string"))?
                .to_owned(),
        ),
    };
    let secure = match obj.get("secure") {
        None | Some(JsonValue::Null) => None,
        Some(v) => Some(
            v.as_bool()
                .ok_or_else(|| CdpError::invalid_params("'secure' must be a boolean"))?,
        ),
    };
    let http_only = match obj.get("httpOnly") {
        None | Some(JsonValue::Null) => false,
        Some(v) => v
            .as_bool()
            .ok_or_else(|| CdpError::invalid_params("'httpOnly' must be a boolean"))?,
    };
    let same_site = match obj.get("sameSite") {
        None | Some(JsonValue::Null) => None,
        Some(v) => {
            let s = v
                .as_str()
                .ok_or_else(|| CdpError::invalid_params("'sameSite' must be a string"))?;
            if s.eq_ignore_ascii_case("strict") {
                Some(SameSite::Strict)
            } else if s.eq_ignore_ascii_case("lax") {
                Some(SameSite::Lax)
            } else if s.eq_ignore_ascii_case("none") {
                Some(SameSite::None)
            } else {
                return Err(CdpError::invalid_params("invalid 'sameSite' value"));
            }
        }
    };
    let expires = match obj.get("expires") {
        None | Some(JsonValue::Null) => None,
        Some(v) => {
            let n = v
                .as_f64()
                .filter(|f| f.is_finite())
                .ok_or_else(|| CdpError::invalid_params("'expires' must be a finite number"))?;
            if n < 0.0 {
                None
            } else {
                Some(n.floor() as i64)
            }
        }
    };
    Ok(ParsedCdpCookie {
        name,
        value,
        url,
        domain,
        path,
        secure,
        http_only,
        same_site,
        expires,
    })
}

fn cookie_to_cdp_json(c: &Cookie) -> JsonValue {
    let domain = if c.host_only {
        c.domain.clone()
    } else {
        format!(".{}", c.domain)
    };
    let same_site = match c.same_site {
        SameSite::Strict => "Strict",
        SameSite::Lax => "Lax",
        SameSite::None => "None",
    };
    let expires = c.expires.map_or(-1.0, |e| e as f64);
    let size = (c.name.len() + c.value.len()) as u64;
    JsonValue::obj([
        ("name", JsonValue::from(c.name.as_str())),
        ("value", JsonValue::from(c.value.as_str())),
        ("domain", JsonValue::from(domain)),
        ("path", JsonValue::from(c.path.as_str())),
        ("expires", JsonValue::from(expires)),
        ("size", JsonValue::from(size)),
        ("httpOnly", JsonValue::Bool(c.http_only)),
        ("secure", JsonValue::Bool(c.secure)),
        ("session", JsonValue::Bool(c.expires.is_none())),
        ("sameSite", JsonValue::from(same_site)),
    ])
}

fn collect_cdp_cookies(
    jar: &feather_fetch::CookieJar,
    params: &JsonValue,
    now: u64,
) -> Result<Vec<JsonValue>, CdpError> {
    if let Some(urls_val) = params.get("urls")
        && !matches!(urls_val, JsonValue::Null)
    {
        let Some(arr) = urls_val.as_array() else {
            return Err(CdpError::invalid_params(
                "'urls' must be an array of strings",
            ));
        };
        let mut seen = std::collections::HashSet::new();
        let mut out = Vec::new();
        for item in arr {
            let Some(raw) = item.as_str() else {
                return Err(CdpError::invalid_params("'urls' elements must be strings"));
            };
            let Ok(u) = Url::parse(raw, None) else {
                continue;
            };
            for c in jar.matching_cookies(&u, now) {
                let key = (c.name.clone(), c.domain.clone(), c.path.clone());
                if seen.insert(key) {
                    out.push(cookie_to_cdp_json(c));
                }
            }
        }
        return Ok(out);
    }
    Ok(jar
        .cookies()
        .iter()
        .filter(|c| !c.is_expired(now))
        .map(cookie_to_cdp_json)
        .collect())
}

fn run_engine_worker(
    rx: mpsc::Receiver<EngineRequest>,
    event_sink: Arc<OnceLock<EventSink>>,
    profile_dir: Option<PathBuf>,
    blocklist: Option<Arc<DomainBlocklist>>,
    fetch_hubs: Arc<Mutex<HashMap<String, Arc<crate::FetchInterceptHub>>>>,
) {
    let mut worker = EngineWorker::new(event_sink, profile_dir, blocklist, fetch_hubs);
    loop {
        let request = match worker.next_script_wakeup() {
            Some(wait) => {
                let started = Instant::now();
                match rx.recv_timeout(wait) {
                    Ok(req) => req,
                    Err(mpsc::RecvTimeoutError::Timeout) => {
                        worker.tick_tabs(started.elapsed());
                        continue;
                    }
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }
            }
            None => match rx.recv() {
                Ok(req) => req,
                Err(_) => break,
            },
        };
        match request {
            EngineRequest::ListTargets { reply } => {
                let _ = reply.send(worker.list_targets());
            }
            EngineRequest::CreateTarget { url, reply } => {
                let _ = reply.send(worker.create_target(&url));
            }
            EngineRequest::CloseTarget { target_id, reply } => {
                let _ = reply.send(worker.close_target(&target_id));
            }
            EngineRequest::ActivateTarget { target_id, reply } => {
                let _ = reply.send(worker.activate_target(&target_id));
            }
            EngineRequest::ActiveTarget { reply } => {
                let _ = reply.send(worker.active_target_id.clone());
            }
            EngineRequest::DispatchCommand {
                target_id,
                method,
                params,
                reply,
            } => {
                let _ = reply.send(worker.dispatch(target_id.as_deref(), &method, &params));
            }
            EngineRequest::Shutdown => break,
        }
    }
    worker.save_profile_if_configured();
    // Drop all tabs (and their feather_gfx Surface/FontLibrary/Image handles)
    // explicitly before this thread exits COM cleanly.
    worker.tabs.clear();
}

// =========================================================================
// Helpers
// =========================================================================

/// The modifier keys of a CDP input event (`modifiers`: Alt 1, Ctrl 2,
/// Meta 4, Shift 8).
fn cdp_modifiers(params: &JsonValue) -> Modifiers {
    let bits = params
        .get("modifiers")
        .and_then(JsonValue::as_i64)
        .unwrap_or(0);
    Modifiers {
        alt: bits & 1 != 0,
        ctrl: bits & 2 != 0,
        meta: bits & 4 != 0,
        shift: bits & 8 != 0,
    }
}

/// The virtual-key code of a DOM `key` value, for events that do not give
/// `windowsVirtualKeyCode`.
fn virtual_key(name: &str) -> Option<u32> {
    Some(match name {
        "Backspace" => key::BACKSPACE,
        "Tab" => key::TAB,
        "Enter" => key::ENTER,
        "Escape" => key::ESCAPE,
        " " => key::SPACE,
        "PageUp" => key::PAGE_UP,
        "PageDown" => key::PAGE_DOWN,
        "End" => key::END,
        "Home" => key::HOME,
        "ArrowLeft" => key::LEFT,
        "ArrowUp" => key::UP,
        "ArrowRight" => key::RIGHT,
        "ArrowDown" => key::DOWN,
        "Delete" => key::DELETE,
        "a" | "A" => key::A,
        _ => return None,
    })
}

fn build_node_map(document: &Document) -> HashMap<u32, NodeId> {
    let mut map = HashMap::new();
    let root = document.root();
    map.insert(root.get(), root);
    for node in descendants(document, root) {
        map.insert(node.get(), node);
    }
    map
}

fn quad_json(x0: f32, y0: f32, x1: f32, y1: f32) -> JsonValue {
    JsonValue::Array(vec![
        JsonValue::from(f64::from(x0)),
        JsonValue::from(f64::from(y0)),
        JsonValue::from(f64::from(x1)),
        JsonValue::from(f64::from(y0)),
        JsonValue::from(f64::from(x1)),
        JsonValue::from(f64::from(y1)),
        JsonValue::from(f64::from(x0)),
        JsonValue::from(f64::from(y1)),
    ])
}

fn settle_cdp_outcome_in_tab(
    script: &mut PageScript,
    doc: &mut Document,
    outcome: crate::CdpEvalOutcome,
) -> Result<crate::CdpEvalResult, CdpError> {
    match outcome {
        crate::CdpEvalOutcome::Ready { result, exception } => {
            Ok(crate::CdpEvalResult { result, exception })
        }
        crate::CdpEvalOutcome::Pending(pending_id) => {
            let deadline = Instant::now() + Duration::from_secs(10);
            let mut settled = None;
            for _ in 0..2_000 {
                script.run_due(doc, false);
                if let Some(res) = script.poll_cdp_promise(doc, pending_id) {
                    settled = Some(res);
                    break;
                }
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    break;
                }
                let wait = script
                    .wakeup()
                    .map_or(Duration::from_millis(5), |d| d.min(Duration::from_millis(10)))
                    .min(remaining);
                if !wait.is_zero() {
                    thread::sleep(wait);
                }
            }
            match settled {
                Some(Ok((result, exception))) => Ok(crate::CdpEvalResult { result, exception }),
                Some(Err(err)) => Err(CdpError::server_error(err)),
                None => {
                    script.cancel_cdp_promise(pending_id);
                    Ok(crate::CdpEvalResult {
                        result: crate::CdpRemoteObject::undefined(),
                        exception: Some("Promise did not settle within timeout".to_owned()),
                    })
                }
            }
        }
    }
}

fn remote_string(value: &str) -> JsonValue {
    JsonValue::obj([
        ("type", JsonValue::from("string")),
        ("value", JsonValue::from(value)),
    ])
}

fn remote_number(value: f64) -> JsonValue {
    JsonValue::obj([
        ("type", JsonValue::from("number")),
        ("value", JsonValue::from(value)),
    ])
}

fn capture_surface_png(surface: &feather_gfx::Surface) -> Result<Vec<u8>, CdpError> {
    surface
        .encode_png()
        .map_err(|e| CdpError::internal_error(format!("failed to encode PNG screenshot: {e}")))
}

/// Iteratively serializes a [`Document`] subtree rooted at `root` into a CDP
/// `DOM.Node` JSON object without recursion.
fn resolve_tab_target_node(tab: &TabState, params: &JsonValue) -> Result<NodeId, CdpError> {
    if let Some(oid) = params.get("objectId").and_then(JsonValue::as_str) {
        let node = tab
            .page
            .as_ref()
            .and_then(|p| p.script.as_ref())
            .and_then(|s| s.object_to_node(oid))
            .ok_or_else(|| CdpError::invalid_params("Object does not refer to a DOM node"))?;
        return Ok(node);
    }
    let node_id = params
        .get("nodeId")
        .or_else(|| params.get("backendNodeId"))
        .and_then(JsonValue::as_i64)
        .ok_or_else(|| {
            CdpError::invalid_params(
                "Either nodeId, backendNodeId, or objectId must be specified",
            )
        })?;
    u32::try_from(node_id)
        .ok()
        .and_then(|raw| tab.node_map.get(&raw).copied().or_else(|| NodeId::from_raw(raw)))
        .ok_or_else(|| CdpError::invalid_params("No node with given id found"))
}

fn serialize_dom_tree(
    document: &Document,
    root: NodeId,
    document_url: &str,
    base_url: &str,
    max_depth: usize,
) -> JsonValue {
    serialize_dom_tree_with_options(document, root, document_url, base_url, max_depth, false)
}

fn serialize_dom_tree_with_options(
    document: &Document,
    root: NodeId,
    document_url: &str,
    base_url: &str,
    max_depth: usize,
    pierce: bool,
) -> JsonValue {
    struct Frame {
        node: NodeId,
        depth: usize,
        next_child: Option<NodeId>,
        children: Vec<JsonValue>,
        child_count: usize,
        shadow_roots: Vec<JsonValue>,
        shadow_pushed: bool,
    }

    impl Frame {
        fn new(document: &Document, node: NodeId, depth: usize) -> Self {
            Self {
                node,
                depth,
                next_child: document.first_child(node),
                children: Vec::new(),
                child_count: 0,
                shadow_roots: Vec::new(),
                shadow_pushed: false,
            }
        }
    }

    let mut stack = vec![Frame::new(document, root, 0)];
    let mut serialized_nodes = 1usize;

    loop {
        enum NextPush {
            Child(NodeId, usize),
            Shadow(NodeId, usize),
            Done,
        }
        let next_push = {
            let Some(top) = stack.last_mut() else {
                return JsonValue::empty_object();
            };
            let mut action = NextPush::Done;
            while let Some(child) = top.next_child {
                top.next_child = document.next_sibling(child);
                top.child_count += 1;
                if top.depth < max_depth && serialized_nodes < MAX_DOM_SERIALIZE_NODES {
                    serialized_nodes += 1;
                    action = NextPush::Child(child, top.depth + 1);
                    break;
                }
            }
            if matches!(action, NextPush::Done)
                && pierce
                && !top.shadow_pushed
                && top.depth < max_depth
                && serialized_nodes < MAX_DOM_SERIALIZE_NODES
            {
                top.shadow_pushed = true;
                if let Some(sr) = document.shadow_root(top.node) {
                    serialized_nodes += 1;
                    action = NextPush::Shadow(sr, top.depth + 1);
                }
            }
            action
        };

        match next_push {
            NextPush::Child(child, depth) => {
                stack.push(Frame::new(document, child, depth));
                continue;
            }
            NextPush::Shadow(sr, depth) => {
                stack.push(Frame::new(document, sr, depth));
                continue;
            }
            NextPush::Done => {}
        }

        let Some(done) = stack.pop() else {
            return JsonValue::empty_object();
        };
        let mut node_json = build_dom_node_json(
            document,
            done.node,
            document_url,
            base_url,
            done.child_count,
            done.children,
            done.depth < max_depth,
        );
        if !done.shadow_roots.is_empty() {
            node_json.set("shadowRoots", JsonValue::Array(done.shadow_roots));
        }

        if let Some(parent) = stack.last_mut() {
            if document.is_shadow_root(done.node) {
                parent.shadow_roots.push(node_json);
            } else {
                parent.children.push(node_json);
            }
        } else {
            return node_json;
        }
    }
}

fn build_dom_node_json(
    document: &Document,
    node: NodeId,
    document_url: &str,
    base_url: &str,
    child_count: usize,
    children: Vec<JsonValue>,
    include_children: bool,
) -> JsonValue {
    let id = i64::from(node.get());
    let kind = document.kind(node);

    let (node_type, node_name, local_name, node_value): (i64, String, String, String) = match kind {
        NodeKind::Element => {
            let local = document
                .element_name(node)
                .map(|en| document.atom_str(en.local))
                .unwrap_or("");
            let qualified = match document.element_prefix(node) {
                Some(prefix) => format!("{prefix}:{local}"),
                None => local.to_owned(),
            };
            let name = if document.known_namespace(node) == Some(Namespace::Html) {
                qualified.to_ascii_uppercase()
            } else {
                qualified
            };
            (1, name, local.to_owned(), String::new())
        }
        NodeKind::Text => (
            3,
            "#text".to_owned(),
            String::new(),
            document.text(node).unwrap_or("").to_owned(),
        ),
        NodeKind::ProcessingInstruction => {
            let (target, data) = document
                .processing_instruction(node)
                .map(|pi| (pi.target.to_string(), pi.data.to_string()))
                .unwrap_or_default();
            (7, target, String::new(), data)
        }
        NodeKind::Comment => (
            8,
            "#comment".to_owned(),
            String::new(),
            document.comment(node).unwrap_or("").to_owned(),
        ),
        NodeKind::Document => (9, "#document".to_owned(), String::new(), String::new()),
        NodeKind::Doctype => {
            let name = document
                .doctype(node)
                .map(|dt| dt.name.to_string())
                .unwrap_or_default();
            (10, name, String::new(), String::new())
        }
        NodeKind::DocumentFragment => (
            11,
            "#document-fragment".to_owned(),
            String::new(),
            String::new(),
        ),
    };

    let mut obj = JsonValue::obj([
        ("nodeId", JsonValue::from(id)),
        ("backendNodeId", JsonValue::from(id)),
        ("nodeType", JsonValue::from(node_type)),
        ("nodeName", JsonValue::from(node_name)),
        ("localName", JsonValue::from(local_name)),
        ("nodeValue", JsonValue::from(node_value)),
    ]);

    match kind {
        NodeKind::Document => {
            obj.set("documentURL", JsonValue::from(document_url));
            obj.set("baseURL", JsonValue::from(base_url));
            obj.set("xmlVersion", JsonValue::from(""));
            obj.set("childNodeCount", JsonValue::from(child_count));
            if include_children {
                obj.set("children", JsonValue::Array(children));
            }
        }
        NodeKind::DocumentFragment => {
            obj.set("childNodeCount", JsonValue::from(child_count));
            if include_children {
                obj.set("children", JsonValue::Array(children));
            }
        }
        NodeKind::Element => {
            let mut attrs = Vec::new();
            for attr in document.attributes(node) {
                let local = document.atom_str(attr.name);
                let attr_name = match document.attr_prefix(attr) {
                    Some(prefix) => format!("{prefix}:{local}"),
                    None => local.to_owned(),
                };
                attrs.push(JsonValue::from(attr_name));
                attrs.push(JsonValue::from(document.attr_value(attr)));
            }
            obj.set("attributes", JsonValue::Array(attrs));
            obj.set("childNodeCount", JsonValue::from(child_count));
            if include_children && (!children.is_empty() || child_count == 0) {
                obj.set("children", JsonValue::Array(children));
            }
        }
        NodeKind::Doctype => {
            if let Some(dt) = document.doctype(node) {
                obj.set("publicId", JsonValue::from(dt.public_id.as_ref()));
                obj.set("systemId", JsonValue::from(dt.system_id.as_ref()));
            }
        }
        _ => {}
    }

    obj
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    let mut out = String::new();
    for (count, ch) in text.chars().enumerate() {
        if count >= max_chars {
            break;
        }
        out.push(ch);
    }
    out
}

fn find_attr_value<'a>(document: &'a Document, node: NodeId, name: &str) -> Option<&'a str> {
    document
        .attributes(node)
        .iter()
        .find(|attr| {
            document.attr_prefix(attr).is_none()
                && document.atom_str(attr.name).eq_ignore_ascii_case(name)
        })
        .map(|attr| document.attr_value(attr))
}

fn has_attr(document: &Document, node: NodeId, name: &str) -> bool {
    find_attr_value(document, node, name).is_some()
}

/// Iteratively collects trimmed accessible text inside `root` (bounded by node
/// and character caps) without recursion.
fn collect_accessible_text(document: &Document, root: NodeId, max_chars: usize) -> String {
    let mut out = String::new();
    let mut stack = vec![root];
    let mut visited = 0usize;

    while let Some(node) = stack.pop() {
        visited += 1;
        if visited > 256 || out.chars().count() >= max_chars {
            break;
        }
        match document.kind(node) {
            NodeKind::Text => {
                let piece = document.text(node).unwrap_or("").trim();
                if !piece.is_empty() {
                    if !out.is_empty() {
                        out.push(' ');
                    }
                    let remaining = max_chars.saturating_sub(out.chars().count());
                    out.push_str(&truncate_chars(piece, remaining));
                }
            }
            NodeKind::Element => {
                if node != root {
                    let local = document
                        .element_name(node)
                        .map(|en| document.atom_str(en.local))
                        .unwrap_or("");
                    if matches!(
                        local,
                        "script" | "style" | "noscript" | "template" | "head" | "title"
                    ) || find_attr_value(document, node, "aria-hidden")
                        .is_some_and(|v| v.eq_ignore_ascii_case("true"))
                        || has_attr(document, node, "hidden")
                    {
                        continue;
                    }
                }
                let mut child = document.last_child(node);
                while let Some(c) = child {
                    stack.push(c);
                    child = document.prev_sibling(c);
                }
            }
            NodeKind::Document | NodeKind::DocumentFragment => {
                let mut child = document.last_child(node);
                while let Some(c) = child {
                    stack.push(c);
                    child = document.prev_sibling(c);
                }
            }
            _ => {}
        }
    }
    out
}

fn ax_role_for_element(document: &Document, node: NodeId, local: &str) -> (&'static str, Option<i64>) {
    let heading_level = match local {
        "h1" => Some(1),
        "h2" => Some(2),
        "h3" => Some(3),
        "h4" => Some(4),
        "h5" => Some(5),
        "h6" => Some(6),
        _ => None,
    };
    let role = match local {
        "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => "heading",
        "a" if has_attr(document, node, "href") => "link",
        "button" => "button",
        "input" => match find_attr_value(document, node, "type")
            .unwrap_or("text")
            .trim()
            .to_ascii_lowercase()
            .as_str()
        {
            "button" | "submit" | "reset" => "button",
            "checkbox" => "checkbox",
            "radio" => "radio",
            _ => "textbox",
        },
        "textarea" => "textbox",
        "select" => "combobox",
        "img" => "image",
        "nav" => "navigation",
        "main" => "main",
        "header" => "banner",
        "footer" => "contentinfo",
        "form" => "form",
        "ul" | "ol" => "list",
        "li" => "listitem",
        "p" => "paragraph",
        "table" => "table",
        "tr" => "row",
        "th" => "columnheader",
        "td" => "cell",
        "article" => "article",
        "section" => "region",
        _ => "generic",
    };
    (role, heading_level)
}

/// Iteratively constructs CDP `Accessibility.AXNode` objects from the live DOM.
fn build_full_ax_tree(document: &Document, page_title: &str, max_depth: usize) -> Vec<JsonValue> {
    struct AxEntry {
        backend_id: i64,
        parent_idx: Option<usize>,
        role: String,
        name: String,
        heading_level: Option<i64>,
        child_indices: Vec<usize>,
    }

    let mut entries: Vec<AxEntry> = Vec::new();
    let mut stack: Vec<(NodeId, Option<usize>, usize)> = vec![(document.root(), None, 0)];

    while let Some((node, parent_idx, depth)) = stack.pop() {
        if entries.len() >= MAX_AX_NODES {
            break;
        }
        match document.kind(node) {
            NodeKind::Document => {
                let idx = entries.len();
                entries.push(AxEntry {
                    backend_id: i64::from(node.get()),
                    parent_idx: None,
                    role: "RootWebArea".to_owned(),
                    name: truncate_chars(page_title.trim(), 256),
                    heading_level: None,
                    child_indices: Vec::new(),
                });
                if depth < max_depth {
                    let mut child = document.last_child(node);
                    while let Some(c) = child {
                        stack.push((c, Some(idx), depth + 1));
                        child = document.prev_sibling(c);
                    }
                }
            }
            NodeKind::Element => {
                let local = document
                    .element_name(node)
                    .map(|en| document.atom_str(en.local))
                    .unwrap_or("");
                if matches!(
                    local,
                    "head" | "meta" | "link" | "style" | "script" | "noscript" | "title" | "template"
                ) {
                    continue;
                }
                if has_attr(document, node, "hidden")
                    || find_attr_value(document, node, "aria-hidden")
                        .is_some_and(|v| v.eq_ignore_ascii_case("true"))
                {
                    continue;
                }
                if local == "input"
                    && find_attr_value(document, node, "type")
                        .is_some_and(|t| t.trim().eq_ignore_ascii_case("hidden"))
                {
                    continue;
                }

                let explicit_role = find_attr_value(document, node, "role")
                    .map(str::trim)
                    .filter(|r| !r.is_empty());
                let (default_role, heading_level) = ax_role_for_element(document, node, local);
                let role = explicit_role.unwrap_or(default_role).to_owned();

                let name = if let Some(label) = find_attr_value(document, node, "aria-label")
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    truncate_chars(label, 256)
                } else if local == "img" {
                    truncate_chars(find_attr_value(document, node, "alt").unwrap_or("").trim(), 256)
                } else if local == "input" {
                    let v = find_attr_value(document, node, "value")
                        .or_else(|| find_attr_value(document, node, "placeholder"))
                        .or_else(|| find_attr_value(document, node, "title"))
                        .unwrap_or("");
                    truncate_chars(v.trim(), 256)
                } else if matches!(
                    local,
                    "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "a" | "button" | "label"
                ) {
                    collect_accessible_text(document, node, 256)
                } else {
                    truncate_chars(
                        find_attr_value(document, node, "title").unwrap_or("").trim(),
                        256,
                    )
                };

                let idx = entries.len();
                entries.push(AxEntry {
                    backend_id: i64::from(node.get()),
                    parent_idx,
                    role,
                    name,
                    heading_level,
                    child_indices: Vec::new(),
                });
                if let Some(p) = parent_idx {
                    entries[p].child_indices.push(idx);
                }

                if depth < max_depth {
                    let mut child = document.last_child(node);
                    while let Some(c) = child {
                        stack.push((c, Some(idx), depth + 1));
                        child = document.prev_sibling(c);
                    }
                }
            }
            NodeKind::Text => {
                let text = document.text(node).unwrap_or("").trim();
                if text.is_empty() {
                    continue;
                }
                let idx = entries.len();
                entries.push(AxEntry {
                    backend_id: i64::from(node.get()),
                    parent_idx,
                    role: "StaticText".to_owned(),
                    name: truncate_chars(text, 512),
                    heading_level: None,
                    child_indices: Vec::new(),
                });
                if let Some(p) = parent_idx {
                    entries[p].child_indices.push(idx);
                }
            }
            NodeKind::DocumentFragment => {
                if depth < max_depth {
                    let mut child = document.last_child(node);
                    while let Some(c) = child {
                        stack.push((c, parent_idx, depth + 1));
                        child = document.prev_sibling(c);
                    }
                }
            }
            _ => {}
        }
    }

    entries
        .iter()
        .enumerate()
        .map(|(idx, entry)| {
            let child_ids: Vec<JsonValue> = entry
                .child_indices
                .iter()
                .map(|c| JsonValue::from((c + 1).to_string()))
                .collect();
            let mut obj = JsonValue::obj([
                ("nodeId", JsonValue::from((idx + 1).to_string())),
                ("ignored", JsonValue::Bool(false)),
                (
                    "role",
                    JsonValue::obj([
                        ("type", JsonValue::from("role")),
                        ("value", JsonValue::from(entry.role.as_str())),
                    ]),
                ),
                (
                    "name",
                    JsonValue::obj([
                        ("type", JsonValue::from("computedString")),
                        ("value", JsonValue::from(entry.name.as_str())),
                    ]),
                ),
                ("backendDOMNodeId", JsonValue::from(entry.backend_id)),
                ("childIds", JsonValue::Array(child_ids)),
            ]);
            if let Some(p) = entry.parent_idx {
                obj.set("parentId", JsonValue::from((p + 1).to_string()));
            }
            if let Some(level) = entry.heading_level {
                obj.set(
                    "properties",
                    JsonValue::Array(vec![JsonValue::obj([
                        ("name", JsonValue::from("level")),
                        (
                            "value",
                            JsonValue::obj([
                                ("type", JsonValue::from("integer")),
                                ("value", JsonValue::from(level)),
                            ]),
                        ),
                    ])]),
                );
            }
            obj
        })
        .collect()
}

/// Iteratively constructs a CDP `DOMSnapshot.captureSnapshot` payload from the
/// live DOM and computed layout boxes.
fn build_dom_snapshot(
    document: &Document,
    rendered: Option<&Rendered>,
    document_url: &str,
    base_url: &str,
    page_title: &str,
    frame_id: &str,
    computed_styles: &[String],
) -> JsonValue {
    struct StringTable {
        strings: Vec<String>,
        map: HashMap<String, i64>,
    }

    impl StringTable {
        fn new() -> Self {
            Self {
                strings: Vec::new(),
                map: HashMap::new(),
            }
        }

        fn intern(&mut self, value: &str) -> i64 {
            if let Some(&idx) = self.map.get(value) {
                return idx;
            }
            let idx = self.strings.len() as i64;
            let owned = value.to_owned();
            self.map.insert(owned.clone(), idx);
            self.strings.push(owned);
            idx
        }
    }

    let mut table = StringTable::new();
    let doc_url_idx = table.intern(document_url);
    let title_idx = table.intern(page_title);
    let empty_idx = table.intern("");
    let encoding_idx = table.intern("UTF-8");
    let frame_id_idx = table.intern(frame_id);
    let base_url_idx = table.intern(base_url);

    let mut parent_index: Vec<JsonValue> = Vec::new();
    let mut node_type: Vec<JsonValue> = Vec::new();
    let mut node_name: Vec<JsonValue> = Vec::new();
    let mut node_value: Vec<JsonValue> = Vec::new();
    let mut backend_node_id: Vec<JsonValue> = Vec::new();
    let mut node_attributes: Vec<JsonValue> = Vec::new();

    let mut layout_node_index: Vec<JsonValue> = Vec::new();
    let mut layout_bounds: Vec<JsonValue> = Vec::new();
    let mut layout_text: Vec<JsonValue> = Vec::new();
    let mut layout_styles: Vec<JsonValue> = Vec::new();

    let mut stack: Vec<(NodeId, i64, usize)> = vec![(document.root(), -1, 0)];

    while let Some((node, parent_idx, depth)) = stack.pop() {
        if parent_index.len() >= MAX_SNAPSHOT_NODES {
            break;
        }
        let cur_idx = parent_index.len() as i64;
        let kind = document.kind(node);
        let (nt, name_str, val_str): (i64, String, String) = match kind {
            NodeKind::Element => {
                let local = document
                    .element_name(node)
                    .map(|en| document.atom_str(en.local))
                    .unwrap_or("");
                let qualified = match document.element_prefix(node) {
                    Some(prefix) => format!("{prefix}:{local}"),
                    None => local.to_owned(),
                };
                let name = if document.known_namespace(node) == Some(Namespace::Html) {
                    qualified.to_ascii_uppercase()
                } else {
                    qualified
                };
                (1, name, String::new())
            }
            NodeKind::Text => (
                3,
                "#text".to_owned(),
                document.text(node).unwrap_or("").to_owned(),
            ),
            NodeKind::ProcessingInstruction => {
                let (t, d) = document
                    .processing_instruction(node)
                    .map(|pi| (pi.target.to_string(), pi.data.to_string()))
                    .unwrap_or_default();
                (7, t, d)
            }
            NodeKind::Comment => (
                8,
                "#comment".to_owned(),
                document.comment(node).unwrap_or("").to_owned(),
            ),
            NodeKind::Document => (9, "#document".to_owned(), String::new()),
            NodeKind::Doctype => {
                let name = document
                    .doctype(node)
                    .map(|dt| dt.name.to_string())
                    .unwrap_or_default();
                (10, name, String::new())
            }
            NodeKind::DocumentFragment => (11, "#document-fragment".to_owned(), String::new()),
        };

        let name_idx = table.intern(&name_str);
        let val_idx = table.intern(&val_str);
        parent_index.push(JsonValue::from(parent_idx));
        node_type.push(JsonValue::from(nt));
        node_name.push(JsonValue::from(name_idx));
        node_value.push(JsonValue::from(val_idx));
        backend_node_id.push(JsonValue::from(i64::from(node.get())));

        let mut attr_pairs = Vec::new();
        if kind == NodeKind::Element {
            for attr in document.attributes(node) {
                let local = document.atom_str(attr.name);
                let attr_name = match document.attr_prefix(attr) {
                    Some(prefix) => format!("{prefix}:{local}"),
                    None => local.to_owned(),
                };
                let k_idx = table.intern(&attr_name);
                let v_idx = table.intern(document.attr_value(attr));
                attr_pairs.push(JsonValue::from(k_idx));
                attr_pairs.push(JsonValue::from(v_idx));
            }
        }
        node_attributes.push(JsonValue::Array(attr_pairs));

        if let Some(rend) = rendered
            && let Some(rect) = rend.layout.border_box(node)
        {
            layout_node_index.push(JsonValue::from(cur_idx));
            layout_bounds.push(JsonValue::Array(vec![
                JsonValue::from(f64::from(rect.x)),
                JsonValue::from(f64::from(rect.y)),
                JsonValue::from(f64::from(rect.width)),
                JsonValue::from(f64::from(rect.height)),
            ]));
            layout_text.push(JsonValue::from(if kind == NodeKind::Text {
                val_idx
            } else {
                empty_idx
            }));
            let style_row: Vec<JsonValue> = computed_styles
                .iter()
                .map(|_| JsonValue::from(empty_idx))
                .collect();
            layout_styles.push(JsonValue::Array(style_row));
        }

        if depth < MAX_SNAPSHOT_DEPTH {
            let mut child = document.last_child(node);
            while let Some(c) = child {
                stack.push((c, cur_idx, depth + 1));
                child = document.prev_sibling(c);
            }
        }
    }

    let doc_snapshot = JsonValue::obj([
        ("documentURL", JsonValue::from(doc_url_idx)),
        ("title", JsonValue::from(title_idx)),
        ("baseURL", JsonValue::from(base_url_idx)),
        ("contentLanguage", JsonValue::from(empty_idx)),
        ("encodingName", JsonValue::from(encoding_idx)),
        ("publicId", JsonValue::from(empty_idx)),
        ("systemId", JsonValue::from(empty_idx)),
        ("frameId", JsonValue::from(frame_id_idx)),
        (
            "nodes",
            JsonValue::obj([
                ("parentIndex", JsonValue::Array(parent_index)),
                ("nodeType", JsonValue::Array(node_type)),
                ("nodeName", JsonValue::Array(node_name)),
                ("nodeValue", JsonValue::Array(node_value)),
                ("backendNodeId", JsonValue::Array(backend_node_id)),
                ("attributes", JsonValue::Array(node_attributes)),
            ]),
        ),
        (
            "layout",
            JsonValue::obj([
                ("nodeIndex", JsonValue::Array(layout_node_index)),
                ("bounds", JsonValue::Array(layout_bounds)),
                ("text", JsonValue::Array(layout_text)),
                ("styles", JsonValue::Array(layout_styles)),
            ]),
        ),
        (
            "textBoxes",
            JsonValue::obj([
                ("layoutIndex", JsonValue::Array(Vec::new())),
                ("bounds", JsonValue::Array(Vec::new())),
                ("start", JsonValue::Array(Vec::new())),
                ("length", JsonValue::Array(Vec::new())),
            ]),
        ),
    ]);

    let strings_json: Vec<JsonValue> = table.strings.into_iter().map(JsonValue::from).collect();
    JsonValue::obj([
        ("documents", JsonValue::Array(vec![doc_snapshot])),
        ("strings", JsonValue::Array(strings_json)),
    ])
}
