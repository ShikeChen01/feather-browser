//! Live Chrome DevTools Protocol (CDP) backend driving the real Feather engine.
//!
//! Because [`feather_gfx`] (`Surface`, `FontLibrary`, `Image`) is single-threaded
//! and binds COM resources to its owning thread, [`ViewerCdpBackend`] runs a
//! dedicated engine worker thread that exclusively owns all [`BrowserSession`],
//! [`Page`], [`RenderCache`], and [`Rendered`] tab state. Multi-threaded CDP
//! HTTP/WebSocket handlers in [`feather_cdp`] forward commands to the worker
//! over a channel and wait synchronously for the JSON-RPC response.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, mpsc};
use std::thread::{self, JoinHandle};
use std::time::Instant;

use feather_cdp::{
    BrowserVersion, CdpBackend, CdpError, CdpServer, CdpServerConfig, EventSink, JsonValue,
    ServerHandle, TargetInfo,
};
use feather_dom::{Document, Namespace, NodeId, NodeKind, QuirksMode};
use feather_url::Url;

use crate::interact::{Action, Interaction, Key, Modifiers, Outcome, Pointer, PointerKind, hit_at, key};
use crate::{
    BrowserSession, MAX_HISTORY, Page, PageScript, RenderCache, RenderOptions, Rendered, descendants,
    title,
};

const DEFAULT_USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) Feather/0.1";
const ABOUT_BLANK_DATA_URL: &str =
    "data:text/html;charset=utf-8,<!doctype html><html><head></head><body></body></html>";

/// Maximum concurrent page targets (tabs) allowed in a CDP session.
const MAX_CDP_TABS: usize = 64;

/// Maximum DOM tree depth serialized by `DOM.getDocument`.
/// Each DOM level adds two JSON nesting levels (node object + `children` array),
/// keeping output strictly below `feather_cdp::MAX_JSON_DEPTH` (128).
const MAX_DOM_SERIALIZE_DEPTH: usize = 48;

/// Maximum total DOM nodes serialized in a single `DOM.getDocument` response.
const MAX_DOM_SERIALIZE_NODES: usize = 10_000;

static SCREENSHOT_SEQ: AtomicU64 = AtomicU64::new(1);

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
}

impl ViewerCdpBackend {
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
}

impl CdpBackend for ViewerCdpBackend {
    fn browser_version(&self) -> BrowserVersion {
        BrowserVersion {
            protocol_version: "1.3".to_owned(),
            product: "Feather/0.1.0".to_owned(),
            revision: "@feather-viewer".to_owned(),
            user_agent: DEFAULT_USER_AGENT.to_owned(),
            js_version: "none".to_owned(),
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

    fn dispatch_command(
        &self,
        target_id: Option<&str>,
        method: &str,
        params: &JsonValue,
    ) -> Result<JsonValue, CdpError> {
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
    let event_sink = Arc::new(OnceLock::new());
    let worker_sink = Arc::clone(&event_sink);
    let (tx, rx) = mpsc::channel::<EngineRequest>();

    let worker = thread::Builder::new()
        .name("feather-viewer-cdp-engine".to_owned())
        .spawn(move || run_engine_worker(rx, worker_sink))
        .map_err(|e| format!("failed to spawn viewer CDP engine worker: {e}"))?;

    let backend = Arc::new(ViewerCdpBackend {
        tx: Mutex::new(Some(tx)),
        closed: AtomicBool::new(false),
    });

    // Create and load the initial page target before accepting TCP clients.
    let start_url = initial_url.unwrap_or("about:blank");
    if let Err(err) = backend.create_target(start_url) {
        backend.shutdown_worker();
        let _ = worker.join();
        return Err(format!("failed to open initial CDP target '{start_url}': {err}"));
    }

    let backend_dyn: Arc<dyn CdpBackend> = backend.clone();
    let server = match CdpServer::start(backend_dyn, CdpServerConfig::with_port(port)) {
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
    scroll: (f32, f32),
    history: Vec<HistoryEntry>,
    history_index: Option<usize>,
    next_history_id: u64,
    loader_seq: u64,
    /// Hover, press, focus and form state driven by `Input.*` events.
    interaction: Interaction,
}

impl TabState {
    fn new(id: String) -> Result<Self, CdpError> {
        let session = BrowserSession::new(DEFAULT_USER_AGENT)
            .map_err(|e| CdpError::internal_error(format!("failed to create session: {e}")))?;
        Ok(Self {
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
            scroll: (0.0, 0.0),
            history: Vec::new(),
            history_index: None,
            next_history_id: 1,
            loader_seq: 0,
            interaction: Interaction::new(),
        })
    }

    fn target_info(&self) -> TargetInfo {
        TargetInfo::page(self.id.clone(), self.title.clone(), self.url.clone())
    }

    fn load_and_render(&mut self, raw_url: &str, is_reload: bool) -> Result<(), CdpError> {
        let trimmed = raw_url.trim();
        let is_blank = trimmed.is_empty() || trimmed.eq_ignore_ascii_case("about:blank");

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
        } else if is_reload {
            match self.session.reload() {
                Some(res) => res
                    .map_err(|e| CdpError::server_error(format!("reload failed: {e}")))?,
                None => self
                    .session
                    .navigate(trimmed)
                    .map_err(|e| CdpError::server_error(format!("navigation failed: {e}")))?,
            }
        } else {
            self.session
                .navigate(trimmed)
                .map_err(|e| CdpError::server_error(format!("navigation failed: {e}")))?
        };
        self.install(page, is_blank, is_reload)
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
        self.install(page, false, false)
    }

    /// Draws a page just loaded and makes it the tab's page.
    fn install(&mut self, mut page: Page, is_blank: bool, is_reload: bool) -> Result<(), CdpError> {
        let mut cache = RenderCache::new();
        let interaction = Interaction::for_page(&page);
        let rendered = self
            .session
            .render_interactive(&page, &self.options, &mut cache, &interaction, None)
            .map_err(|e| CdpError::internal_error(format!("render failed: {e}")))?;

        let final_url = if is_blank {
            "about:blank".to_owned()
        } else {
            page.url.href().to_owned()
        };
        let page_title = title(&page.document).unwrap_or_default();
        let node_map = build_node_map(&page.document);

        if !is_reload {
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
        } else if let Some(idx) = self.history_index
            && let Some(entry) = self.history.get_mut(idx)
        {
            entry.url = final_url.clone();
            entry.title = page_title.clone();
        }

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
        self.interaction = interaction;
        self.loader_seq = self.loader_seq.saturating_add(1);
        Ok(())
    }

    /// Paints the tab's picture at its scroll position.
    fn repaint(&mut self) -> Result<(), CdpError> {
        if let Some(rendered) = self.rendered.as_mut() {
            rendered
                .layout
                .paint_with_scrolls(&mut rendered.surface, self.scroll, &[])
                .map_err(|e| CdpError::internal_error(format!("repaint failed: {e}")))?;
        }
        Ok(())
    }

    /// What is at viewport point `(x, y)`.
    fn hit(&self, x: f32, y: f32) -> crate::Hit {
        match (self.page.as_ref(), self.rendered.as_ref()) {
            (Some(page), Some(rendered)) => {
                hit_at(&page.document, &rendered.layout, x, y, self.scroll, &[])
            }
            _ => crate::Hit::default(),
        }
    }

    /// Draws the page again if `outcome` changed how it looks, then
    /// follows the link or sends the form it asked for. Returns whether a
    /// new page was loaded.
    fn apply(&mut self, outcome: Outcome) -> Result<bool, CdpError> {
        if let (Some(page), Some(rendered)) = (self.page.as_mut(), self.rendered.as_mut()) {
            let redrawn = self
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
            if redrawn {
                if let Some(script) = page.script.as_mut() {
                    script.mark_drawn(&page.document);
                }
                let max_y = (rendered.layout.size().1 - self.options.height as f32).max(0.0);
                self.scroll.1 = self.scroll.1.clamp(0.0, max_y);
                if self.scroll != (0.0, 0.0) {
                    self.repaint()?;
                }
            }
        }
        match outcome.action {
            Action::None => Ok(false),
            Action::Navigate(url) => {
                self.load_and_render(url.href(), false)?;
                Ok(true)
            }
            Action::Submit(submission) => {
                self.submit_and_render(&submission)?;
                Ok(true)
            }
        }
    }

    fn rerender(&mut self) -> Result<(), CdpError> {
        let Some(page) = self.page.as_ref() else {
            return Ok(());
        };
        let mut rendered = self
            .session
            .render_interactive(page, &self.options, &mut self.cache, &self.interaction, None)
            .map_err(|e| CdpError::internal_error(format!("render failed: {e}")))?;
        let max_y = (rendered.layout.size().1 - self.options.height as f32).max(0.0);
        self.scroll.1 = self.scroll.1.clamp(0.0, max_y);
        if self.scroll != (0.0, 0.0) {
            rendered
                .layout
                .paint_with_scrolls(&mut rendered.surface, self.scroll, &[])
                .map_err(|e| CdpError::internal_error(format!("repaint failed: {e}")))?;
        }
        self.rendered = Some(rendered);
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

struct EngineWorker {
    tabs: Vec<TabState>,
    event_sink: Arc<OnceLock<EventSink>>,
    started_at: Instant,
}

impl EngineWorker {
    fn new(event_sink: Arc<OnceLock<EventSink>>) -> Self {
        Self {
            tabs: Vec::new(),
            event_sink,
            started_at: Instant::now(),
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
            let id = random_target_id();
            if !self.tabs.iter().any(|tab| tab.id == id) {
                break id;
            }
        };
        let mut tab = TabState::new(id)?;
        tab.load_and_render(url, false)?;
        let info = tab.target_info();
        self.tabs.push(tab);
        Ok(info)
    }

    fn close_target(&mut self, target_id: &str) -> Result<bool, CdpError> {
        let before = self.tabs.len();
        self.tabs.retain(|t| t.id != target_id);
        Ok(self.tabs.len() != before)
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
            "Page.navigate" => {
                let url = params
                    .get("url")
                    .and_then(JsonValue::as_str)
                    .ok_or_else(|| CdpError::invalid_params("missing or invalid 'url' parameter"))?;
                let (tid, loader_id, emit) = {
                    let tab = self.find_tab_mut(target_id)?;
                    tab.load_and_render(url, false)?;
                    (
                        tab.id.clone(),
                        format!("loader-{}", tab.loader_seq),
                        tab.page_events_enabled,
                    )
                };
                self.emit_load_event(&tid, emit);
                Ok(JsonValue::obj([
                    ("frameId", JsonValue::from(tid)),
                    ("loaderId", JsonValue::from(loader_id)),
                ]))
            }
            "Page.reload" => {
                let (tid, emit) = {
                    let tab = self.find_tab_mut(target_id)?;
                    let current = tab.url.clone();
                    tab.load_and_render(&current, true)?;
                    (tab.id.clone(), tab.page_events_enabled)
                };
                self.emit_load_event(&tid, emit);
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
                };
                tab.rerender()?;
                Ok(JsonValue::empty_object())
            }
            "Emulation.clearDeviceMetricsOverride" => {
                let tab = self.find_tab_mut(target_id)?;
                tab.options = RenderOptions::default();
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

                let bx0 = rect.x;
                let by0 = rect.y;
                let bx1 = rect.x + rect.width;
                let by1 = rect.y + rect.height;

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
                        let (navigated, tid, emit) = {
                            let tab = self.find_tab_mut(target_id)?;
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
                            (navigated, tab.id.clone(), tab.page_events_enabled)
                        };
                        if navigated {
                            self.emit_load_event(&tid, emit);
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
                        let (navigated, tid, emit) = {
                            let tab = self.find_tab_mut(target_id)?;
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
                                && let Some(rendered) = tab.rendered.as_mut()
                            {
                                let max_y =
                                    (rendered.layout.size().1 - tab.options.height as f32).max(0.0);
                                let next_y = (tab.scroll.1 + delta_y).clamp(0.0, max_y);
                                if (next_y - tab.scroll.1).abs() > 0.001 {
                                    tab.scroll.1 = next_y;
                                    rendered
                                        .layout
                                        .paint_with_scrolls(&mut rendered.surface, tab.scroll, &[])
                                        .map_err(|e| {
                                            CdpError::internal_error(format!("repaint failed: {e}"))
                                        })?;
                                    if let Some(page) = tab.page.as_mut() {
                                        tab.interaction.scrolled(page, None, tab.scroll);
                                    }
                                }
                            }
                            (navigated, tab.id.clone(), tab.page_events_enabled)
                        };
                        if navigated {
                            self.emit_load_event(&tid, emit);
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
                let (navigated, tid, emit) = {
                    let tab = self.find_tab_mut(target_id)?;
                    let mut navigated = false;
                    if matches!(event_type, "keyDown" | "rawKeyDown")
                        && (vk.is_some() || input.key.is_some())
                        && let Some(page) = tab.page.as_mut()
                    {
                        let (outcome, _) = tab.interaction.key(page, &input);
                        navigated = tab.apply(outcome)?;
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
                    (navigated, tab.id.clone(), tab.page_events_enabled)
                };
                if navigated {
                    self.emit_load_event(&tid, emit);
                }
                Ok(JsonValue::empty_object())
            }
            "Runtime.enable" => {
                let _ = self.find_tab_mut(target_id)?;
                Ok(JsonValue::empty_object())
            }
            "Runtime.evaluate" => {
                let expr = params
                    .get("expression")
                    .and_then(JsonValue::as_str)
                    .ok_or_else(|| {
                        CdpError::invalid_params("missing or invalid 'expression' parameter")
                    })?;
                let tab = self.find_tab_mut(target_id)?;
                // A page whose text has no script got no runtime when it
                // loaded: it gets one now, as a complete document.
                if let Some(page) = tab.page.as_mut()
                    && page.script.is_none()
                    && page.syntax == crate::Syntax::Html
                    && let Some(scripting) = tab.session.scripting.as_ref()
                {
                    page.script =
                        PageScript::attach(&page.url, scripting, tab.interaction.forms.clone());
                }
                // A page with scripts: the engine evaluates it.
                if let Some(page) = tab.page.as_mut()
                    && let Some(script) = page.script.as_mut()
                {
                    let evaluation = script.evaluate(&mut page.document, expr);
                    script.run_due(&mut page.document, false);
                    let changed = script.changed(&page.document);
                    if changed {
                        script.mark_drawn(&page.document);
                        tab.interaction.sync(page);
                        tab.node_map = build_node_map(&page.document);
                        tab.title = title(&page.document).unwrap_or_default();
                        tab.rerender()?;
                    }
                    return Ok(evaluation_json(&evaluation));
                }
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
}

fn run_engine_worker(rx: mpsc::Receiver<EngineRequest>, event_sink: Arc<OnceLock<EventSink>>) {
    let mut worker = EngineWorker::new(event_sink);
    while let Ok(request) = rx.recv() {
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
    // Drop all tabs (and their feather_gfx Surface/FontLibrary/Image handles)
    // explicitly before this thread exits COM cleanly.
    worker.tabs.clear();
}

// =========================================================================
// Helpers
// =========================================================================

/// A target id nobody can guess: 128 bits from two randomly keyed hashers
/// (as Chrome's are, 32 hexadecimal digits).
fn random_target_id() -> String {
    use std::collections::hash_map::RandomState;
    use std::hash::{BuildHasher, Hasher};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_nanos());
    let half = |salt: u64| {
        let mut hasher = RandomState::new().build_hasher();
        hasher.write_u64(seq);
        hasher.write_u128(nanos);
        hasher.write_u64(salt);
        hasher.finish()
    };
    format!("{:016X}{:016X}", half(1), half(2))
}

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

/// A `Runtime.evaluate` answer: a `RemoteObject` and, if it threw,
/// `exceptionDetails`.
fn evaluation_json(evaluation: &feather_runtime::Evaluation) -> JsonValue {
    if let Some(exception) = &evaluation.exception {
        let thrown = JsonValue::obj([
            ("type", JsonValue::from("object")),
            ("subtype", JsonValue::from("error")),
            ("description", JsonValue::from(exception.as_str())),
        ]);
        return JsonValue::obj([
            ("result", thrown.clone()),
            (
                "exceptionDetails",
                JsonValue::obj([
                    ("exceptionId", JsonValue::from(1)),
                    ("text", JsonValue::from(format!("Uncaught {exception}"))),
                    ("lineNumber", JsonValue::from(0)),
                    ("columnNumber", JsonValue::from(0)),
                    ("exception", thrown),
                ]),
            ),
        ]);
    }
    let result = match evaluation.kind.as_str() {
        "string" => remote_string(&evaluation.text),
        "number" => {
            let n = evaluation.number.unwrap_or(f64::NAN);
            if n.is_finite() {
                JsonValue::obj([
                    ("type", JsonValue::from("number")),
                    ("value", JsonValue::from(n)),
                    ("description", JsonValue::from(evaluation.text.as_str())),
                ])
            } else {
                JsonValue::obj([
                    ("type", JsonValue::from("number")),
                    ("unserializableValue", JsonValue::from(evaluation.text.as_str())),
                    ("description", JsonValue::from(evaluation.text.as_str())),
                ])
            }
        }
        "boolean" => JsonValue::obj([
            ("type", JsonValue::from("boolean")),
            ("value", JsonValue::from(evaluation.boolean.unwrap_or(false))),
        ]),
        "undefined" => JsonValue::obj([("type", JsonValue::from("undefined"))]),
        "object" if evaluation.text == "null" => JsonValue::obj([
            ("type", JsonValue::from("object")),
            ("subtype", JsonValue::from("null")),
            ("value", JsonValue::Null),
        ]),
        kind => JsonValue::obj([
            ("type", JsonValue::from(kind)),
            ("description", JsonValue::from(evaluation.text.as_str())),
        ]),
    };
    JsonValue::obj([("result", result)])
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

struct TempFileGuard {
    path: PathBuf,
}

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

fn capture_surface_png(surface: &feather_gfx::Surface) -> Result<Vec<u8>, CdpError> {
    let seq = SCREENSHOT_SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let guard = TempFileGuard {
        path: std::env::temp_dir().join(format!("feather-cdp-shot-{pid}-{seq}.png")),
    };
    surface
        .save_png(&guard.path)
        .map_err(|e| CdpError::internal_error(format!("failed to encode PNG screenshot: {e}")))?;
    std::fs::read(&guard.path)
        .map_err(|e| CdpError::internal_error(format!("failed to read PNG screenshot: {e}")))
}

/// Iteratively serializes a [`Document`] subtree rooted at `root` into a CDP
/// `DOM.Node` JSON object without recursion.
fn serialize_dom_tree(
    document: &Document,
    root: NodeId,
    document_url: &str,
    base_url: &str,
    max_depth: usize,
) -> JsonValue {
    struct Frame {
        node: NodeId,
        depth: usize,
        next_child: Option<NodeId>,
        children: Vec<JsonValue>,
        child_count: usize,
    }

    impl Frame {
        fn new(document: &Document, node: NodeId, depth: usize) -> Self {
            Self {
                node,
                depth,
                next_child: document.first_child(node),
                children: Vec::new(),
                child_count: 0,
            }
        }
    }

    let mut stack = vec![Frame::new(document, root, 0)];
    let mut serialized_nodes = 1usize;

    loop {
        let push_child = {
            let Some(top) = stack.last_mut() else {
                return JsonValue::empty_object();
            };
            let mut next_to_push = None;
            while let Some(child) = top.next_child {
                top.next_child = document.next_sibling(child);
                top.child_count += 1;
                if top.depth < max_depth && serialized_nodes < MAX_DOM_SERIALIZE_NODES {
                    serialized_nodes += 1;
                    next_to_push = Some((child, top.depth + 1));
                    break;
                }
            }
            next_to_push
        };

        if let Some((child, depth)) = push_child {
            stack.push(Frame::new(document, child, depth));
            continue;
        }

        let Some(done) = stack.pop() else {
            return JsonValue::empty_object();
        };
        let node_json = build_dom_node_json(
            document,
            done.node,
            document_url,
            base_url,
            done.child_count,
            done.children,
            done.depth < max_depth,
        );

        if let Some(parent) = stack.last_mut() {
            parent.children.push(node_json);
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
