//! Live Chrome DevTools Protocol (CDP) bridge for `--engine feather`.
//!
//! Serves `127.0.0.1:<port>` via [`feather_cdp::CdpServer`] in both:
//! - **Windowed mode** (`--engine feather --remote-debugging-port <port>`):
//!   drives Feather's live sandboxed tabs without ever exposing the WebView2
//!   toolbar (`is_exposed() == false`), and without passing
//!   `--remote-debugging-port` to WebView2.
//! - **Headless mode** (`--engine feather --headless --remote-debugging-port <port>`):
//!   runs sandboxed `feather-viewer.exe --content-worker` tabs with no GUI
//!   window, exiting cleanly on `Browser.close` or `--close-after-ms`.

use std::collections::{HashMap, HashSet};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, mpsc};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use feather_cdp::{
    BrowserVersion, CdpBackend, CdpError, CdpServer, CdpServerConfig, EventSink, JsonValue,
    ServerHandle, TargetInfo, base64_encode, random_target_id,
};
use feather_fetch::{CdpCookieParams, Cookie, SameSite, Url};
use feather_viewer::{
    BrokerError, ConsoleLogEntry, DialogRecord, ExceptionRecord, Modifiers, NetworkLogEntry,
    PausedRequestInfo, PointerKind, key,
};
use tao::event_loop::EventLoopProxy;

use crate::Ev;
use crate::feather_tab::{
    FEATHER_USER_AGENT, FeatherProfile, FeatherTab, FeatherTabHandle, FeatherTabObserver,
};

const MAX_CDP_TABS: usize = 64;
const MAX_NEW_DOC_SCRIPTS: usize = 128;
const DEFAULT_VIEWPORT_WIDTH: u32 = 1024;
const DEFAULT_VIEWPORT_HEIGHT: u32 = 768;

/// Default `browserContextId` advertised on page targets so Playwright's
/// `CRBrowser._onAttachedToTarget` attaches pages to its default context.
pub const DEFAULT_BROWSER_CONTEXT_ID: &str = "00000000000000000000000000000001";

fn page_target_info(
    target_id: impl Into<String>,
    title: impl Into<String>,
    url: impl Into<String>,
) -> TargetInfo {
    let mut info = TargetInfo::page(target_id, title, url);
    info.browser_context_id = Some(DEFAULT_BROWSER_CONTEXT_ID.to_owned());
    info
}

/// Requests sent from the CDP server threads to the windowed `App` event loop
/// for tab-strip structural operations (never used for per-tab page commands).
#[derive(Debug)]
pub enum CdpUiRequest {
    CreateTarget {
        url: String,
        reply: mpsc::SyncSender<Result<(TargetInfo, FeatherTabHandle), CdpError>>,
    },
    CloseTarget {
        target_id: String,
        reply: mpsc::SyncSender<Result<bool, CdpError>>,
    },
    ActivateTarget {
        target_id: String,
        reply: mpsc::SyncSender<Result<(), CdpError>>,
    },
    EnsureLoaded {
        target_id: String,
        reply: mpsc::SyncSender<Result<FeatherTabHandle, CdpError>>,
    },
    BrowserClose,
}

/// Entry registered by windowed `App` for each user tab (NEVER the toolbar!).
#[derive(Clone)]
pub struct WindowedTargetEntry {
    pub info: TargetInfo,
    pub handle: Option<FeatherTabHandle>,
}

/// Shared tab snapshot table kept in sync by windowed `App` so `list_targets`
/// and page-level CDP commands never block on the Win32 UI thread.
#[derive(Default)]
pub struct WindowedTargetRegistry {
    entries: Mutex<Vec<WindowedTargetEntry>>,
}

impl WindowedTargetRegistry {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    pub fn sync_entries(&self, next: Vec<WindowedTargetEntry>) {
        let mut guard = self
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *guard = next;
    }

    fn list_targets(&self) -> Vec<TargetInfo> {
        self.entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .map(|e| e.info.clone())
            .collect()
    }

    fn find(&self, target_id: &str) -> Option<WindowedTargetEntry> {
        self.entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .find(|e| e.info.target_id == target_id)
            .cloned()
    }
}

trait TargetStore: Send + Sync + 'static {
    fn list_targets(&self) -> Vec<TargetInfo>;
    fn create_target(&self, url: &str) -> Result<(TargetInfo, FeatherTabHandle), CdpError>;
    fn close_target(&self, target_id: &str) -> Result<bool, CdpError>;
    fn activate_target(&self, target_id: &str) -> Result<(), CdpError>;
    fn resolve_tab(&self, target_id: &str) -> Result<FeatherTabHandle, CdpError>;
    fn target_info(&self, target_id: &str) -> Option<TargetInfo>;
    fn all_handles(&self) -> Vec<FeatherTabHandle>;
    fn worker_pids(&self) -> Vec<u32>;
    fn on_browser_close(&self) {}
    fn shutdown_all(&self) {}
}

struct WindowedTargetStore {
    proxy: EventLoopProxy<Ev>,
    registry: Arc<WindowedTargetRegistry>,
    protocol_states: Arc<Mutex<HashMap<String, TargetProtocolState>>>,
    event_sink: Arc<OnceLock<EventSink>>,
    started_at: Instant,
}

impl WindowedTargetStore {
    fn attach_observer(&self, target_id: &str, handle: &FeatherTabHandle) {
        let obs = Arc::new(CdpTabObserver {
            target_id: target_id.to_owned(),
            protocol_states: Arc::clone(&self.protocol_states),
            event_sink: Arc::clone(&self.event_sink),
            started_at: self.started_at,
        });
        handle.set_cdp_observer(Some(obs));
    }
}

impl TargetStore for WindowedTargetStore {
    fn list_targets(&self) -> Vec<TargetInfo> {
        self.registry.list_targets()
    }

    fn create_target(&self, url: &str) -> Result<(TargetInfo, FeatherTabHandle), CdpError> {
        let target_url = if url.trim().is_empty() {
            "about:blank"
        } else {
            url.trim()
        };
        let (reply, rx) = mpsc::sync_channel(1);
        self.proxy
            .send_event(Ev::Cdp(CdpUiRequest::CreateTarget {
                url: target_url.to_owned(),
                reply,
            }))
            .map_err(|_| CdpError::server_error("browser window event loop closed"))?;
        let (mut info, handle) = rx
            .recv()
            .map_err(|_| CdpError::internal_error("browser window dropped CreateTarget reply"))??;
        self.attach_observer(&info.target_id, &handle);
        let snap = handle.snapshot();
        let meta = handle
            .navigate_sync(
                target_url,
                snap.width.max(1),
                snap.height.max(1),
                snap.scale,
            )
            .map_err(map_broker_err)?;
        info.url = meta.url;
        info.title = meta.title;
        Ok((info, handle))
    }

    fn close_target(&self, target_id: &str) -> Result<bool, CdpError> {
        let (reply, rx) = mpsc::sync_channel(1);
        self.proxy
            .send_event(Ev::Cdp(CdpUiRequest::CloseTarget {
                target_id: target_id.to_owned(),
                reply,
            }))
            .map_err(|_| CdpError::server_error("browser window event loop closed"))?;
        rx.recv()
            .map_err(|_| CdpError::internal_error("browser window dropped CloseTarget reply"))?
    }

    fn activate_target(&self, target_id: &str) -> Result<(), CdpError> {
        let (reply, rx) = mpsc::sync_channel(1);
        self.proxy
            .send_event(Ev::Cdp(CdpUiRequest::ActivateTarget {
                target_id: target_id.to_owned(),
                reply,
            }))
            .map_err(|_| CdpError::server_error("browser window event loop closed"))?;
        rx.recv()
            .map_err(|_| CdpError::internal_error("browser window dropped ActivateTarget reply"))?
    }

    fn resolve_tab(&self, target_id: &str) -> Result<FeatherTabHandle, CdpError> {
        if let Some(entry) = self.registry.find(target_id)
            && let Some(handle) = entry.handle
        {
            self.attach_observer(target_id, &handle);
            return Ok(handle);
        }
        let (reply, rx) = mpsc::sync_channel(1);
        self.proxy
            .send_event(Ev::Cdp(CdpUiRequest::EnsureLoaded {
                target_id: target_id.to_owned(),
                reply,
            }))
            .map_err(|_| CdpError::server_error("browser window event loop closed"))?;
        let handle = rx
            .recv()
            .map_err(|_| CdpError::internal_error("browser window dropped EnsureLoaded reply"))??;
        self.attach_observer(target_id, &handle);
        Ok(handle)
    }

    fn target_info(&self, target_id: &str) -> Option<TargetInfo> {
        self.registry.find(target_id).map(|e| e.info)
    }

    fn all_handles(&self) -> Vec<FeatherTabHandle> {
        self.registry
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .filter_map(|e| e.handle.clone())
            .collect()
    }

    fn worker_pids(&self) -> Vec<u32> {
        self.registry
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .filter_map(|e| e.handle.as_ref().map(FeatherTabHandle::pid))
            .filter(|&pid| pid != 0)
            .collect()
    }

    fn on_browser_close(&self) {
        let _ = self.proxy.send_event(Ev::Cdp(CdpUiRequest::BrowserClose));
    }
}

struct HeadlessTabEntry {
    id: String,
    tab: FeatherTab,
}

struct HeadlessState {
    tabs: Vec<HeadlessTabEntry>,
    active_id: Option<String>,
    next_tab_num: u32,
}

struct HeadlessTargetStore {
    profile: Arc<FeatherProfile>,
    protocol_states: Arc<Mutex<HashMap<String, TargetProtocolState>>>,
    event_sink: Arc<OnceLock<EventSink>>,
    started_at: Instant,
    state: Mutex<HeadlessState>,
}

impl HeadlessTargetStore {
    fn new(
        profile: Arc<FeatherProfile>,
        protocol_states: Arc<Mutex<HashMap<String, TargetProtocolState>>>,
        event_sink: Arc<OnceLock<EventSink>>,
        started_at: Instant,
    ) -> Self {
        Self {
            profile,
            protocol_states,
            event_sink,
            started_at,
            state: Mutex::new(HeadlessState {
                tabs: Vec::new(),
                active_id: None,
                next_tab_num: 1,
            }),
        }
    }

    fn info_for(entry: &HeadlessTabEntry) -> TargetInfo {
        let snap = entry.tab.snapshot();
        let url = if snap.url.is_empty() {
            "about:blank".to_owned()
        } else {
            snap.url
        };
        page_target_info(entry.id.clone(), snap.title, url)
    }
}

impl TargetStore for HeadlessTargetStore {
    fn list_targets(&self) -> Vec<TargetInfo> {
        let guard = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.tabs.iter().map(Self::info_for).collect()
    }

    fn create_target(&self, url: &str) -> Result<(TargetInfo, FeatherTabHandle), CdpError> {
        let (tab_num, target_id) = {
            let mut guard = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if guard.tabs.len() >= MAX_CDP_TABS {
                return Err(CdpError::server_error(
                    "maximum number of open targets reached",
                ));
            }
            let id = loop {
                let candidate = random_target_id()?;
                if !guard.tabs.iter().any(|t| t.id == candidate) {
                    break candidate;
                }
            };
            let num = guard.next_tab_num;
            guard.next_tab_num = guard.next_tab_num.saturating_add(1);
            (num, id)
        };

        let observer = Arc::new(CdpTabObserver {
            target_id: target_id.clone(),
            protocol_states: Arc::clone(&self.protocol_states),
            event_sink: Arc::clone(&self.event_sink),
            started_at: self.started_at,
        });
        let tab = FeatherTab::spawn(
            tab_num,
            &self.profile,
            (DEFAULT_VIEWPORT_WIDTH, DEFAULT_VIEWPORT_HEIGHT, 1.0),
            observer,
        )
        .map_err(|err| CdpError::internal_error(format!("failed to spawn sandboxed tab: {err}")))?;

        let target_url = if url.trim().is_empty() {
            "about:blank"
        } else {
            url.trim()
        };
        let meta = tab
            .handle()
            .navigate_sync(
                target_url,
                DEFAULT_VIEWPORT_WIDTH,
                DEFAULT_VIEWPORT_HEIGHT,
                1.0,
            )
            .map_err(|err| CdpError::server_error(format!("initial navigation failed: {err}")))?;

        let handle = tab.handle();
        let info = page_target_info(target_id.clone(), meta.title, meta.url);

        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // Compact previously active headless tab to keep multi-tab RAM low.
        if let Some(prev_id) = guard.active_id.as_deref()
            && let Some(prev) = guard.tabs.iter().find(|t| t.id == prev_id)
        {
            prev.tab.on_background();
        }
        guard.active_id = Some(target_id.clone());
        guard.tabs.push(HeadlessTabEntry { id: target_id, tab });
        Ok((info, handle))
    }

    fn close_target(&self, target_id: &str) -> Result<bool, CdpError> {
        let removed = {
            let mut guard = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let pos = guard.tabs.iter().position(|t| t.id == target_id);
            let entry = pos.map(|idx| guard.tabs.remove(idx));
            if entry.is_some() && guard.active_id.as_deref() == Some(target_id) {
                guard.active_id = guard.tabs.last().map(|t| t.id.clone());
            }
            entry
        };
        // Drop outside lock so shutting down the worker never holds the mutex.
        let closed = removed.is_some();
        drop(removed);
        Ok(closed)
    }

    fn activate_target(&self, target_id: &str) -> Result<(), CdpError> {
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !guard.tabs.iter().any(|t| t.id == target_id) {
            return Err(CdpError::server_error(format!(
                "No target with given id found: {target_id}"
            )));
        }
        if let Some(prev_id) = guard.active_id.as_deref()
            && prev_id != target_id
            && let Some(prev) = guard.tabs.iter().find(|t| t.id == prev_id)
        {
            prev.tab.on_background();
        }
        if let Some(next) = guard.tabs.iter().find(|t| t.id == target_id) {
            next.tab.wake();
        }
        guard.active_id = Some(target_id.to_owned());
        Ok(())
    }

    fn resolve_tab(&self, target_id: &str) -> Result<FeatherTabHandle, CdpError> {
        let guard = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard
            .tabs
            .iter()
            .find(|t| t.id == target_id)
            .map(|t| t.tab.handle())
            .ok_or_else(|| {
                CdpError::server_error(format!("No target with given id found: {target_id}"))
            })
    }

    fn target_info(&self, target_id: &str) -> Option<TargetInfo> {
        let guard = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard
            .tabs
            .iter()
            .find(|t| t.id == target_id)
            .map(Self::info_for)
    }

    fn all_handles(&self) -> Vec<FeatherTabHandle> {
        let guard = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.tabs.iter().map(|t| t.tab.handle()).collect()
    }

    fn worker_pids(&self) -> Vec<u32> {
        let guard = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard
            .tabs
            .iter()
            .map(|t| t.tab.pid())
            .filter(|&pid| pid != 0)
            .collect()
    }

    fn shutdown_all(&self) {
        let drained: Vec<HeadlessTabEntry> = {
            let mut guard = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            guard.active_id = None;
            std::mem::take(&mut guard.tabs)
        };
        drop(drained);
    }
}

#[derive(Clone)]
struct TargetProtocolState {
    page_events_enabled: bool,
    lifecycle_events_enabled: bool,
    runtime_events_enabled: bool,
    network_events_enabled: bool,
    fetch_interception_enabled: bool,
    execution_context_id: i64,
    loader_seq: u64,
    scripts_on_new_document: Vec<(String, String)>,
    next_script_id: u64,
    viewport: (u32, u32, f32),
}

impl TargetProtocolState {
    fn new() -> Self {
        Self {
            page_events_enabled: false,
            lifecycle_events_enabled: false,
            runtime_events_enabled: false,
            network_events_enabled: false,
            fetch_interception_enabled: false,
            execution_context_id: 1,
            loader_seq: 1,
            scripts_on_new_document: Vec::new(),
            next_script_id: 1,
            viewport: (DEFAULT_VIEWPORT_WIDTH, DEFAULT_VIEWPORT_HEIGHT, 1.0),
        }
    }

    fn record_navigation(&mut self) {
        self.loader_seq = self.loader_seq.saturating_add(1);
        self.execution_context_id = self.execution_context_id.saturating_add(1);
    }
}

struct CdpTabObserver {
    target_id: String,
    protocol_states: Arc<Mutex<HashMap<String, TargetProtocolState>>>,
    event_sink: Arc<OnceLock<EventSink>>,
    started_at: Instant,
}

impl CdpTabObserver {
    fn state_snapshot(&self) -> (bool, bool, bool, i64, u64) {
        let map = self
            .protocol_states
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match map.get(&self.target_id) {
            Some(st) => (
                st.runtime_events_enabled,
                st.page_events_enabled,
                st.network_events_enabled,
                st.execution_context_id,
                st.loader_seq,
            ),
            None => (false, false, false, 1, 1),
        }
    }
}

impl FeatherTabObserver for CdpTabObserver {
    fn on_console(&self, _tab_id: u32, entry: &ConsoleLogEntry) {
        let (runtime_enabled, _, _, ctx_id, _) = self.state_snapshot();
        if !runtime_enabled {
            return;
        }
        let Some(sink) = self.event_sink.get() else {
            return;
        };
        sink.emit_event(
            Some(&self.target_id),
            "Runtime.consoleAPICalled",
            JsonValue::obj([
                ("type", JsonValue::from(entry.level.as_str())),
                (
                    "args",
                    JsonValue::Array(vec![JsonValue::obj([
                        ("type", JsonValue::from("string")),
                        ("value", JsonValue::from(entry.text.as_str())),
                    ])]),
                ),
                ("executionContextId", JsonValue::from(ctx_id)),
                ("timestamp", JsonValue::from(entry.timestamp_ms as f64)),
            ]),
        );
    }

    fn on_exception(&self, _tab_id: u32, record: &ExceptionRecord) {
        let (runtime_enabled, _, _, ctx_id, _) = self.state_snapshot();
        if !runtime_enabled {
            return;
        }
        let Some(sink) = self.event_sink.get() else {
            return;
        };
        let exc_obj = if record.name.is_empty() {
            JsonValue::obj([
                ("type", JsonValue::from("string")),
                ("value", JsonValue::from(record.message.as_str())),
                ("description", JsonValue::from(record.message.as_str())),
            ])
        } else {
            let desc = if record.message.is_empty() {
                record.name.clone()
            } else {
                format!("{}: {}", record.name, record.message)
            };
            JsonValue::obj([
                ("type", JsonValue::from("object")),
                ("subtype", JsonValue::from("error")),
                ("className", JsonValue::from(record.name.as_str())),
                ("description", JsonValue::from(desc)),
            ])
        };
        sink.emit_event(
            Some(&self.target_id),
            "Runtime.exceptionThrown",
            JsonValue::obj([
                ("timestamp", JsonValue::from(record.timestamp_ms as f64)),
                (
                    "exceptionDetails",
                    JsonValue::obj([
                        ("exceptionId", JsonValue::from(record.id)),
                        ("text", JsonValue::from(record.text.as_str())),
                        ("lineNumber", JsonValue::from(u64::from(record.line))),
                        ("columnNumber", JsonValue::from(u64::from(record.column))),
                        ("url", JsonValue::from(record.url.as_str())),
                        ("executionContextId", JsonValue::from(ctx_id)),
                        ("exception", exc_obj),
                    ]),
                ),
            ]),
        );
    }

    fn on_dialog(&self, _tab_id: u32, record: &DialogRecord) {
        let (_, page_enabled, _, _, _) = self.state_snapshot();
        if !page_enabled {
            return;
        }
        let Some(sink) = self.event_sink.get() else {
            return;
        };
        sink.emit_event(
            Some(&self.target_id),
            "Page.javascriptDialogOpening",
            JsonValue::obj([
                ("url", JsonValue::from(record.url.as_str())),
                ("message", JsonValue::from(record.message.as_str())),
                ("type", JsonValue::from(record.kind.as_str())),
                ("hasBrowserHandler", JsonValue::Bool(true)),
                (
                    "defaultPrompt",
                    JsonValue::from(record.default_value.as_deref().unwrap_or("")),
                ),
            ]),
        );
        sink.emit_event(
            Some(&self.target_id),
            "Page.javascriptDialogClosed",
            JsonValue::obj([
                ("result", JsonValue::Bool(record.accepted)),
                (
                    "userInput",
                    JsonValue::from(record.response.as_deref().unwrap_or("")),
                ),
            ]),
        );
    }

    fn on_network_request_will_be_sent(
        &self,
        _tab_id: u32,
        id: u64,
        method: &str,
        url: &str,
        headers: &[(String, String)],
        is_subresource: bool,
        timestamp_ms: u64,
    ) {
        let (_, _, network_enabled, _, loader_seq) = self.state_snapshot();
        if !network_enabled {
            return;
        }
        let Some(sink) = self.event_sink.get() else {
            return;
        };
        let ts = self.started_at.elapsed().as_secs_f64();
        let wall_time = (timestamp_ms as f64) / 1000.0;
        let resource_type = if is_subresource { "Other" } else { "Document" };
        let priority = if is_subresource { "Medium" } else { "VeryHigh" };
        sink.emit_event(
            Some(&self.target_id),
            "Network.requestWillBeSent",
            JsonValue::obj([
                ("requestId", JsonValue::from(id.to_string())),
                ("loaderId", JsonValue::from(format!("loader-{loader_seq}"))),
                ("documentURL", JsonValue::from(url)),
                (
                    "request",
                    JsonValue::obj([
                        ("url", JsonValue::from(url)),
                        ("method", JsonValue::from(method)),
                        ("headers", cdp_headers_object(headers)),
                        ("initialPriority", JsonValue::from(priority)),
                        (
                            "referrerPolicy",
                            JsonValue::from("strict-origin-when-cross-origin"),
                        ),
                    ]),
                ),
                ("timestamp", JsonValue::from(ts)),
                ("wallTime", JsonValue::from(wall_time)),
                (
                    "initiator",
                    JsonValue::obj([("type", JsonValue::from("other"))]),
                ),
                ("type", JsonValue::from(resource_type)),
            ]),
        );
    }

    fn on_network_response_received(&self, _tab_id: u32, entry: &NetworkLogEntry) {
        let (_, _, network_enabled, _, loader_seq) = self.state_snapshot();
        if !network_enabled {
            return;
        }
        let Some(sink) = self.event_sink.get() else {
            return;
        };
        let ts = self.started_at.elapsed().as_secs_f64();
        let mime_type = mime_type_from_content_type(entry.content_type.as_deref());
        let resource_type = cdp_resource_type(entry.is_subresource, &mime_type);
        sink.emit_event(
            Some(&self.target_id),
            "Network.responseReceived",
            JsonValue::obj([
                ("requestId", JsonValue::from(entry.id.to_string())),
                ("loaderId", JsonValue::from(format!("loader-{loader_seq}"))),
                ("timestamp", JsonValue::from(ts)),
                ("type", JsonValue::from(resource_type)),
                (
                    "response",
                    JsonValue::obj([
                        ("url", JsonValue::from(entry.final_url.as_str())),
                        ("status", JsonValue::from(u64::from(entry.status))),
                        ("statusText", JsonValue::from(entry.status_text.as_str())),
                        ("headers", cdp_headers_object(&entry.response_headers)),
                        ("mimeType", JsonValue::from(mime_type)),
                        (
                            "encodedDataLength",
                            JsonValue::from(entry.response_bytes as u64),
                        ),
                    ]),
                ),
                ("frameId", JsonValue::from(self.target_id.as_str())),
            ]),
        );
    }

    fn on_network_loading_finished(
        &self,
        _tab_id: u32,
        id: u64,
        encoded_data_length: usize,
        _timestamp_ms: u64,
    ) {
        let (_, _, network_enabled, _, _) = self.state_snapshot();
        if !network_enabled {
            return;
        }
        let Some(sink) = self.event_sink.get() else {
            return;
        };
        let ts = self.started_at.elapsed().as_secs_f64();
        sink.emit_event(
            Some(&self.target_id),
            "Network.loadingFinished",
            JsonValue::obj([
                ("requestId", JsonValue::from(id.to_string())),
                ("timestamp", JsonValue::from(ts)),
                (
                    "encodedDataLength",
                    JsonValue::from(encoded_data_length as u64),
                ),
            ]),
        );
    }

    fn on_network_loading_failed(
        &self,
        _tab_id: u32,
        id: u64,
        error: &str,
        blocked: bool,
        _timestamp_ms: u64,
    ) {
        let (_, _, network_enabled, _, _) = self.state_snapshot();
        if !network_enabled {
            return;
        }
        let Some(sink) = self.event_sink.get() else {
            return;
        };
        let ts = self.started_at.elapsed().as_secs_f64();
        let mut params = JsonValue::obj([
            ("requestId", JsonValue::from(id.to_string())),
            ("timestamp", JsonValue::from(ts)),
            ("type", JsonValue::from("Other")),
            ("errorText", JsonValue::from(error)),
            ("canceled", JsonValue::Bool(false)),
        ]);
        if blocked {
            params.set("blockedReason", JsonValue::from("other"));
        }
        sink.emit_event(Some(&self.target_id), "Network.loadingFailed", params);
    }

    fn on_fetch_request_paused(&self, _tab_id: u32, info: &PausedRequestInfo) {
        let Some(sink) = self.event_sink.get() else {
            return;
        };
        sink.emit_event(
            Some(&self.target_id),
            "Fetch.requestPaused",
            feather_viewer::paused_request_to_cdp_json(info, &self.target_id),
        );
    }
}

struct FeatherCdpBackend<S: TargetStore> {
    store: S,
    profile: Arc<FeatherProfile>,
    protocol_states: Arc<Mutex<HashMap<String, TargetProtocolState>>>,
    event_sink: Arc<OnceLock<EventSink>>,
    closed: AtomicBool,
    started_at: Instant,
}

impl<S: TargetStore> FeatherCdpBackend<S> {
    fn new(
        store: S,
        profile: Arc<FeatherProfile>,
        protocol_states: Arc<Mutex<HashMap<String, TargetProtocolState>>>,
        event_sink: Arc<OnceLock<EventSink>>,
        started_at: Instant,
    ) -> Self {
        Self {
            store,
            profile,
            protocol_states,
            event_sink,
            closed: AtomicBool::new(false),
            started_at,
        }
    }

    fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Acquire)
    }

    fn shutdown_store(&self) {
        self.store.shutdown_all();
    }

    fn with_state<R>(
        &self,
        target_id: &str,
        _fallback_url: &str,
        _fallback_title: &str,
        f: impl FnOnce(&mut TargetProtocolState) -> R,
    ) -> R {
        let mut map = self
            .protocol_states
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let entry = map
            .entry(target_id.to_owned())
            .or_insert_with(TargetProtocolState::new);
        f(entry)
    }

    fn notify_after_command(
        &self,
        tid: &str,
        tab: &FeatherTabHandle,
        before_nav: u64,
        before_url: &str,
        before_title: &str,
    ) {
        let mut after = tab.snapshot();
        if after.navigation_seq != before_nav {
            let scripts = self.with_state(tid, &after.url, &after.title, |st| {
                st.scripts_on_new_document.clone()
            });
            let mut ran_script = false;
            for (_, source) in &scripts {
                if !source.trim().is_empty() {
                    let _ = tab.evaluate_js_sync(source);
                    ran_script = true;
                }
            }
            if ran_script {
                after = tab.snapshot();
            }
            let info = page_target_info(tid, after.title.clone(), after.url.clone());
            let (loader_id, page_ev, lifecycle_ev, rt_transition) =
                self.with_state(tid, &after.url, &after.title, |st| {
                    let old_ctx = st.execution_context_id;
                    st.record_navigation();
                    let transition = st
                        .runtime_events_enabled
                        .then_some((old_ctx, st.execution_context_id));
                    (
                        format!("loader-{}", st.loader_seq),
                        st.page_events_enabled,
                        st.lifecycle_events_enabled,
                        transition,
                    )
                });
            self.emit_after_navigation(&info, &loader_id, page_ev, lifecycle_ev, rt_transition);
        } else if (after.url != before_url || after.title != before_title)
            && let Some(sink) = self.event_sink.get()
        {
            let info = self
                .store
                .target_info(tid)
                .unwrap_or_else(|| page_target_info(tid, after.title, after.url));
            sink.notify_target_info_changed(&info);
        }
    }

    fn execution_context_params(target_id: &str, ctx_id: i64, url: &str) -> JsonValue {
        Self::execution_context_params_for(target_id, ctx_id, url, "", true, target_id)
    }

    fn execution_context_params_for(
        target_id: &str,
        ctx_id: i64,
        url: &str,
        world_name: &str,
        is_default: bool,
        frame_id: &str,
    ) -> JsonValue {
        let origin = security_origin(url);
        let unique_id = format!("{target_id}.{ctx_id}");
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

    #[allow(clippy::too_many_arguments)]
    fn emit_after_navigation(
        &self,
        info: &TargetInfo,
        loader_id: &str,
        page_events: bool,
        lifecycle_events: bool,
        runtime_transition: Option<(i64, i64)>,
    ) {
        let Some(sink) = self.event_sink.get() else {
            return;
        };
        sink.notify_target_info_changed(info);

        if let Some((old_ctx, new_ctx)) = runtime_transition {
            sink.emit_event(
                Some(&info.target_id),
                "Runtime.executionContextDestroyed",
                JsonValue::obj([("executionContextId", JsonValue::from(old_ctx))]),
            );
            sink.emit_event(
                Some(&info.target_id),
                "Runtime.executionContextCreated",
                Self::execution_context_params(&info.target_id, new_ctx, &info.url),
            );
        }

        let ts = self.started_at.elapsed().as_secs_f64();
        if page_events {
            let frame = JsonValue::obj([
                ("id", JsonValue::from(info.target_id.as_str())),
                ("loaderId", JsonValue::from(loader_id)),
                ("url", JsonValue::from(info.url.as_str())),
                (
                    "securityOrigin",
                    JsonValue::from(security_origin(&info.url)),
                ),
                ("mimeType", JsonValue::from("text/html")),
            ]);
            sink.emit_event(
                Some(&info.target_id),
                "Page.frameNavigated",
                JsonValue::obj([("frame", frame)]),
            );
            sink.emit_event(
                Some(&info.target_id),
                "Page.domContentEventFired",
                JsonValue::obj([("timestamp", JsonValue::from(ts))]),
            );
            sink.emit_event(
                Some(&info.target_id),
                "Page.loadEventFired",
                JsonValue::obj([("timestamp", JsonValue::from(ts))]),
            );
        }
        if lifecycle_events {
            for name in ["DOMContentLoaded", "load", "networkIdle"] {
                sink.emit_event(
                    Some(&info.target_id),
                    "Page.lifecycleEvent",
                    JsonValue::obj([
                        ("frameId", JsonValue::from(info.target_id.as_str())),
                        ("loaderId", JsonValue::from(loader_id)),
                        ("name", JsonValue::from(name)),
                        ("timestamp", JsonValue::from(ts)),
                    ]),
                );
            }
        }
    }

    fn require_target<'a>(&self, target_id: Option<&'a str>) -> Result<&'a str, CdpError> {
        target_id.ok_or_else(|| CdpError::invalid_request("command requires a page target session"))
    }

    fn sync_cookies_to_tabs(&self, primary_tab: Option<&FeatherTabHandle>) {
        if let Some(tab) = primary_tab {
            let _ = tab.sync_cookies_sync();
        }
        for handle in self.store.all_handles() {
            if primary_tab.is_some_and(|p| p.pid() != 0 && p.pid() == handle.pid()) {
                continue;
            }
            let _ = handle.sync_cookies_sync();
        }
    }

    fn resolve_dom_node_id_from_params(
        &self,
        tab: &FeatherTabHandle,
        params: &JsonValue,
    ) -> Result<i64, CdpError> {
        if let Some(node_id) = params
            .get("nodeId")
            .or_else(|| params.get("backendNodeId"))
            .and_then(JsonValue::as_i64)
        {
            return Ok(node_id);
        }
        if let Some(object_id) = params.get("objectId").and_then(JsonValue::as_str) {
            let fn_decl = format!(
                "function() {{ {DOM_REGISTRY_PREAMBLE} if (!this || typeof this.nodeType !== 'number') return 0; return __fReg(this); }}"
            );
            let eval = tab
                .call_function_on_sync(
                    fn_decl,
                    Some(object_id.to_owned()),
                    Vec::new(),
                    feather_viewer::CdpEvalOptions {
                        return_by_value: true,
                        await_promise: false,
                        object_group: None,
                        silent: true,
                    },
                )
                .map_err(map_broker_err)?;
            if let Some(ex) = eval.exception {
                return Err(CdpError::invalid_params(ex));
            }
            let node_id = eval
                .result
                .value_json
                .as_deref()
                .and_then(|s| s.parse::<i64>().ok())
                .unwrap_or(0);
            if node_id <= 0 {
                return Err(CdpError::invalid_params(
                    "Object does not refer to a DOM node",
                ));
            }
            return Ok(node_id);
        }
        Err(CdpError::invalid_params(
            "Either nodeId, backendNodeId, or objectId must be specified",
        ))
    }

    fn run_dom_js(&self, tab: &FeatherTabHandle, script: &str) -> Result<JsonValue, CdpError> {
        let eval = tab.evaluate_js_sync(script).map_err(map_broker_err)?;
        if !eval.ok {
            let msg = eval
                .exception
                .unwrap_or_else(|| "DOM helper script threw an exception".to_owned());
            return Err(CdpError::server_error(msg));
        }
        let outer = JsonValue::parse(&eval.value_json)
            .map_err(|e| CdpError::internal_error(format!("invalid DOM helper JSON: {e}")))?;
        let Some(encoded) = outer.as_str() else {
            return Err(CdpError::internal_error(
                "DOM helper did not return a JSON string",
            ));
        };
        let payload = JsonValue::parse(encoded)
            .map_err(|e| CdpError::internal_error(format!("invalid DOM payload JSON: {e}")))?;
        if let Some(err_msg) = payload.get("error").and_then(JsonValue::as_str) {
            return Err(CdpError::server_error(err_msg));
        }
        Ok(payload)
    }
}

impl<S: TargetStore> CdpBackend for FeatherCdpBackend<S> {
    fn browser_version(&self) -> BrowserVersion {
        BrowserVersion {
            protocol_version: "1.3".to_owned(),
            product: "Feather/0.1.0".to_owned(),
            revision: "@feather-engine".to_owned(),
            user_agent: FEATHER_USER_AGENT.to_owned(),
            js_version: "feather-js/0.1.0".to_owned(),
            webkit_version: "537.36 (@feather-engine)".to_owned(),
        }
    }

    fn list_targets(&self) -> Vec<TargetInfo> {
        self.store
            .list_targets()
            .into_iter()
            .filter(TargetInfo::is_exposed)
            .collect()
    }

    fn create_target(&self, url: &str) -> Result<TargetInfo, CdpError> {
        let (info, _handle) = self.store.create_target(url)?;
        self.with_state(&info.target_id, &info.url, &info.title, |_| {});
        Ok(info)
    }

    fn close_target(&self, target_id: &str) -> Result<bool, CdpError> {
        let closed = self.store.close_target(target_id)?;
        if closed {
            let mut map = self
                .protocol_states
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            map.remove(target_id);
        }
        Ok(closed)
    }

    fn activate_target(&self, target_id: &str) -> Result<(), CdpError> {
        self.store.activate_target(target_id)
    }

    fn dispatch_command(
        &self,
        target_id: Option<&str>,
        method: &str,
        params: &JsonValue,
    ) -> Result<JsonValue, CdpError> {
        match method {
            "SystemInfo.getProcessInfo" => {
                let mut procs = vec![JsonValue::obj([
                    ("type", JsonValue::from("browser")),
                    ("id", JsonValue::from(i64::from(std::process::id()))),
                    ("cpuTime", JsonValue::Number(0.0)),
                ])];
                for pid in self.store.worker_pids() {
                    procs.push(JsonValue::obj([
                        ("type", JsonValue::from("renderer")),
                        ("id", JsonValue::from(i64::from(pid))),
                        ("cpuTime", JsonValue::Number(0.0)),
                    ]));
                }
                Ok(JsonValue::obj([("processInfo", JsonValue::Array(procs))]))
            }
            "Network.clearBrowserCookies" => {
                let primary = match target_id {
                    Some(tid) => Some(self.store.resolve_tab(tid)?),
                    None => None,
                };
                self.profile.clear_cookies();
                self.sync_cookies_to_tabs(primary.as_ref());
                Ok(JsonValue::empty_object())
            }
            "Network.getCookies" => {
                if let Some(tid) = target_id {
                    let _ = self.store.resolve_tab(tid)?;
                }
                let now = current_unix_seconds();
                let cookies_json = {
                    let jar = self.profile.fetcher().cookies();
                    collect_cdp_cookies(&jar, params, now)?
                };
                Ok(JsonValue::obj([(
                    "cookies",
                    JsonValue::Array(cookies_json),
                )]))
            }
            "Network.setCookie" => {
                let primary = match target_id {
                    Some(tid) => Some(self.store.resolve_tab(tid)?),
                    None => None,
                };
                let parsed = parse_cdp_cookie_param(params)?;
                let now = current_unix_seconds();
                let success = self
                    .profile
                    .fetcher()
                    .cookies()
                    .set_cdp_cookie(&parsed.as_params(), now);
                if success {
                    self.sync_cookies_to_tabs(primary.as_ref());
                }
                Ok(JsonValue::obj([("success", JsonValue::Bool(success))]))
            }
            "Network.setCookies" => {
                let primary = match target_id {
                    Some(tid) => Some(self.store.resolve_tab(tid)?),
                    None => None,
                };
                let arr = params
                    .get("cookies")
                    .and_then(JsonValue::as_array)
                    .ok_or_else(|| CdpError::invalid_params("missing array 'cookies' parameter"))?;
                let mut parsed_list = Vec::with_capacity(arr.len());
                for item in arr {
                    parsed_list.push(parse_cdp_cookie_param(item)?);
                }
                let now = current_unix_seconds();
                let mut all_ok = true;
                {
                    let mut jar = self.profile.fetcher().cookies();
                    for item in &parsed_list {
                        if !jar.set_cdp_cookie(&item.as_params(), now) {
                            all_ok = false;
                        }
                    }
                }
                self.sync_cookies_to_tabs(primary.as_ref());
                if !all_ok {
                    return Err(CdpError::invalid_params("Invalid cookie fields"));
                }
                Ok(JsonValue::empty_object())
            }
            "Network.deleteCookies" => {
                let primary = match target_id {
                    Some(tid) => Some(self.store.resolve_tab(tid)?),
                    None => None,
                };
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
                self.profile.fetcher().cookies().delete_cookies(
                    name,
                    parsed_url.as_ref(),
                    domain,
                    path,
                );
                self.sync_cookies_to_tabs(primary.as_ref());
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
                    let tab = self.store.resolve_tab(tid)?;
                    tab.set_cache_disabled_sync(disabled)
                        .map_err(map_broker_err)?;
                } else {
                    for handle in self.store.all_handles() {
                        let _ = handle.set_cache_disabled_sync(disabled);
                    }
                }
                Ok(JsonValue::empty_object())
            }
            "Network.clearBrowserCache" => {
                if let Some(tid) = target_id {
                    let _ = self.store.resolve_tab(tid)?;
                }
                self.profile.clear_cache();
                Ok(JsonValue::empty_object())
            }
            "Network.enable" => {
                if let Some(tid) = target_id {
                    let tab = self.store.resolve_tab(tid)?;
                    let snap = tab.snapshot();
                    self.with_state(tid, &snap.url, &snap.title, |st| {
                        st.network_events_enabled = true;
                    });
                }
                Ok(JsonValue::empty_object())
            }
            "Network.disable" => {
                if let Some(tid) = target_id {
                    let tab = self.store.resolve_tab(tid)?;
                    let snap = tab.snapshot();
                    self.with_state(tid, &snap.url, &snap.title, |st| {
                        st.network_events_enabled = false;
                    });
                }
                Ok(JsonValue::empty_object())
            }
            "Network.getResponseBody" => {
                let tid = self.require_target(target_id)?;
                let tab = self.store.resolve_tab(tid)?;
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
                let Some((body, base64_encoded)) = tab
                    .network_response_body_sync(req_id)
                    .map_err(map_broker_err)?
                else {
                    return Err(CdpError::server_error(
                        "No resource with given identifier found",
                    ));
                };
                Ok(JsonValue::obj([
                    ("body", JsonValue::from(body)),
                    ("base64Encoded", JsonValue::Bool(base64_encoded)),
                ]))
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
                    let canonical =
                        feather_viewer::validate_timezone_id(raw_tz).ok_or_else(|| {
                            CdpError::invalid_params(format!("Invalid timezone ID: '{raw_tz}'"))
                        })?;
                    Some(canonical)
                };
                let tid =
                    target_id.ok_or_else(|| CdpError::invalid_params("missing target context"))?;
                let tab = self.store.resolve_tab(tid)?;
                tab.set_timezone_override_sync(tz).map_err(|e| {
                    CdpError::server_error(format!("setTimezoneOverride failed: {e}"))
                })?;
                Ok(JsonValue::empty_object())
            }
            "Emulation.setLocaleOverride" => {
                let locale = params
                    .get("locale")
                    .and_then(JsonValue::as_str)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                let tid =
                    target_id.ok_or_else(|| CdpError::invalid_params("missing target context"))?;
                let tab = self.store.resolve_tab(tid)?;
                tab.set_locale_override_sync(locale).map_err(|e| {
                    CdpError::server_error(format!("setLocaleOverride failed: {e}"))
                })?;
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
                        Some(feather_viewer::GeolocationOverride {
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
                let tid =
                    target_id.ok_or_else(|| CdpError::invalid_params("missing target context"))?;
                let tab = self.store.resolve_tab(tid)?;
                tab.set_geolocation_override_sync(geo).map_err(|e| {
                    CdpError::server_error(format!("setGeolocationOverride failed: {e}"))
                })?;
                Ok(JsonValue::empty_object())
            }
            "Emulation.clearGeolocationOverride" => {
                let tid =
                    target_id.ok_or_else(|| CdpError::invalid_params("missing target context"))?;
                let tab = self.store.resolve_tab(tid)?;
                tab.set_geolocation_override_sync(None).map_err(|e| {
                    CdpError::server_error(format!("clearGeolocationOverride failed: {e}"))
                })?;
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
                                let value =
                                    item.get("value").and_then(JsonValue::as_str).unwrap_or("");
                                Some((name.to_owned(), value.to_owned()))
                            })
                            .collect::<Vec<_>>()
                    });
                let tid =
                    target_id.ok_or_else(|| CdpError::invalid_params("missing target context"))?;
                let tab = self.store.resolve_tab(tid)?;
                tab.set_emulated_media_sync(media, features)
                    .map_err(|e| CdpError::server_error(format!("setEmulatedMedia failed: {e}")))?;
                Ok(JsonValue::empty_object())
            }
            "Emulation.setScriptExecutionDisabled" => {
                let disabled = params
                    .get("value")
                    .and_then(JsonValue::as_bool)
                    .ok_or_else(|| CdpError::invalid_params("missing boolean 'value' parameter"))?;
                let tid =
                    target_id.ok_or_else(|| CdpError::invalid_params("missing target context"))?;
                let tab = self.store.resolve_tab(tid)?;
                tab.set_script_execution_disabled_sync(disabled)
                    .map_err(|e| {
                        CdpError::server_error(format!("setScriptExecutionDisabled failed: {e}"))
                    })?;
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
                let tid =
                    target_id.ok_or_else(|| CdpError::invalid_params("missing target context"))?;
                let tab = self.store.resolve_tab(tid)?;
                tab.set_user_agent_override_sync(user_agent, accept_language, platform)
                    .map_err(|e| {
                        CdpError::server_error(format!("setUserAgentOverride failed: {e}"))
                    })?;
                Ok(JsonValue::empty_object())
            }
            "Network.setBypassServiceWorker"
            | "Network.emulateNetworkConditions"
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
            | "Log.enable"
            | "Log.disable"
            | "Security.enable"
            | "Security.disable"
            | "Security.setIgnoreCertificateErrors"
            | "Performance.enable"
            | "Performance.disable"
            | "HeapProfiler.collectGarbage"
            | "Runtime.runIfWaitingForDebugger" => {
                if let Some(tid) = target_id {
                    let _ = self.store.resolve_tab(tid)?;
                }
                Ok(JsonValue::empty_object())
            }
            "Performance.getMetrics" => {
                let mem = target_id
                    .and_then(|tid| self.store.resolve_tab(tid).ok())
                    .map_or(0, |tab| tab.snapshot().memory_bytes);
                Ok(JsonValue::obj([(
                    "metrics",
                    JsonValue::Array(vec![JsonValue::obj([
                        ("name", JsonValue::from("JSHeapUsedSize")),
                        ("value", JsonValue::from(mem as f64)),
                    ])]),
                )]))
            }
            "Page.enable" => {
                let tid = self.require_target(target_id)?;
                let tab = self.store.resolve_tab(tid)?;
                let snap = tab.snapshot();
                self.with_state(tid, &snap.url, &snap.title, |st| {
                    st.page_events_enabled = true;
                });
                Ok(JsonValue::empty_object())
            }
            "Page.disable" => {
                let tid = self.require_target(target_id)?;
                let tab = self.store.resolve_tab(tid)?;
                let snap = tab.snapshot();
                self.with_state(tid, &snap.url, &snap.title, |st| {
                    st.page_events_enabled = false;
                });
                Ok(JsonValue::empty_object())
            }
            "Page.setLifecycleEventsEnabled" => {
                let tid = self.require_target(target_id)?;
                let tab = self.store.resolve_tab(tid)?;
                let snap = tab.snapshot();
                let enabled = params
                    .get("enabled")
                    .and_then(JsonValue::as_bool)
                    .unwrap_or(false);
                self.with_state(tid, &snap.url, &snap.title, |st| {
                    st.lifecycle_events_enabled = enabled;
                });
                Ok(JsonValue::empty_object())
            }
            "Page.setBypassCSP" => {
                let tid = self.require_target(target_id)?;
                let _ = self.store.resolve_tab(tid)?;
                Ok(JsonValue::empty_object())
            }
            "Page.getFrameTree" => {
                let tid = self.require_target(target_id)?;
                let tab = self.store.resolve_tab(tid)?;
                let snap = tab.snapshot();
                let url = if snap.url.is_empty() {
                    "about:blank"
                } else {
                    snap.url.as_str()
                };
                let loader_id = self.with_state(tid, url, &snap.title, |st| {
                    format!("loader-{}", st.loader_seq)
                });
                let frame = JsonValue::obj([
                    ("id", JsonValue::from(tid)),
                    ("loaderId", JsonValue::from(loader_id)),
                    ("url", JsonValue::from(url)),
                    ("securityOrigin", JsonValue::from(security_origin(url))),
                    ("mimeType", JsonValue::from("text/html")),
                ]);
                Ok(JsonValue::obj([(
                    "frameTree",
                    JsonValue::obj([("frame", frame)]),
                )]))
            }
            "Page.addScriptToEvaluateOnNewDocument" => {
                let tid = self.require_target(target_id)?;
                let source = params
                    .get("source")
                    .and_then(JsonValue::as_str)
                    .ok_or_else(|| {
                        CdpError::invalid_params("missing or invalid 'source' string parameter")
                    })?;
                let tab = self.store.resolve_tab(tid)?;
                let snap = tab.snapshot();
                let identifier = self.with_state(tid, &snap.url, &snap.title, |st| {
                    if st.scripts_on_new_document.len() >= MAX_NEW_DOC_SCRIPTS {
                        return Err(CdpError::server_error(
                            "maximum number of new-document scripts reached",
                        ));
                    }
                    let id = st.next_script_id.to_string();
                    st.next_script_id = st.next_script_id.saturating_add(1);
                    st.scripts_on_new_document
                        .push((id.clone(), source.to_owned()));
                    Ok(id)
                })?;
                Ok(JsonValue::obj([(
                    "identifier",
                    JsonValue::from(identifier),
                )]))
            }
            "Page.removeScriptToEvaluateOnNewDocument" => {
                let tid = self.require_target(target_id)?;
                let identifier = params
                    .get("identifier")
                    .and_then(JsonValue::as_str)
                    .ok_or_else(|| {
                        CdpError::invalid_params("missing or invalid 'identifier' string parameter")
                    })?;
                let tab = self.store.resolve_tab(tid)?;
                let snap = tab.snapshot();
                self.with_state(tid, &snap.url, &snap.title, |st| {
                    st.scripts_on_new_document
                        .retain(|(id, _)| id != identifier);
                });
                Ok(JsonValue::empty_object())
            }
            "Page.navigate" => {
                let tid = self.require_target(target_id)?;
                let url = params
                    .get("url")
                    .and_then(JsonValue::as_str)
                    .ok_or_else(|| {
                        CdpError::invalid_params("missing or invalid 'url' parameter")
                    })?;
                let tab = self.store.resolve_tab(tid)?;
                let snap = tab.snapshot();
                let (w, h, scale, scripts) = self.with_state(tid, &snap.url, &snap.title, |st| {
                    (
                        st.viewport.0,
                        st.viewport.1,
                        st.viewport.2,
                        st.scripts_on_new_document.clone(),
                    )
                });
                let mut meta = tab
                    .navigate_sync(url, w, h, scale)
                    .map_err(map_broker_err)?;
                let mut ran_script = false;
                for (_, source) in &scripts {
                    if !source.trim().is_empty() {
                        let _ = tab.evaluate_js_sync(source);
                        ran_script = true;
                    }
                }
                if ran_script {
                    let after = tab.snapshot();
                    if !after.title.is_empty() {
                        meta.title = after.title;
                    }
                }
                let info = page_target_info(tid, meta.title.clone(), meta.url.clone());
                let (loader_id, page_ev, lifecycle_ev, rt_transition) =
                    self.with_state(tid, &meta.url, &meta.title, |st| {
                        let old_ctx = st.execution_context_id;
                        st.record_navigation();
                        let transition = st
                            .runtime_events_enabled
                            .then_some((old_ctx, st.execution_context_id));
                        (
                            format!("loader-{}", st.loader_seq),
                            st.page_events_enabled,
                            st.lifecycle_events_enabled,
                            transition,
                        )
                    });
                self.emit_after_navigation(&info, &loader_id, page_ev, lifecycle_ev, rt_transition);
                Ok(JsonValue::obj([
                    ("frameId", JsonValue::from(tid)),
                    ("loaderId", JsonValue::from(loader_id)),
                ]))
            }
            "Page.setDocumentContent" => {
                let tid = self.require_target(target_id)?;
                let html = params
                    .get("html")
                    .and_then(JsonValue::as_str)
                    .ok_or_else(|| {
                        CdpError::invalid_params("missing or invalid 'html' parameter")
                    })?;
                let tab = self.store.resolve_tab(tid)?;
                let snap = tab.snapshot();
                let scripts = self.with_state(tid, &snap.url, &snap.title, |st| {
                    st.scripts_on_new_document.clone()
                });
                let mut meta = tab
                    .set_document_content_sync(html)
                    .map_err(map_broker_err)?;
                let mut ran_script = false;
                for (_, source) in &scripts {
                    if !source.trim().is_empty() {
                        let _ = tab.evaluate_js_sync(source);
                        ran_script = true;
                    }
                }
                if ran_script {
                    let after = tab.snapshot();
                    if !after.title.is_empty() {
                        meta.title = after.title;
                    }
                }
                let info = page_target_info(tid, meta.title.clone(), meta.url.clone());
                let (loader_id, page_ev, lifecycle_ev, rt_transition) =
                    self.with_state(tid, &meta.url, &meta.title, |st| {
                        let old_ctx = st.execution_context_id;
                        st.record_navigation();
                        let transition = st
                            .runtime_events_enabled
                            .then_some((old_ctx, st.execution_context_id));
                        (
                            format!("loader-{}", st.loader_seq),
                            st.page_events_enabled,
                            st.lifecycle_events_enabled,
                            transition,
                        )
                    });
                self.emit_after_navigation(&info, &loader_id, page_ev, lifecycle_ev, rt_transition);
                Ok(JsonValue::empty_object())
            }
            "Page.reload" => {
                let tid = self.require_target(target_id)?;
                let tab = self.store.resolve_tab(tid)?;
                let snap = tab.snapshot();
                let scripts = self.with_state(tid, &snap.url, &snap.title, |st| {
                    st.scripts_on_new_document.clone()
                });
                let meta = tab.reload_sync().map_err(map_broker_err)?;
                for (_, source) in &scripts {
                    if !source.trim().is_empty() {
                        let _ = tab.evaluate_js_sync(source);
                    }
                }
                let info = page_target_info(tid, meta.title.clone(), meta.url.clone());
                let (loader_id, page_ev, lifecycle_ev, rt_transition) =
                    self.with_state(tid, &meta.url, &meta.title, |st| {
                        let old_ctx = st.execution_context_id;
                        st.record_navigation();
                        let transition = st
                            .runtime_events_enabled
                            .then_some((old_ctx, st.execution_context_id));
                        (
                            format!("loader-{}", st.loader_seq),
                            st.page_events_enabled,
                            st.lifecycle_events_enabled,
                            transition,
                        )
                    });
                self.emit_after_navigation(&info, &loader_id, page_ev, lifecycle_ev, rt_transition);
                Ok(JsonValue::empty_object())
            }
            "Page.getNavigationHistory" => {
                let tid = self.require_target(target_id)?;
                let tab = self.store.resolve_tab(tid)?;
                let hist = tab.navigation_history_sync().map_err(map_broker_err)?;
                let current_index = hist.current_index.map_or(-1_i64, |i| i as i64);
                let entries: Vec<JsonValue> = hist
                    .entries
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
                let tid = self.require_target(target_id)?;
                let raw_id = params
                    .get("entryId")
                    .and_then(JsonValue::as_i64)
                    .ok_or_else(|| {
                        CdpError::invalid_params("missing integer 'entryId' parameter")
                    })?;
                let entry_id = u64::try_from(raw_id)
                    .map_err(|_| CdpError::invalid_params("No entry with passed id"))?;
                let tab = self.store.resolve_tab(tid)?;
                let before = tab.snapshot();
                let _meta =
                    tab.navigate_to_history_entry_sync(entry_id)
                        .map_err(|err| match err {
                            BrokerError::WorkerError(ref msg)
                                if msg == "No entry with passed id" =>
                            {
                                CdpError::invalid_params(msg.clone())
                            }
                            other => map_broker_err(other),
                        })?;
                self.notify_after_command(
                    tid,
                    &tab,
                    before.navigation_seq,
                    &before.url,
                    &before.title,
                );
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
                let tid = self.require_target(target_id)?;
                let tab = self.store.resolve_tab(tid)?;
                let png_bytes = tab.capture_png_sync().map_err(CdpError::server_error)?;
                let data = base64_encode(&png_bytes);
                Ok(JsonValue::obj([("data", JsonValue::from(data))]))
            }
            "Page.printToPDF" => {
                let tid = self.require_target(target_id)?;
                let pdf_opts = feather_viewer::PdfOptions::parse_from_cdp(params)
                    .map_err(CdpError::invalid_params)?;
                let tab = self.store.resolve_tab(tid)?;
                let data = tab.print_to_pdf_sync(pdf_opts).map_err(map_broker_err)?;
                Ok(JsonValue::obj([("data", JsonValue::from(data))]))
            }
            "Runtime.enable" => {
                let tid = self.require_target(target_id)?;
                let tab = self.store.resolve_tab(tid)?;
                let snap = tab.snapshot();
                let url = if snap.url.is_empty() {
                    "about:blank"
                } else {
                    snap.url.as_str()
                };
                let ctx_id = self.with_state(tid, url, &snap.title, |st| {
                    st.runtime_events_enabled = true;
                    st.execution_context_id
                });
                if let Some(sink) = self.event_sink.get() {
                    sink.emit_event(
                        Some(tid),
                        "Runtime.executionContextCreated",
                        Self::execution_context_params(tid, ctx_id, url),
                    );
                }
                Ok(JsonValue::empty_object())
            }
            "Runtime.disable" => {
                let tid = self.require_target(target_id)?;
                let tab = self.store.resolve_tab(tid)?;
                let snap = tab.snapshot();
                self.with_state(tid, &snap.url, &snap.title, |st| {
                    st.runtime_events_enabled = false;
                });
                Ok(JsonValue::empty_object())
            }
            "Runtime.releaseObject" => {
                let tid = self.require_target(target_id)?;
                let object_id = params
                    .get("objectId")
                    .and_then(JsonValue::as_str)
                    .ok_or_else(|| {
                        CdpError::invalid_params("missing string 'objectId' parameter")
                    })?;
                let tab = self.store.resolve_tab(tid)?;
                tab.release_object_sync(object_id).map_err(map_broker_err)?;
                Ok(JsonValue::empty_object())
            }
            "Runtime.releaseObjectGroup" => {
                let tid = self.require_target(target_id)?;
                let group = params
                    .get("objectGroup")
                    .and_then(JsonValue::as_str)
                    .ok_or_else(|| {
                        CdpError::invalid_params("missing string 'objectGroup' parameter")
                    })?;
                let tab = self.store.resolve_tab(tid)?;
                tab.release_object_group_sync(group)
                    .map_err(map_broker_err)?;
                Ok(JsonValue::empty_object())
            }
            "Runtime.callFunctionOn" => {
                let tid = self.require_target(target_id)?;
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
                let arguments = feather_viewer::parse_cdp_call_arguments(params);
                let options = feather_viewer::parse_cdp_eval_options(params);
                let tab = self.store.resolve_tab(tid)?;
                let before = tab.snapshot();
                let eval = tab
                    .call_function_on_sync(fn_decl, object_id, arguments, options)
                    .map_err(map_broker_err)?;
                self.notify_after_command(
                    tid,
                    &tab,
                    before.navigation_seq,
                    &before.url,
                    &before.title,
                );
                Ok(feather_viewer::cdp_eval_result_to_json(&eval))
            }
            "Runtime.evaluate" => {
                let tid = self.require_target(target_id)?;
                let expr = params
                    .get("expression")
                    .and_then(JsonValue::as_str)
                    .ok_or_else(|| {
                        CdpError::invalid_params("missing or invalid 'expression' parameter")
                    })?;
                let options = feather_viewer::parse_cdp_eval_options(params);
                let tab = self.store.resolve_tab(tid)?;
                let before = tab.snapshot();
                let eval = tab
                    .evaluate_cdp_sync(expr, options)
                    .map_err(map_broker_err)?;
                self.notify_after_command(
                    tid,
                    &tab,
                    before.navigation_seq,
                    &before.url,
                    &before.title,
                );
                Ok(feather_viewer::cdp_eval_result_to_json(&eval))
            }
            "DOM.enable" | "DOM.disable" => {
                let tid = self.require_target(target_id)?;
                let _ = self.store.resolve_tab(tid)?;
                Ok(JsonValue::empty_object())
            }
            "DOM.getDocument" => {
                let tid = self.require_target(target_id)?;
                let tab = self.store.resolve_tab(tid)?;
                let max_depth = match params.get("depth") {
                    None | Some(JsonValue::Null) => 48_usize,
                    Some(v) => match v.as_i64() {
                        Some(d) if d < 0 => 48_usize,
                        Some(d) => (d as usize).min(48),
                        None => {
                            return Err(CdpError::invalid_params("'depth' must be an integer"));
                        }
                    },
                };
                let script = build_dom_get_document_js(max_depth);
                self.run_dom_js(&tab, &script)
            }
            "DOM.querySelector" => {
                let tid = self.require_target(target_id)?;
                let selector = params
                    .get("selector")
                    .and_then(JsonValue::as_str)
                    .ok_or_else(|| {
                        CdpError::invalid_params("missing or invalid 'selector' parameter")
                    })?;
                let scope_id = match params.get("nodeId") {
                    None | Some(JsonValue::Null) => 0_i64,
                    Some(v) => v
                        .as_i64()
                        .ok_or_else(|| CdpError::invalid_params("'nodeId' must be an integer"))?,
                };
                let tab = self.store.resolve_tab(tid)?;
                let script = build_dom_query_selector_js(scope_id, selector, false);
                self.run_dom_js(&tab, &script)
            }
            "DOM.querySelectorAll" => {
                let tid = self.require_target(target_id)?;
                let selector = params
                    .get("selector")
                    .and_then(JsonValue::as_str)
                    .ok_or_else(|| {
                        CdpError::invalid_params("missing or invalid 'selector' parameter")
                    })?;
                let scope_id = match params.get("nodeId") {
                    None | Some(JsonValue::Null) => 0_i64,
                    Some(v) => v
                        .as_i64()
                        .ok_or_else(|| CdpError::invalid_params("'nodeId' must be an integer"))?,
                };
                let tab = self.store.resolve_tab(tid)?;
                let script = build_dom_query_selector_js(scope_id, selector, true);
                self.run_dom_js(&tab, &script)
            }
            "DOM.getOuterHTML" => {
                let tid = self.require_target(target_id)?;
                let node_id = params
                    .get("nodeId")
                    .or_else(|| params.get("backendNodeId"))
                    .and_then(JsonValue::as_i64)
                    .ok_or_else(|| {
                        CdpError::invalid_params("missing integer 'nodeId' parameter")
                    })?;
                let tab = self.store.resolve_tab(tid)?;
                let script = build_dom_outer_html_js(node_id);
                self.run_dom_js(&tab, &script)
            }
            "DOM.describeNode" => {
                let tid = self.require_target(target_id)?;
                let tab = self.store.resolve_tab(tid)?;
                let node_id = self.resolve_dom_node_id_from_params(&tab, params)?;
                let max_depth = match params.get("depth") {
                    None | Some(JsonValue::Null) => 1_usize,
                    Some(v) => match v.as_i64() {
                        Some(d) if d < 0 => 48_usize,
                        Some(d) => (d as usize).min(48),
                        None => {
                            return Err(CdpError::invalid_params("'depth' must be an integer"));
                        }
                    },
                };
                let pierce = params
                    .get("pierce")
                    .and_then(JsonValue::as_bool)
                    .unwrap_or(false);
                let script = build_dom_describe_node_js(node_id, max_depth, pierce);
                self.run_dom_js(&tab, &script)
            }
            "DOM.focus" => {
                let tid = self.require_target(target_id)?;
                let tab = self.store.resolve_tab(tid)?;
                let node_id = self.resolve_dom_node_id_from_params(&tab, params)?;
                let expr = format!(
                    "(function() {{ {DOM_REGISTRY_PREAMBLE} var n = ({node_id} === 1) ? document.documentElement : __fNodes[{node_id}]; if (!n || n.nodeType !== 1) throw new Error('Node is not focusable'); if (typeof n.focus === 'function') n.focus(); return true; }})()"
                );
                let eval = tab
                    .evaluate_cdp_sync(
                        expr,
                        feather_viewer::CdpEvalOptions {
                            return_by_value: true,
                            await_promise: false,
                            object_group: None,
                            silent: true,
                        },
                    )
                    .map_err(map_broker_err)?;
                if let Some(ex) = eval.exception {
                    return Err(CdpError::invalid_params(ex));
                }
                Ok(JsonValue::empty_object())
            }
            "DOM.setFileInputFiles" => {
                let tid = self.require_target(target_id)?;
                let raw_files = params
                    .get("files")
                    .and_then(JsonValue::as_array)
                    .ok_or_else(|| CdpError::invalid_params("missing array 'files' parameter"))?;
                let mut paths = Vec::with_capacity(raw_files.len());
                for item in raw_files {
                    let s = item.as_str().ok_or_else(|| {
                        CdpError::invalid_params("'files' entries must be strings")
                    })?;
                    paths.push(s.to_owned());
                }
                // Rule of 2: read and validate host files strictly inside the trusted broker;
                // transfer ONLY basename + MIME + mtime + base64 bytes (never raw paths) to worker.
                let validated = feather_viewer::read_validated_upload_files(&paths)
                    .map_err(CdpError::invalid_params)?;
                let fn_decl = feather_viewer::build_set_file_input_files_fn_declaration(&validated);
                let tab = self.store.resolve_tab(tid)?;
                let (object_id, release_after) = if let Some(oid) =
                    params.get("objectId").and_then(JsonValue::as_str)
                {
                    (oid.to_owned(), false)
                } else {
                    let node_id = self.resolve_dom_node_id_from_params(&tab, params)?;
                    let expr = format!(
                        "(function() {{ {DOM_REGISTRY_PREAMBLE} var n = __fNodes[{node_id}]; if (!n) throw new Error('No node with given id found'); return n; }})()"
                    );
                    let res = tab
                        .evaluate_cdp_sync(
                            expr,
                            feather_viewer::CdpEvalOptions {
                                return_by_value: false,
                                await_promise: false,
                                object_group: None,
                                silent: true,
                            },
                        )
                        .map_err(map_broker_err)?;
                    if let Some(ex) = res.exception {
                        return Err(CdpError::invalid_params(ex));
                    }
                    let oid = res
                        .result
                        .object_id
                        .ok_or_else(|| CdpError::invalid_params("Could not resolve target node"))?;
                    (oid, true)
                };
                let eval = tab
                    .call_function_on_sync(
                        fn_decl,
                        Some(object_id.clone()),
                        Vec::new(),
                        feather_viewer::CdpEvalOptions {
                            return_by_value: true,
                            await_promise: false,
                            object_group: None,
                            silent: true,
                        },
                    )
                    .map_err(map_broker_err)?;
                if release_after {
                    let _ = tab.release_object_sync(&object_id);
                }
                if let Some(ex) = eval.exception {
                    return Err(CdpError::invalid_params(ex));
                }
                Ok(JsonValue::empty_object())
            }
            "DOM.resolveNode" => {
                let tid = self.require_target(target_id)?;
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
                let tab = self.store.resolve_tab(tid)?;
                let expr = format!(
                    "(function() {{ {DOM_REGISTRY_PREAMBLE} var n = ({node_id} === 1) ? document : __fNodes[{node_id}]; if (!n) throw new Error('No node with given id found'); return n; }})()"
                );
                let eval = tab
                    .evaluate_cdp_sync(
                        expr,
                        feather_viewer::CdpEvalOptions {
                            return_by_value: false,
                            await_promise: false,
                            object_group,
                            silent: true,
                        },
                    )
                    .map_err(map_broker_err)?;
                if let Some(ex) = eval.exception {
                    return Err(CdpError::invalid_params(ex));
                }
                Ok(JsonValue::obj([(
                    "object",
                    feather_viewer::cdp_remote_object_to_json(&eval.result),
                )]))
            }
            "DOM.requestNode" => {
                let tid = self.require_target(target_id)?;
                let object_id = params
                    .get("objectId")
                    .and_then(JsonValue::as_str)
                    .ok_or_else(|| {
                        CdpError::invalid_params("missing string 'objectId' parameter")
                    })?;
                let tab = self.store.resolve_tab(tid)?;
                let fn_decl = format!(
                    "function() {{ {DOM_REGISTRY_PREAMBLE} if (!this || typeof this.nodeType !== 'number') return 0; return __fReg(this); }}"
                );
                let eval = tab
                    .call_function_on_sync(
                        fn_decl,
                        Some(object_id.to_owned()),
                        Vec::new(),
                        feather_viewer::CdpEvalOptions {
                            return_by_value: true,
                            await_promise: false,
                            object_group: None,
                            silent: true,
                        },
                    )
                    .map_err(map_broker_err)?;
                if let Some(ex) = eval.exception {
                    return Err(CdpError::invalid_params(ex));
                }
                let node_id = eval
                    .result
                    .value_json
                    .as_deref()
                    .and_then(|s| s.parse::<i64>().ok())
                    .unwrap_or(0);
                if node_id <= 0 {
                    return Err(CdpError::invalid_params(
                        "Object does not refer to a DOM node",
                    ));
                }
                Ok(JsonValue::obj([("nodeId", JsonValue::from(node_id))]))
            }
            "DOM.getBoxModel" => {
                let tid = self.require_target(target_id)?;
                let node_id = params
                    .get("nodeId")
                    .or_else(|| params.get("backendNodeId"))
                    .and_then(JsonValue::as_i64)
                    .ok_or_else(|| {
                        CdpError::invalid_params("missing integer 'nodeId' parameter")
                    })?;
                let tab = self.store.resolve_tab(tid)?;
                let script = build_dom_box_model_js(node_id);
                self.run_dom_js(&tab, &script)
            }
            "Input.dispatchMouseEvent" => {
                let tid = self.require_target(target_id)?;
                let event_type = params
                    .get("type")
                    .and_then(JsonValue::as_str)
                    .ok_or_else(|| CdpError::invalid_params("missing 'type' parameter"))?;
                let x = params
                    .get("x")
                    .and_then(JsonValue::as_f64)
                    .filter(|v| v.is_finite())
                    .ok_or_else(|| CdpError::invalid_params("missing numeric 'x' parameter"))?
                    as f32;
                let y = params
                    .get("y")
                    .and_then(JsonValue::as_f64)
                    .filter(|v| v.is_finite())
                    .ok_or_else(|| CdpError::invalid_params("missing numeric 'y' parameter"))?
                    as f32;
                let button = match params.get("button").and_then(JsonValue::as_str) {
                    Some("middle") => 1,
                    Some("right") => 2,
                    Some("back") => 3,
                    Some("forward") => 4,
                    _ => 0,
                };
                let modifiers = cdp_modifiers(params);
                let tab = self.store.resolve_tab(tid)?;
                let before = tab.snapshot();
                let _meta = match event_type {
                    "mousePressed" => tab
                        .pointer_sync(PointerKind::Down, x, y, button, modifiers)
                        .map_err(map_broker_err)?,
                    "mouseReleased" => tab
                        .pointer_sync(PointerKind::Up, x, y, button, modifiers)
                        .map_err(map_broker_err)?,
                    "mouseMoved" => tab
                        .pointer_sync(PointerKind::Move, x, y, button, modifiers)
                        .map_err(map_broker_err)?,
                    "mouseWheel" => {
                        let dx = params
                            .get("deltaX")
                            .and_then(JsonValue::as_f64)
                            .filter(|v| v.is_finite())
                            .unwrap_or(0.0) as f32;
                        let dy = params
                            .get("deltaY")
                            .and_then(JsonValue::as_f64)
                            .filter(|v| v.is_finite())
                            .unwrap_or(0.0) as f32;
                        tab.wheel_sync(x, y, dx, dy, modifiers)
                            .map_err(map_broker_err)?
                    }
                    other => {
                        return Err(CdpError::invalid_params(format!(
                            "unsupported mouse event type '{other}'"
                        )));
                    }
                };
                self.notify_after_command(
                    tid,
                    &tab,
                    before.navigation_seq,
                    &before.url,
                    &before.title,
                );
                Ok(JsonValue::empty_object())
            }
            "Input.dispatchKeyEvent" => {
                let tid = self.require_target(target_id)?;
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
                    .and_then(|c| u32::try_from(c).ok())
                    .filter(|&c| c != 0)
                    .or_else(|| {
                        params
                            .get("key")
                            .and_then(JsonValue::as_str)
                            .and_then(virtual_key_from_dom_name)
                    })
                    .unwrap_or(0);
                let dom_key = params
                    .get("key")
                    .and_then(JsonValue::as_str)
                    .map(str::to_owned);
                let code = params
                    .get("code")
                    .and_then(JsonValue::as_str)
                    .map(str::to_owned);
                let repeat = params
                    .get("autoRepeat")
                    .and_then(JsonValue::as_bool)
                    .unwrap_or(false);
                let text = params.get("text").and_then(JsonValue::as_str).unwrap_or("");
                let tab = self.store.resolve_tab(tid)?;
                let before = tab.snapshot();
                if matches!(event_type, "keyDown" | "rawKeyDown") && (vk != 0 || dom_key.is_some())
                {
                    let _ = tab
                        .key_sync(true, dom_key.clone(), code.clone(), vk, mods, repeat)
                        .map_err(map_broker_err)?;
                }
                if matches!(event_type, "keyDown" | "char")
                    && !text.is_empty()
                    && !mods.ctrl
                    && !mods.alt
                {
                    let _ = tab.text_input_sync(text).map_err(map_broker_err)?;
                }
                if event_type == "keyUp" {
                    let _ = tab
                        .key_sync(false, dom_key, code, vk, mods, false)
                        .map_err(map_broker_err)?;
                }
                self.notify_after_command(
                    tid,
                    &tab,
                    before.navigation_seq,
                    &before.url,
                    &before.title,
                );
                Ok(JsonValue::empty_object())
            }
            "Input.insertText" => {
                let tid = self.require_target(target_id)?;
                let text = params
                    .get("text")
                    .and_then(JsonValue::as_str)
                    .ok_or_else(|| CdpError::invalid_params("missing 'text' parameter"))?;
                let tab = self.store.resolve_tab(tid)?;
                let before = tab.snapshot();
                let _ = tab.text_input_sync(text).map_err(map_broker_err)?;
                self.notify_after_command(
                    tid,
                    &tab,
                    before.navigation_seq,
                    &before.url,
                    &before.title,
                );
                Ok(JsonValue::empty_object())
            }
            "Emulation.setDeviceMetricsOverride" => {
                let tid = self.require_target(target_id)?;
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
                let tab = self.store.resolve_tab(tid)?;
                let snap = tab.snapshot();
                let (cur_w, cur_h, _) =
                    self.with_state(tid, &snap.url, &snap.title, |st| st.viewport);
                let width = if raw_width == 0 {
                    cur_w
                } else if (1..=16384).contains(&raw_width) {
                    raw_width as u32
                } else {
                    return Err(CdpError::invalid_params("'width' must be in 0..=16384"));
                };
                let height = if raw_height == 0 {
                    cur_h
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
                self.with_state(tid, &snap.url, &snap.title, |st| {
                    st.viewport = (width, height, scale);
                });
                let _ = tab
                    .resize_sync(width, height, scale)
                    .map_err(map_broker_err)?;
                Ok(JsonValue::empty_object())
            }
            "Network.setExtraHTTPHeaders" => {
                let tid = self.require_target(target_id)?;
                let tab = self.store.resolve_tab(tid)?;
                let headers_obj = params
                    .get("headers")
                    .and_then(JsonValue::as_object)
                    .ok_or_else(|| {
                        CdpError::invalid_params("missing object 'headers' parameter")
                    })?;
                let mut headers = Vec::with_capacity(headers_obj.len());
                for (k, v) in headers_obj {
                    let Some(val) = v.as_str() else {
                        return Err(CdpError::invalid_params(
                            "all header values in 'headers' must be strings",
                        ));
                    };
                    if k.bytes().any(|b| b == b'\r' || b == b'\n' || b == 0)
                        || val.bytes().any(|b| b == b'\r' || b == b'\n' || b == 0)
                    {
                        return Err(CdpError::invalid_params(
                            "header names and values must not contain CR, LF, or NUL",
                        ));
                    }
                    headers.push((k.clone(), val.to_owned()));
                }
                tab.set_extra_headers_sync(headers)
                    .map_err(map_broker_err)?;
                Ok(JsonValue::empty_object())
            }
            "Page.handleJavaScriptDialog" | "Feather.setDialogPolicy" => {
                let tid = self.require_target(target_id)?;
                let tab = self.store.resolve_tab(tid)?;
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
                tab.set_dialog_policy_sync(accept, prompt_text)
                    .map_err(map_broker_err)?;
                Ok(JsonValue::empty_object())
            }
            "Feather.getConsoleMessages" => {
                let tid = self.require_target(target_id)?;
                let tab = self.store.resolve_tab(tid)?;
                let clear = params
                    .get("clear")
                    .and_then(JsonValue::as_bool)
                    .unwrap_or(false);
                let entries = tab.console_messages_sync(clear).map_err(map_broker_err)?;
                let messages = entries
                    .into_iter()
                    .map(|e| {
                        JsonValue::obj([
                            ("id", JsonValue::from(e.id)),
                            ("level", JsonValue::from(e.level.as_str())),
                            ("text", JsonValue::from(e.text.as_str())),
                            ("url", JsonValue::from(e.url.as_str())),
                            ("timestampMs", JsonValue::from(e.timestamp_ms)),
                        ])
                    })
                    .collect();
                Ok(JsonValue::obj([("messages", JsonValue::Array(messages))]))
            }
            "Feather.getDialogs" => {
                let tid = self.require_target(target_id)?;
                let tab = self.store.resolve_tab(tid)?;
                let clear = params
                    .get("clear")
                    .and_then(JsonValue::as_bool)
                    .unwrap_or(false);
                let entries = tab.dialogs_sync(clear).map_err(map_broker_err)?;
                let dialogs = entries
                    .into_iter()
                    .map(|e| {
                        let mut obj = JsonValue::obj([
                            ("id", JsonValue::from(e.id)),
                            ("kind", JsonValue::from(e.kind.as_str())),
                            ("message", JsonValue::from(e.message.as_str())),
                            ("accepted", JsonValue::Bool(e.accepted)),
                            ("url", JsonValue::from(e.url.as_str())),
                            ("timestampMs", JsonValue::from(e.timestamp_ms)),
                        ]);
                        if let Some(dv) = e.default_value {
                            obj.set("defaultValue", JsonValue::from(dv.as_str()));
                        }
                        if let Some(resp) = e.response {
                            obj.set("response", JsonValue::from(resp.as_str()));
                        }
                        obj
                    })
                    .collect();
                Ok(JsonValue::obj([("dialogs", JsonValue::Array(dialogs))]))
            }
            "Feather.getNetworkRequests" => {
                let tid = self.require_target(target_id)?;
                let tab = self.store.resolve_tab(tid)?;
                let clear = params
                    .get("clear")
                    .and_then(JsonValue::as_bool)
                    .unwrap_or(false);
                let entries = tab.network_requests_sync(clear).map_err(map_broker_err)?;
                let requests = entries
                    .into_iter()
                    .map(|e| {
                        let mut obj = JsonValue::obj([
                            ("id", JsonValue::from(e.id)),
                            ("method", JsonValue::from(e.method.as_str())),
                            ("url", JsonValue::from(e.url.as_str())),
                            ("finalUrl", JsonValue::from(e.final_url.as_str())),
                            ("status", JsonValue::from(u64::from(e.status))),
                            ("statusText", JsonValue::from(e.status_text.as_str())),
                            ("ok", JsonValue::Bool(e.ok)),
                            ("blocked", JsonValue::Bool(e.blocked)),
                            ("isSubresource", JsonValue::Bool(e.is_subresource)),
                            ("requestBytes", JsonValue::from(e.request_bytes as u64)),
                            ("responseBytes", JsonValue::from(e.response_bytes as u64)),
                            ("durationMs", JsonValue::from(e.duration_ms)),
                            ("timestampMs", JsonValue::from(e.timestamp_ms)),
                        ]);
                        if let Some(ct) = e.content_type {
                            obj.set("contentType", JsonValue::from(ct.as_str()));
                        }
                        if let Some(err) = e.error {
                            obj.set("error", JsonValue::from(err.as_str()));
                        }
                        obj
                    })
                    .collect();
                Ok(JsonValue::obj([("requests", JsonValue::Array(requests))]))
            }
            "Feather.getNetworkRequest" => {
                let tid = self.require_target(target_id)?;
                let tab = self.store.resolve_tab(tid)?;
                let id = params
                    .get("id")
                    .and_then(JsonValue::as_u64)
                    .ok_or_else(|| CdpError::invalid_params("missing integer 'id' parameter"))?;
                let Some(e) = tab.network_request_sync(id).map_err(map_broker_err)? else {
                    return Ok(JsonValue::obj([("found", JsonValue::Bool(false))]));
                };
                let to_hdr_obj = |hdrs: Vec<(String, String)>| {
                    JsonValue::Array(
                        hdrs.into_iter()
                            .map(|(k, v)| {
                                JsonValue::obj([
                                    ("name", JsonValue::from(k.as_str())),
                                    ("value", JsonValue::from(v.as_str())),
                                ])
                            })
                            .collect(),
                    )
                };
                let mut obj = JsonValue::obj([
                    ("found", JsonValue::Bool(true)),
                    ("id", JsonValue::from(e.id)),
                    ("method", JsonValue::from(e.method.as_str())),
                    ("url", JsonValue::from(e.url.as_str())),
                    ("finalUrl", JsonValue::from(e.final_url.as_str())),
                    ("status", JsonValue::from(u64::from(e.status))),
                    ("statusText", JsonValue::from(e.status_text.as_str())),
                    ("ok", JsonValue::Bool(e.ok)),
                    ("blocked", JsonValue::Bool(e.blocked)),
                    ("isSubresource", JsonValue::Bool(e.is_subresource)),
                    ("requestHeaders", to_hdr_obj(e.request_headers)),
                    ("responseHeaders", to_hdr_obj(e.response_headers)),
                    ("requestBytes", JsonValue::from(e.request_bytes as u64)),
                    ("responseBytes", JsonValue::from(e.response_bytes as u64)),
                    ("durationMs", JsonValue::from(e.duration_ms)),
                    ("timestampMs", JsonValue::from(e.timestamp_ms)),
                ]);
                if let Some(ct) = e.content_type {
                    obj.set("contentType", JsonValue::from(ct.as_str()));
                }
                if let Some(err) = e.error {
                    obj.set("error", JsonValue::from(err.as_str()));
                }
                if let Some(body) = e.body_preview {
                    obj.set("bodyPreview", JsonValue::from(body.as_str()));
                }
                Ok(obj)
            }
            "Page.createIsolatedWorld" => {
                let tid = self.require_target(target_id)?;
                let tab = self.store.resolve_tab(tid)?;
                let snap = tab.snapshot();
                let url = if snap.url.is_empty() {
                    "about:blank"
                } else {
                    snap.url.as_str()
                };
                let frame_id = params
                    .get("frameId")
                    .and_then(JsonValue::as_str)
                    .unwrap_or(tid);
                let world_name = params
                    .get("worldName")
                    .and_then(JsonValue::as_str)
                    .unwrap_or("");
                let ctx_id = self.with_state(tid, url, &snap.title, |st| {
                    st.execution_context_id = st.execution_context_id.saturating_add(1);
                    st.execution_context_id
                });
                if let Some(sink) = self.event_sink.get() {
                    sink.emit_event(
                        Some(tid),
                        "Runtime.executionContextCreated",
                        Self::execution_context_params_for(
                            tid, ctx_id, url, world_name, false, frame_id,
                        ),
                    );
                }
                Ok(JsonValue::obj([(
                    "executionContextId",
                    JsonValue::from(ctx_id),
                )]))
            }
            "Page.bringToFront" => {
                let tid = self.require_target(target_id)?;
                self.store.activate_target(tid)?;
                Ok(JsonValue::empty_object())
            }
            "Runtime.addBinding" => {
                let tid = self.require_target(target_id)?;
                let name = params
                    .get("name")
                    .and_then(JsonValue::as_str)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        CdpError::invalid_params("missing or invalid 'name' string parameter")
                    })?;
                let tab = self.store.resolve_tab(tid)?;
                let lit = js_string_literal(name);
                let stub = format!(
                    "if (typeof window[{lit}] !== 'function') {{ window[{lit}] = function() {{}}; }}"
                );
                let _ = tab.evaluate_js_sync(&stub);
                Ok(JsonValue::empty_object())
            }
            "Accessibility.getFullAXTree" => {
                let tid = self.require_target(target_id)?;
                let max_depth = match params.get("depth") {
                    None | Some(JsonValue::Null) => 48_usize,
                    Some(v) => match v.as_i64() {
                        Some(d) if d < 0 => 48_usize,
                        Some(d) => (d as usize).min(48),
                        None => {
                            return Err(CdpError::invalid_params("'depth' must be an integer"));
                        }
                    },
                };
                let tab = self.store.resolve_tab(tid)?;
                let script = build_ax_tree_js(max_depth);
                self.run_dom_js(&tab, &script)
            }
            "DOMSnapshot.captureSnapshot" => {
                let tid = self.require_target(target_id)?;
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
                let tab = self.store.resolve_tab(tid)?;
                let script = build_dom_snapshot_js(tid, &computed_styles);
                self.run_dom_js(&tab, &script)
            }
            "Emulation.clearDeviceMetricsOverride" => {
                let tid = self.require_target(target_id)?;
                let tab = self.store.resolve_tab(tid)?;
                let snap = tab.snapshot();
                self.with_state(tid, &snap.url, &snap.title, |st| {
                    st.viewport = (DEFAULT_VIEWPORT_WIDTH, DEFAULT_VIEWPORT_HEIGHT, 1.0);
                });
                let _ = tab
                    .resize_sync(DEFAULT_VIEWPORT_WIDTH, DEFAULT_VIEWPORT_HEIGHT, 1.0)
                    .map_err(map_broker_err)?;
                Ok(JsonValue::empty_object())
            }
            "Fetch.enable" => {
                let tid = self.require_target(target_id)?;
                let tab = self.store.resolve_tab(tid)?;
                let patterns = feather_viewer::parse_fetch_patterns(params);
                tab.intercept_hub().enable(patterns);
                let snap = tab.snapshot();
                self.with_state(tid, &snap.url, &snap.title, |st| {
                    st.fetch_interception_enabled = true;
                });
                Ok(JsonValue::empty_object())
            }
            "Fetch.disable" => {
                let tid = self.require_target(target_id)?;
                let tab = self.store.resolve_tab(tid)?;
                tab.intercept_hub().disable();
                let snap = tab.snapshot();
                self.with_state(tid, &snap.url, &snap.title, |st| {
                    st.fetch_interception_enabled = false;
                });
                Ok(JsonValue::empty_object())
            }
            "Fetch.continueRequest" => {
                let tid = self.require_target(target_id)?;
                let tab = self.store.resolve_tab(tid)?;
                let (request_id, decision) = feather_viewer::parse_fetch_continue_decision(params)
                    .map_err(CdpError::invalid_params)?;
                tab.intercept_hub()
                    .resolve(&request_id, decision)
                    .map_err(CdpError::invalid_params)?;
                Ok(JsonValue::empty_object())
            }
            "Fetch.fulfillRequest" => {
                let tid = self.require_target(target_id)?;
                let tab = self.store.resolve_tab(tid)?;
                let (request_id, decision) = feather_viewer::parse_fetch_fulfill_decision(params)
                    .map_err(CdpError::invalid_params)?;
                tab.intercept_hub()
                    .resolve(&request_id, decision)
                    .map_err(CdpError::invalid_params)?;
                Ok(JsonValue::empty_object())
            }
            "Fetch.failRequest" => {
                let tid = self.require_target(target_id)?;
                let tab = self.store.resolve_tab(tid)?;
                let (request_id, decision) = feather_viewer::parse_fetch_fail_decision(params)
                    .map_err(CdpError::invalid_params)?;
                tab.intercept_hub()
                    .resolve(&request_id, decision)
                    .map_err(CdpError::invalid_params)?;
                Ok(JsonValue::empty_object())
            }
            _ => Err(CdpError::method_not_found(method)),
        }
    }

    fn has_active_interception(&self) -> bool {
        self.store
            .all_handles()
            .iter()
            .any(|h| h.intercept_hub().is_enabled())
    }

    fn on_browser_close(&self) {
        self.closed.store(true, Ordering::Release);
        self.store.on_browser_close();
    }
}

/// Running CDP server handle for either windowed or headless `--engine feather`.
pub struct FeatherCdpServer {
    server: Option<ServerHandle>,
    event_sink: EventSink,
    addr: SocketAddr,
    browser_id: String,
    is_closed_fn: Box<dyn Fn() -> bool + Send + Sync>,
    shutdown_store_fn: Box<dyn Fn() + Send + Sync>,
}

impl FeatherCdpServer {
    /// Starts a live CDP server driving windowed Feather tabs.
    pub fn start_windowed(
        profile: Arc<FeatherProfile>,
        config: CdpServerConfig,
        proxy: EventLoopProxy<Ev>,
        registry: Arc<WindowedTargetRegistry>,
    ) -> Result<Self, String> {
        let event_sink_cell = Arc::new(OnceLock::new());
        let protocol_states = Arc::new(Mutex::new(HashMap::new()));
        let started_at = Instant::now();
        let backend = Arc::new(FeatherCdpBackend::new(
            WindowedTargetStore {
                proxy,
                registry,
                protocol_states: Arc::clone(&protocol_states),
                event_sink: Arc::clone(&event_sink_cell),
                started_at,
            },
            profile,
            protocol_states,
            Arc::clone(&event_sink_cell),
            started_at,
        ));
        Self::start_with_backend(backend, event_sink_cell, config)
    }

    /// Starts a live CDP server driving headless sandboxed Feather tabs
    /// (with no Win32 or WebView2 GUI window).
    pub fn start_headless(
        profile: Arc<FeatherProfile>,
        config: CdpServerConfig,
        initial_urls: &[String],
    ) -> Result<Self, String> {
        let event_sink_cell = Arc::new(OnceLock::new());
        let protocol_states = Arc::new(Mutex::new(HashMap::new()));
        let started_at = Instant::now();
        let backend = Arc::new(FeatherCdpBackend::new(
            HeadlessTargetStore::new(
                Arc::clone(&profile),
                Arc::clone(&protocol_states),
                Arc::clone(&event_sink_cell),
                started_at,
            ),
            profile,
            protocol_states,
            Arc::clone(&event_sink_cell),
            started_at,
        ));

        if initial_urls.is_empty() {
            backend
                .create_target("about:blank")
                .map_err(|err| format!("failed to open initial headless tab: {err}"))?;
        } else {
            for url in initial_urls {
                backend
                    .create_target(url)
                    .map_err(|err| format!("failed to open headless tab '{url}': {err}"))?;
            }
        }

        Self::start_with_backend(backend, event_sink_cell, config)
    }

    fn start_with_backend<S: TargetStore>(
        backend: Arc<FeatherCdpBackend<S>>,
        event_sink_cell: Arc<OnceLock<EventSink>>,
        config: CdpServerConfig,
    ) -> Result<Self, String> {
        let port = config.port;
        let backend_dyn: Arc<dyn CdpBackend> = backend.clone();
        let server = CdpServer::start(backend_dyn, config)
            .map_err(|err| format!("failed to start feather-cdp on 127.0.0.1:{port}: {err}"))?;
        let event_sink = server.event_sink();
        let _ = event_sink_cell.set(event_sink.clone());
        let addr = server.addr();
        let browser_id = server.browser_id().to_owned();

        let closed_backend = Arc::clone(&backend);
        let shutdown_backend = Arc::clone(&backend);
        Ok(Self {
            server: Some(server),
            event_sink,
            addr,
            browser_id,
            is_closed_fn: Box::new(move || closed_backend.is_closed()),
            shutdown_store_fn: Box::new(move || shutdown_backend.shutdown_store()),
        })
    }

    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    pub fn http_url(&self) -> String {
        format!("http://127.0.0.1:{}", self.addr().port())
    }

    pub fn ws_browser_url(&self) -> String {
        format!(
            "ws://127.0.0.1:{}/devtools/browser/{}",
            self.addr().port(),
            self.browser_id
        )
    }

    pub fn event_sink(&self) -> &EventSink {
        &self.event_sink
    }

    pub fn is_closed(&self) -> bool {
        (self.is_closed_fn)()
    }

    pub fn shutdown(mut self) {
        self.shutdown_inner();
    }

    fn shutdown_inner(&mut self) {
        if let Some(server) = self.server.take() {
            server.shutdown();
        }
        (self.shutdown_store_fn)();
    }
}

impl Drop for FeatherCdpServer {
    fn drop(&mut self) {
        self.shutdown_inner();
    }
}

// =========================================================================
// Helpers
// =========================================================================

fn map_broker_err(err: BrokerError) -> CdpError {
    match err {
        BrokerError::WorkerCrashed => CdpError::server_error("target content worker crashed"),
        BrokerError::InvalidArgument(msg) => CdpError::invalid_params(msg),
        other => CdpError::server_error(other.to_string()),
    }
}

fn current_unix_seconds() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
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
        let mut seen = HashSet::new();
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

fn cdp_headers_object(headers: &[(String, String)]) -> JsonValue {
    let mut map: Vec<(String, String)> = Vec::new();
    for (k, v) in headers {
        if let Some((_, existing)) = map.iter_mut().find(|(ek, _)| ek.eq_ignore_ascii_case(k)) {
            existing.push('\n');
            existing.push_str(v);
        } else {
            map.push((k.clone(), v.clone()));
        }
    }
    let mut obj = JsonValue::empty_object();
    for (k, v) in map {
        obj.set(k, JsonValue::from(v));
    }
    obj
}

fn mime_type_from_content_type(content_type: Option<&str>) -> String {
    content_type
        .and_then(|ct| ct.split(';').next())
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "application/octet-stream".to_owned())
}

fn cdp_resource_type(is_subresource: bool, mime_type: &str) -> &'static str {
    if !is_subresource {
        return "Document";
    }
    if mime_type.contains("javascript") || mime_type.contains("ecmascript") {
        "Script"
    } else if mime_type == "text/css" {
        "Stylesheet"
    } else if mime_type.starts_with("image/") {
        "Image"
    } else if mime_type.starts_with("font/") || mime_type.contains("woff") {
        "Font"
    } else if mime_type.starts_with("audio/") || mime_type.starts_with("video/") {
        "Media"
    } else if mime_type.contains("json") || mime_type.contains("xml") || mime_type == "text/plain" {
        "Fetch"
    } else {
        "Other"
    }
}

fn security_origin(url: &str) -> String {
    let trimmed = url.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("about:blank") {
        return "null".to_owned();
    }
    let Some((scheme, rest)) = trimmed.split_once("://") else {
        return "null".to_owned();
    };
    let lower_scheme = scheme.to_ascii_lowercase();
    if !matches!(lower_scheme.as_str(), "http" | "https" | "ws" | "wss") {
        return "null".to_owned();
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty() {
        return "null".to_owned();
    }
    format!("{lower_scheme}://{authority}")
}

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

fn virtual_key_from_dom_name(name: &str) -> Option<u32> {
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

fn js_string_literal(s: &str) -> String {
    serde_json::to_string(s)
        .unwrap_or_else(|_| "\"\"".to_owned())
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029")
}

const DOM_REGISTRY_PREAMBLE: &str = r#"
var __fNodes = window.__featherCdpNodes;
if (!__fNodes) { __fNodes = [null, document]; window.__featherCdpNodes = __fNodes; }
if (__fNodes[1] !== document) { __fNodes = [null, document]; window.__featherCdpNodes = __fNodes; }
function __fReg(n) {
  if (!n) return 0;
  for (var i = 1; i < __fNodes.length; i++) {
    if (__fNodes[i] === n) return i;
  }
  __fNodes.push(n);
  return __fNodes.length - 1;
}
"#;

fn build_dom_describe_node_js(node_id: i64, max_depth: usize, pierce: bool) -> String {
    let pierce_js = if pierce { "true" } else { "false" };
    format!(
        r#"(function() {{
  {DOM_REGISTRY_PREAMBLE}
  var root = ({node_id} === 1) ? document : __fNodes[{node_id}];
  if (!root) return JSON.stringify({{ error: 'Could not find node with given id' }});
  var maxDepth = {max_depth};
  var pierce = {pierce_js};
  var maxNodes = 10000;
  var count = 1;
  function serialize(node, depth) {{
    var id = __fReg(node);
    var t = node.nodeType || 0;
    var obj = {{
      nodeId: id,
      backendNodeId: id,
      nodeType: t,
      nodeName: node.nodeName || '',
      localName: node.localName || '',
      nodeValue: node.nodeValue || ''
    }};
    var kids = node.childNodes;
    var kidLen = kids ? kids.length : 0;
    if (t === 9) {{
      obj.documentURL = String(location.href || 'about:blank');
      obj.baseURL = String(document.baseURI || location.href || 'about:blank');
      obj.xmlVersion = '';
      obj.childNodeCount = kidLen;
    }} else if (t === 1) {{
      var attrs = [];
      var list = node.attributes;
      if (list) {{
        for (var a = 0; a < list.length; a++) {{
          attrs.push(String(list[a].name || ''));
          attrs.push(String(list[a].value || ''));
        }}
      }}
      obj.attributes = attrs;
      obj.childNodeCount = kidLen;
    }} else if (t === 11) {{
      obj.childNodeCount = kidLen;
    }}
    if ((t === 9 || t === 1 || t === 11) && depth < maxDepth) {{
      var outKids = [];
      for (var i = 0; i < kidLen && count < maxNodes; i++) {{
        count++;
        outKids.push(serialize(kids[i], depth + 1));
      }}
      obj.children = outKids;
    }}
    if (pierce && t === 1 && node.shadowRoot && depth < maxDepth && count < maxNodes) {{
      count++;
      var sr = serialize(node.shadowRoot, depth + 1);
      sr.shadowRootType = node.shadowRoot.mode || 'open';
      obj.shadowRoots = [sr];
    }}
    return obj;
  }}
  return JSON.stringify({{ node: serialize(root, 0) }});
}})()"#
    )
}

fn build_dom_get_document_js(max_depth: usize) -> String {
    format!(
        r#"(function() {{
  window.__featherCdpNodes = [null, document];
  var __fNodes = window.__featherCdpNodes;
  var maxDepth = {max_depth};
  var maxNodes = 10000;
  var count = 1;
  function reg(n) {{
    if (n === document) return 1;
    __fNodes.push(n);
    return __fNodes.length - 1;
  }}
  function serialize(node, depth) {{
    var id = reg(node);
    var t = node.nodeType || 0;
    var obj = {{
      nodeId: id,
      backendNodeId: id,
      nodeType: t,
      nodeName: node.nodeName || '',
      localName: node.localName || '',
      nodeValue: node.nodeValue || ''
    }};
    var kids = node.childNodes;
    var kidLen = kids ? kids.length : 0;
    if (t === 9) {{
      obj.documentURL = String(location.href || 'about:blank');
      obj.baseURL = String(document.baseURI || location.href || 'about:blank');
      obj.xmlVersion = '';
      obj.childNodeCount = kidLen;
    }} else if (t === 1) {{
      var attrs = [];
      var list = node.attributes;
      if (list) {{
        for (var a = 0; a < list.length; a++) {{
          attrs.push(String(list[a].name || ''));
          attrs.push(String(list[a].value || ''));
        }}
      }}
      obj.attributes = attrs;
      obj.childNodeCount = kidLen;
    }} else if (t === 11) {{
      obj.childNodeCount = kidLen;
    }}
    if ((t === 9 || t === 1 || t === 11) && depth < maxDepth) {{
      var outKids = [];
      for (var i = 0; i < kidLen && count < maxNodes; i++) {{
        count++;
        outKids.push(serialize(kids[i], depth + 1));
      }}
      obj.children = outKids;
    }}
    return obj;
  }}
  return JSON.stringify({{ root: serialize(document, 0) }});
}})()"#
    )
}

fn build_dom_query_selector_js(scope_id: i64, selector: &str, all: bool) -> String {
    let sel = js_string_literal(selector);
    if all {
        format!(
            r#"(function() {{
  {DOM_REGISTRY_PREAMBLE}
  var scope = {scope_id} > 0 ? __fNodes[{scope_id}] : document;
  if (!scope || !scope.querySelectorAll) return JSON.stringify({{ error: 'Could not find node with given id' }});
  try {{
    var list = scope.querySelectorAll({sel});
    var ids = [];
    for (var i = 0; i < list.length; i++) ids.push(__fReg(list[i]));
    return JSON.stringify({{ nodeIds: ids }});
  }} catch (e) {{
    return JSON.stringify({{ error: String(e) }});
  }}
}})()"#
        )
    } else {
        format!(
            r#"(function() {{
  {DOM_REGISTRY_PREAMBLE}
  var scope = {scope_id} > 0 ? __fNodes[{scope_id}] : document;
  if (!scope || !scope.querySelector) return JSON.stringify({{ error: 'Could not find node with given id' }});
  try {{
    var found = scope.querySelector({sel});
    return JSON.stringify({{ nodeId: found ? __fReg(found) : 0 }});
  }} catch (e) {{
    return JSON.stringify({{ error: String(e) }});
  }}
}})()"#
        )
    }
}

fn build_dom_outer_html_js(node_id: i64) -> String {
    format!(
        r#"(function() {{
  {DOM_REGISTRY_PREAMBLE}
  var node = {node_id} > 0 ? __fNodes[{node_id}] : null;
  if (!node) return JSON.stringify({{ error: 'Could not find node with given id' }});
  var html = '';
  if (node.nodeType === 9) {{
    html = document.documentElement ? String(document.documentElement.outerHTML || '') : '';
  }} else if (typeof node.outerHTML === 'string') {{
    html = node.outerHTML;
  }} else if (node.nodeValue != null) {{
    html = String(node.nodeValue);
  }}
  return JSON.stringify({{ outerHTML: html }});
}})()"#
    )
}

fn build_dom_box_model_js(node_id: i64) -> String {
    format!(
        r#"(function() {{
  {DOM_REGISTRY_PREAMBLE}
  var node = {node_id} > 0 ? __fNodes[{node_id}] : null;
  if (!node || !node.getBoundingClientRect) return JSON.stringify({{ error: 'Could not compute box model.' }});
  var r = node.getBoundingClientRect();
  var bx0 = Number(r.left || 0), by0 = Number(r.top || 0);
  var bx1 = Number(r.right || (bx0 + Number(r.width || 0)));
  var by1 = Number(r.bottom || (by0 + Number(r.height || 0)));
  var quad = function(x0, y0, x1, y1) {{ return [x0, y0, x1, y0, x1, y1, x0, y1]; }};
  var bq = quad(bx0, by0, bx1, by1);
  return JSON.stringify({{
    model: {{
      content: bq,
      padding: bq,
      border: bq,
      margin: bq,
      width: Math.round(bx1 - bx0),
      height: Math.round(by1 - by0)
    }}
  }});
}})()"#
    )
}

fn build_ax_tree_js(max_depth: usize) -> String {
    format!(
        r#"(function() {{
  {DOM_REGISTRY_PREAMBLE}
  var maxDepth = {max_depth};
  var maxNodes = 4096;
  var skipTags = {{ HEAD:1, META:1, LINK:1, STYLE:1, SCRIPT:1, NOSCRIPT:1, TITLE:1, TEMPLATE:1 }};
  function roleFor(el, tag) {{
    var explicit = el.getAttribute ? el.getAttribute('role') : null;
    if (explicit && String(explicit).trim()) return {{ role: String(explicit).trim(), level: 0 }};
    if (tag === 'H1') return {{ role: 'heading', level: 1 }};
    if (tag === 'H2') return {{ role: 'heading', level: 2 }};
    if (tag === 'H3') return {{ role: 'heading', level: 3 }};
    if (tag === 'H4') return {{ role: 'heading', level: 4 }};
    if (tag === 'H5') return {{ role: 'heading', level: 5 }};
    if (tag === 'H6') return {{ role: 'heading', level: 6 }};
    if (tag === 'A' && el.hasAttribute && el.hasAttribute('href')) return {{ role: 'link', level: 0 }};
    if (tag === 'BUTTON') return {{ role: 'button', level: 0 }};
    if (tag === 'INPUT') {{
      var tp = String((el.getAttribute && el.getAttribute('type')) || 'text').trim().toLowerCase();
      if (tp === 'button' || tp === 'submit' || tp === 'reset') return {{ role: 'button', level: 0 }};
      if (tp === 'checkbox') return {{ role: 'checkbox', level: 0 }};
      if (tp === 'radio') return {{ role: 'radio', level: 0 }};
      return {{ role: 'textbox', level: 0 }};
    }}
    if (tag === 'TEXTAREA') return {{ role: 'textbox', level: 0 }};
    if (tag === 'SELECT') return {{ role: 'combobox', level: 0 }};
    if (tag === 'IMG') return {{ role: 'image', level: 0 }};
    if (tag === 'NAV') return {{ role: 'navigation', level: 0 }};
    if (tag === 'MAIN') return {{ role: 'main', level: 0 }};
    if (tag === 'HEADER') return {{ role: 'banner', level: 0 }};
    if (tag === 'FOOTER') return {{ role: 'contentinfo', level: 0 }};
    if (tag === 'FORM') return {{ role: 'form', level: 0 }};
    if (tag === 'UL' || tag === 'OL') return {{ role: 'list', level: 0 }};
    if (tag === 'LI') return {{ role: 'listitem', level: 0 }};
    if (tag === 'P') return {{ role: 'paragraph', level: 0 }};
    if (tag === 'TABLE') return {{ role: 'table', level: 0 }};
    if (tag === 'TR') return {{ role: 'row', level: 0 }};
    if (tag === 'TH') return {{ role: 'columnheader', level: 0 }};
    if (tag === 'TD') return {{ role: 'cell', level: 0 }};
    if (tag === 'ARTICLE') return {{ role: 'article', level: 0 }};
    if (tag === 'SECTION') return {{ role: 'region', level: 0 }};
    return {{ role: 'generic', level: 0 }};
  }}
  function nameFor(el, tag) {{
    var aria = el.getAttribute ? el.getAttribute('aria-label') : null;
    if (aria && String(aria).trim()) return String(aria).trim().slice(0, 256);
    if (tag === 'IMG') return String((el.getAttribute && el.getAttribute('alt')) || '').trim().slice(0, 256);
    if (tag === 'INPUT') {{
      var v = el.value || (el.getAttribute && (el.getAttribute('value') || el.getAttribute('placeholder') || el.getAttribute('title'))) || '';
      return String(v).trim().slice(0, 256);
    }}
    if (tag === 'H1' || tag === 'H2' || tag === 'H3' || tag === 'H4' || tag === 'H5' || tag === 'H6' || tag === 'A' || tag === 'BUTTON' || tag === 'LABEL') {{
      return String(el.textContent || '').trim().replace(/\s+/g, ' ').slice(0, 256);
    }}
    return String((el.getAttribute && el.getAttribute('title')) || '').trim().slice(0, 256);
  }}
  var nodes = [];
  var stack = [{{ node: document, parentIdx: -1, depth: 0 }}];
  while (stack.length > 0 && nodes.length < maxNodes) {{
    var item = stack.pop();
    var cur = item.node;
    var nt = cur.nodeType || 0;
    if (nt === 9) {{
      var idx = nodes.length;
      nodes.push({{
        nodeId: String(idx + 1),
        ignored: false,
        role: {{ type: 'role', value: 'RootWebArea' }},
        name: {{ type: 'computedString', value: String(document.title || '').trim().slice(0, 256) }},
        backendDOMNodeId: __fReg(cur),
        childIds: []
      }});
      if (item.depth < maxDepth && cur.childNodes) {{
        for (var i = cur.childNodes.length - 1; i >= 0; i--) {{
          stack.push({{ node: cur.childNodes[i], parentIdx: idx, depth: item.depth + 1 }});
        }}
      }}
    }} else if (nt === 1) {{
      var tag = String(cur.tagName || cur.nodeName || '').toUpperCase();
      if (skipTags[tag]) continue;
      if (cur.hasAttribute && cur.hasAttribute('hidden')) continue;
      if (cur.getAttribute && String(cur.getAttribute('aria-hidden') || '').toLowerCase() === 'true') continue;
      if (tag === 'INPUT' && cur.getAttribute && String(cur.getAttribute('type') || '').trim().toLowerCase() === 'hidden') continue;
      var info = roleFor(cur, tag);
      var idx = nodes.length;
      var entry = {{
        nodeId: String(idx + 1),
        ignored: false,
        role: {{ type: 'role', value: info.role }},
        name: {{ type: 'computedString', value: nameFor(cur, tag) }},
        backendDOMNodeId: __fReg(cur),
        childIds: []
      }};
      if (item.parentIdx >= 0) {{
        entry.parentId = String(item.parentIdx + 1);
        nodes[item.parentIdx].childIds.push(entry.nodeId);
      }}
      if (info.level > 0) {{
        entry.properties = [{{ name: 'level', value: {{ type: 'integer', value: info.level }} }}];
      }}
      nodes.push(entry);
      if (item.depth < maxDepth && cur.childNodes) {{
        for (var j = cur.childNodes.length - 1; j >= 0; j--) {{
          stack.push({{ node: cur.childNodes[j], parentIdx: idx, depth: item.depth + 1 }});
        }}
      }}
    }} else if (nt === 3) {{
      var txt = String(cur.nodeValue || '').trim();
      if (!txt) continue;
      var idx = nodes.length;
      var entry = {{
        nodeId: String(idx + 1),
        ignored: false,
        role: {{ type: 'role', value: 'StaticText' }},
        name: {{ type: 'computedString', value: txt.slice(0, 512) }},
        backendDOMNodeId: __fReg(cur),
        childIds: []
      }};
      if (item.parentIdx >= 0) {{
        entry.parentId = String(item.parentIdx + 1);
        nodes[item.parentIdx].childIds.push(entry.nodeId);
      }}
      nodes.push(entry);
    }} else if (nt === 11 && item.depth < maxDepth && cur.childNodes) {{
      for (var k = cur.childNodes.length - 1; k >= 0; k--) {{
        stack.push({{ node: cur.childNodes[k], parentIdx: item.parentIdx, depth: item.depth + 1 }});
      }}
    }}
  }}
  return JSON.stringify({{ nodes: nodes }});
}})()"#
    )
}

fn build_dom_snapshot_js(frame_id: &str, computed_styles: &[String]) -> String {
    let frame_lit = js_string_literal(frame_id);
    let styles_lit = serde_json::to_string(computed_styles).unwrap_or_else(|_| "[]".to_owned());
    format!(
        r#"(function() {{
  {DOM_REGISTRY_PREAMBLE}
  var maxDepth = 48;
  var maxNodes = 4096;
  var styleProps = {styles_lit};
  var strings = [];
  var strMap = Object.create(null);
  function intern(s) {{
    var key = String(s == null ? '' : s);
    if (strMap[key] !== undefined) return strMap[key];
    var idx = strings.length;
    strings.push(key);
    strMap[key] = idx;
    return idx;
  }}
  var docUrlIdx = intern(String(location.href || 'about:blank'));
  var titleIdx = intern(String(document.title || ''));
  var emptyIdx = intern('');
  var encIdx = intern('UTF-8');
  var frameIdIdx = intern({frame_lit});
  var baseUrlIdx = intern(String(document.baseURI || location.href || 'about:blank'));

  var parentIndex = [];
  var nodeType = [];
  var nodeName = [];
  var nodeValue = [];
  var backendNodeId = [];
  var attributes = [];

  var layoutNodeIndex = [];
  var layoutBounds = [];
  var layoutText = [];
  var layoutStyles = [];

  var stack = [{{ node: document, parentIdx: -1, depth: 0 }}];
  while (stack.length > 0 && parentIndex.length < maxNodes) {{
    var item = stack.pop();
    var cur = item.node;
    var curIdx = parentIndex.length;
    var nt = cur.nodeType || 0;
    var nameStr = cur.nodeName || '';
    var valStr = (nt === 3 || nt === 8 || nt === 7) ? String(cur.nodeValue || '') : '';
    var valIdx = intern(valStr);

    parentIndex.push(item.parentIdx);
    nodeType.push(nt);
    nodeName.push(intern(nameStr));
    nodeValue.push(valIdx);
    backendNodeId.push(__fReg(cur));

    var attrs = [];
    if (nt === 1 && cur.attributes) {{
      for (var a = 0; a < cur.attributes.length; a++) {{
        attrs.push(intern(cur.attributes[a].name || ''));
        attrs.push(intern(cur.attributes[a].value || ''));
      }}
    }}
    attributes.push(attrs);

    if (nt === 1 && cur.getBoundingClientRect) {{
      var r = cur.getBoundingClientRect();
      var w = Number(r.width || 0);
      var h = Number(r.height || 0);
      if (w > 0 || h > 0) {{
        layoutNodeIndex.push(curIdx);
        layoutBounds.push([Number(r.left || 0), Number(r.top || 0), w, h]);
        layoutText.push(emptyIdx);
        var sRow = [];
        if (styleProps.length > 0 && typeof getComputedStyle === 'function') {{
          var cs = getComputedStyle(cur);
          for (var sp = 0; sp < styleProps.length; sp++) {{
            var pv = cs && cs.getPropertyValue ? cs.getPropertyValue(styleProps[sp]) : '';
            sRow.push(intern(pv || ''));
          }}
        }}
        layoutStyles.push(sRow);
      }}
    }}

    if (item.depth < maxDepth && cur.childNodes) {{
      for (var i = cur.childNodes.length - 1; i >= 0; i--) {{
        stack.push({{ node: cur.childNodes[i], parentIdx: curIdx, depth: item.depth + 1 }});
      }}
    }}
  }}

  return JSON.stringify({{
    documents: [{{
      documentURL: docUrlIdx,
      title: titleIdx,
      baseURL: baseUrlIdx,
      contentLanguage: emptyIdx,
      encodingName: encIdx,
      publicId: emptyIdx,
      systemId: emptyIdx,
      frameId: frameIdIdx,
      nodes: {{
        parentIndex: parentIndex,
        nodeType: nodeType,
        nodeName: nodeName,
        nodeValue: nodeValue,
        backendNodeId: backendNodeId,
        attributes: attributes
      }},
      layout: {{
        nodeIndex: layoutNodeIndex,
        bounds: layoutBounds,
        text: layoutText,
        styles: layoutStyles
      }},
      textBoxes: {{
        layoutIndex: [],
        bounds: [],
        start: [],
        length: []
      }}
    }}],
    strings: strings
  }});
}})()"#
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn security_origin_extracts_http_and_https_origins() {
        assert_eq!(
            security_origin("http://127.0.0.1:8080/page?a=1#h"),
            "http://127.0.0.1:8080"
        );
        assert_eq!(
            security_origin("HTTPS://Example.com/path"),
            "https://Example.com"
        );
        assert_eq!(security_origin("about:blank"), "null");
        assert_eq!(security_origin("data:text/html,hi"), "null");
        assert_eq!(security_origin(""), "null");
    }

    #[test]
    fn js_string_literal_escapes_quotes_and_line_separators() {
        let escaped = js_string_literal("div[data-x=\"a'b\"]\u{2028}\n");
        assert!(escaped.starts_with('"') && escaped.ends_with('"'));
        assert!(escaped.contains("\\\""));
        assert!(escaped.contains("\\u2028"));
        assert!(escaped.contains("\\n"));
    }

    #[test]
    fn headless_cdp_bridge_timers_scroll_history_images_errors_and_inner_text() {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::sync::atomic::AtomicUsize;
        use std::thread;
        use std::time::Duration;

        let worker_exe =
            crate::feather_tab::discover_worker_exe(None).expect("locate built feather-viewer.exe");

        // Build a real 200x180 RGBA PNG using feather_canvas::encode_png.
        let pixels = vec![0x33u8; 200 * 180 * 4];
        let png_bytes = feather_canvas::encode_png(200, 180, &pixels).expect("encode png");
        let dead_port = {
            let l = TcpListener::bind("127.0.0.1:0").unwrap();
            l.local_addr().unwrap().port()
        };

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind test HTTP server");
        let addr = listener.local_addr().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_srv = Arc::clone(&stop);
        let png_srv = png_bytes.clone();
        let server_thread = thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                if stop_srv.load(Ordering::Acquire) {
                    break;
                }
                let mut stream = stream;
                let mut buf = [0u8; 4096];
                let n = stream.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let path = req
                    .lines()
                    .next()
                    .and_then(|l| l.split_whitespace().nth(1))
                    .unwrap_or("/");
                let (ct, body): (&str, Vec<u8>) = match path {
                    "/banner.png" => ("image/png", png_srv.clone()),
                    "/api" => ("text/plain; charset=utf-8", b"bridge-fetch-ok".to_vec()),
                    "/page1" => (
                        "text/html; charset=utf-8",
                        format!(
                            r#"<!doctype html><html><head><title>Bridge One</title>
<style>
  html, body {{ margin: 0; padding: 0; }}
  img {{ display: block; }}
  #below {{ display: block; width: 200px; height: 40px; background: #00aa44; }}
  .spacer {{ height: 1400px; }}
  #bottom {{ display: block; width: 200px; height: 60px; }}
</style></head><body>
  <style>.inline-only {{ color: blue; }}</style>
  <img src="/banner.png">
  <a id="below" href="/page2">Go Page 2</a>
  <a id="bad" href="http://127.0.0.1:{dead_port}/nope">Broken</a>
  <div class="spacer"></div>
  <button id="bottom" onclick="window.__clickedBottom = true;">Bottom</button>
  <script>
    window.__timerOk = false;
    window.__fetchVal = '';
    setTimeout(function() {{ window.__timerOk = true; }}, 40);
    fetch('/api').then(function(r) {{ return r.text(); }}).then(function(t) {{ window.__fetchVal = t; }});
  </script>
</body></html>"#
                        )
                        .into_bytes(),
                    ),
                    "/page2" => (
                        "text/html; charset=utf-8",
                        b"<!doctype html><html><head><title>Bridge Two</title></head><body><h1>Two</h1></body></html>"
                            .to_vec(),
                    ),
                    _ => ("text/plain", b"not found".to_vec()),
                };
                let status = if path == "/banner.png"
                    || path == "/api"
                    || path == "/page1"
                    || path == "/page2"
                {
                    "200 OK"
                } else {
                    "404 Not Found"
                };
                let head = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: {ct}\r\nCache-Control: no-store\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(&body);
                let _ = stream.flush();
            }
        });

        static SEQ: AtomicUsize = AtomicUsize::new(0);
        let tmp_dir = std::env::temp_dir().join(format!(
            "feather-cdp-bridge-fixes-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&tmp_dir);
        std::fs::create_dir_all(&tmp_dir).unwrap();

        let profile = FeatherProfile::open(
            tmp_dir.clone(),
            worker_exe,
            true,
            crate::BUILTIN_BLOCKLIST,
            None,
        )
        .expect("open FeatherProfile");

        let event_sink_cell = Arc::new(OnceLock::new());
        let protocol_states = Arc::new(Mutex::new(HashMap::new()));
        let started_at = Instant::now();
        let backend = FeatherCdpBackend::new(
            HeadlessTargetStore::new(
                Arc::clone(&profile),
                Arc::clone(&protocol_states),
                Arc::clone(&event_sink_cell),
                started_at,
            ),
            Arc::clone(&profile),
            protocol_states,
            event_sink_cell,
            started_at,
        );
        let page1_url = format!("http://{addr}/page1");
        let page2_url = format!("http://{addr}/page2");
        let target = backend.create_target(&page1_url).expect("create target");
        let tid = target.target_id.as_str();

        let eval = |expr: &str| -> Result<JsonValue, CdpError> {
            backend.dispatch_command(
                Some(tid),
                "Runtime.evaluate",
                &JsonValue::obj([("expression", JsonValue::from(expr))]),
            )
        };

        // Issue 1: wait with ZERO CDP traffic — tab actor must auto-tick setTimeout + fetch().
        let mut async_ready = false;
        for _ in 0..10 {
            thread::sleep(Duration::from_millis(80));
            let res = eval("window.__timerOk + ':' + window.__fetchVal").unwrap();
            if res
                .get("result")
                .and_then(|r| r.get("value"))
                .and_then(JsonValue::as_str)
                == Some("true:bridge-fetch-ok")
            {
                async_ready = true;
                break;
            }
        }
        assert!(
            async_ready,
            "headless tab actor must advance timers and fetch callbacks without CDP traffic"
        );

        // Issue 7: innerText must exclude <style> text.
        let inner = eval("document.body.innerText").unwrap();
        let inner_str = inner
            .get("result")
            .and_then(|r| r.get("value"))
            .and_then(JsonValue::as_str)
            .unwrap();
        assert!(
            !inner_str.contains(".inline-only") && inner_str.contains("Go Page 2"),
            "innerText must exclude <style> text, got: {inner_str:?}"
        );

        // Issue 4: DOM.getBoxModel below unsized 200x180 <img> matches painted layout (top >= 180).
        let q = backend
            .dispatch_command(
                Some(tid),
                "DOM.querySelector",
                &JsonValue::obj([("selector", JsonValue::from("#below"))]),
            )
            .unwrap();
        let node_id = q.get("nodeId").and_then(JsonValue::as_i64).unwrap();
        let bm = backend
            .dispatch_command(
                Some(tid),
                "DOM.getBoxModel",
                &JsonValue::obj([("nodeId", JsonValue::from(node_id))]),
            )
            .unwrap();
        let border = bm
            .get("model")
            .and_then(|m| m.get("border"))
            .and_then(JsonValue::as_array)
            .unwrap();
        let below_top = border[1].as_f64().unwrap();
        assert!(
            below_top >= 179.0,
            "DOM.getBoxModel top={below_top} must account for 180px unsized image"
        );

        // Issue 2: scrollIntoView + click hits the scrolled button, and PageDown scrolls.
        let _ = eval("document.getElementById('bottom').scrollIntoView()").unwrap();
        let btn_y = eval(
            "(() => { const r = document.getElementById('bottom').getBoundingClientRect(); return r.top + r.height / 2; })()",
        )
        .unwrap()
        .get("result")
        .and_then(|r| r.get("value"))
        .and_then(JsonValue::as_f64)
        .unwrap();
        backend
            .dispatch_command(
                Some(tid),
                "Input.dispatchMouseEvent",
                &JsonValue::obj([
                    ("type", JsonValue::from("mousePressed")),
                    ("x", JsonValue::from(50.0)),
                    ("y", JsonValue::from(btn_y)),
                    ("button", JsonValue::from("left")),
                ]),
            )
            .unwrap();
        backend
            .dispatch_command(
                Some(tid),
                "Input.dispatchMouseEvent",
                &JsonValue::obj([
                    ("type", JsonValue::from("mouseReleased")),
                    ("x", JsonValue::from(50.0)),
                    ("y", JsonValue::from(btn_y)),
                    ("button", JsonValue::from("left")),
                ]),
            )
            .unwrap();
        assert_eq!(
            eval("Boolean(window.__clickedBottom)")
                .unwrap()
                .get("result")
                .and_then(|r| r.get("value"))
                .and_then(JsonValue::as_bool),
            Some(true)
        );
        let _ = eval("window.scrollTo(0, 0)").unwrap();
        backend
            .dispatch_command(
                Some(tid),
                "Input.dispatchKeyEvent",
                &JsonValue::obj([
                    ("type", JsonValue::from("keyDown")),
                    ("key", JsonValue::from("PageDown")),
                ]),
            )
            .unwrap();
        let scrolled_y = eval("window.scrollY")
            .unwrap()
            .get("result")
            .and_then(|r| r.get("value"))
            .and_then(JsonValue::as_f64)
            .unwrap();
        assert!(
            scrolled_y > 100.0,
            "PageDown must scroll viewport, got {scrolled_y}"
        );
        let _ = eval("window.scrollTo(0, 0)").unwrap();

        // Issue 6: element.click() to an unreachable host returns an error and preserves page1.
        let bad_res = eval("document.getElementById('bad').click()");
        assert!(
            bad_res.is_err(),
            "element.click() to unreachable host must return CDP error, got {bad_res:?}"
        );
        assert_eq!(
            eval("location.href")
                .unwrap()
                .get("result")
                .and_then(|r| r.get("value"))
                .and_then(JsonValue::as_str),
            Some(page1_url.as_str())
        );

        // Click #below using DOM.getBoxModel coordinates to navigate to /page2.
        backend
            .dispatch_command(
                Some(tid),
                "Input.dispatchMouseEvent",
                &JsonValue::obj([
                    ("type", JsonValue::from("mousePressed")),
                    ("x", JsonValue::from(50.0)),
                    ("y", JsonValue::from(below_top + 20.0)),
                    ("button", JsonValue::from("left")),
                ]),
            )
            .unwrap();
        backend
            .dispatch_command(
                Some(tid),
                "Input.dispatchMouseEvent",
                &JsonValue::obj([
                    ("type", JsonValue::from("mouseReleased")),
                    ("x", JsonValue::from(50.0)),
                    ("y", JsonValue::from(below_top + 20.0)),
                    ("button", JsonValue::from("left")),
                ]),
            )
            .unwrap();
        assert_eq!(
            eval("location.href")
                .unwrap()
                .get("result")
                .and_then(|r| r.get("value"))
                .and_then(JsonValue::as_str),
            Some(page2_url.as_str())
        );

        // Issue 3: Page.getNavigationHistory, Page.navigateToHistoryEntry, and history.back()/forward().
        let hist = backend
            .dispatch_command(
                Some(tid),
                "Page.getNavigationHistory",
                &JsonValue::empty_object(),
            )
            .unwrap();
        let entries = hist.get("entries").and_then(JsonValue::as_array).unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(
            hist.get("currentIndex").and_then(JsonValue::as_i64),
            Some(1)
        );
        let entry0_id = entries[0].get("id").and_then(JsonValue::as_i64).unwrap();

        assert!(
            backend
                .dispatch_command(
                    Some(tid),
                    "Page.navigateToHistoryEntry",
                    &JsonValue::obj([("entryId", JsonValue::from(999_999_i64))]),
                )
                .is_err()
        );
        backend
            .dispatch_command(
                Some(tid),
                "Page.navigateToHistoryEntry",
                &JsonValue::obj([("entryId", JsonValue::from(entry0_id))]),
            )
            .unwrap();
        let hist_back = backend
            .dispatch_command(
                Some(tid),
                "Page.getNavigationHistory",
                &JsonValue::empty_object(),
            )
            .unwrap();
        assert_eq!(
            hist_back.get("currentIndex").and_then(JsonValue::as_i64),
            Some(0)
        );
        assert_eq!(
            hist_back
                .get("entries")
                .and_then(JsonValue::as_array)
                .map(<[_]>::len),
            Some(2)
        );

        let _ = eval("history.forward()").unwrap();
        assert_eq!(
            eval("location.href")
                .unwrap()
                .get("result")
                .and_then(|r| r.get("value"))
                .and_then(JsonValue::as_str),
            Some(page2_url.as_str())
        );
        let _ = eval("history.back()").unwrap();
        assert_eq!(
            eval("location.href")
                .unwrap()
                .get("result")
                .and_then(|r| r.get("value"))
                .and_then(JsonValue::as_str),
            Some(page1_url.as_str())
        );

        backend.shutdown_store();
        stop.store(true, Ordering::Release);
        let _ = std::net::TcpStream::connect(addr);
        let _ = server_thread.join();
        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn cdp_websocket_delivers_standard_events_and_response_bodies() {
        use std::io::{BufRead, BufReader, Read, Write};
        use std::net::{TcpListener, TcpStream};
        use std::sync::atomic::AtomicUsize;
        use std::thread;
        use std::time::Duration;

        use feather_cdp::ws::{
            DEFAULT_MAX_FRAME_BYTES, DEFAULT_MAX_MESSAGE_BYTES, Opcode, WsMessage, read_message,
            write_frame,
        };

        struct WsClient {
            reader: BufReader<TcpStream>,
            writer: TcpStream,
            next_id: i64,
            events: Vec<JsonValue>,
        }

        impl WsClient {
            fn connect(addr: SocketAddr, path: &str) -> Self {
                let mut stream = TcpStream::connect(addr).expect("connect CDP ws");
                stream
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                let req = format!(
                    "GET {path} HTTP/1.1\r\nHost: {addr}\r\nUpgrade: websocket\r\n\
                     Connection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\
                     Sec-WebSocket-Version: 13\r\n\r\n"
                );
                stream.write_all(req.as_bytes()).unwrap();
                stream.flush().unwrap();
                let writer = stream.try_clone().unwrap();
                let mut reader = BufReader::new(stream);
                let mut status = String::new();
                reader.read_line(&mut status).unwrap();
                assert!(status.contains("101"), "expected 101, got {status}");
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    if line == "\r\n" || line.is_empty() {
                        break;
                    }
                }
                Self {
                    reader,
                    writer,
                    next_id: 1,
                    events: Vec::new(),
                }
            }

            fn send_cmd(&mut self, method: &str, params: JsonValue) -> JsonValue {
                let id = self.next_id;
                self.next_id += 1;
                let msg = JsonValue::obj([
                    ("id", JsonValue::from(id)),
                    ("method", JsonValue::from(method)),
                    ("params", params),
                ])
                .to_json_string();
                write_frame(
                    &mut self.writer,
                    Opcode::Text,
                    true,
                    msg.as_bytes(),
                    Some([0x12, 0x34, 0x56, 0x78]),
                )
                .unwrap();
                self.writer.flush().unwrap();
                loop {
                    let frame = read_message(
                        &mut self.reader,
                        false,
                        DEFAULT_MAX_FRAME_BYTES,
                        DEFAULT_MAX_MESSAGE_BYTES,
                        None,
                        |_| Ok(()),
                    )
                    .expect("read ws reply");
                    if let WsMessage::Text(txt) = frame {
                        let parsed = JsonValue::parse(&txt).expect("parse cdp json");
                        if parsed.get("id").and_then(JsonValue::as_i64) == Some(id) {
                            return parsed;
                        }
                        self.events.push(parsed);
                    }
                }
            }

            fn drain_events_for(&mut self, duration: Duration) {
                let _ = self
                    .reader
                    .get_ref()
                    .set_read_timeout(Some(Duration::from_millis(80)));
                let deadline = Instant::now() + duration;
                while Instant::now() < deadline {
                    match read_message(
                        &mut self.reader,
                        false,
                        DEFAULT_MAX_FRAME_BYTES,
                        DEFAULT_MAX_MESSAGE_BYTES,
                        None,
                        |_| Ok(()),
                    ) {
                        Ok(WsMessage::Text(txt)) => {
                            if let Ok(parsed) = JsonValue::parse(&txt) {
                                self.events.push(parsed);
                            }
                        }
                        _ => break,
                    }
                }
                let _ = self
                    .reader
                    .get_ref()
                    .set_read_timeout(Some(Duration::from_secs(5)));
            }
        }

        let worker_exe =
            crate::feather_tab::discover_worker_exe(None).expect("locate built feather-viewer.exe");

        let pixels = vec![0x77u8; 4 * 4 * 4];
        let png_bytes = feather_canvas::encode_png(4, 4, &pixels).expect("encode png");
        let png_srv = png_bytes.clone();

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind test HTTP server");
        let http_addr = listener.local_addr().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_srv = Arc::clone(&stop);
        let server_thread = thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                if stop_srv.load(Ordering::Acquire) {
                    break;
                }
                let mut stream = stream;
                let mut buf = [0u8; 4096];
                let n = stream.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let path = req
                    .lines()
                    .next()
                    .and_then(|l| l.split_whitespace().nth(1))
                    .unwrap_or("/");
                let (status, ct, body): (&str, &str, Vec<u8>) = match path {
                    "/" => (
                        "200 OK",
                        "text/html; charset=utf-8",
                        concat!(
                            "<!doctype html><html><head><title>CDP Events</title></head><body>",
                            "<img src=\"/dot.png\" width=\"4\" height=\"4\">",
                            "<script>",
                            "console.warn('cdp-warn-1');",
                            "window.prompt('Enter token', 'abc');",
                            "fetch('/payload.json').then(r => r.text()).then(t => { window.__json = t; });",
                            "throw new RangeError('cdp-boom');",
                            "</script></body></html>",
                        )
                        .as_bytes()
                        .to_vec(),
                    ),
                    "/payload.json" => (
                        "200 OK",
                        "application/json",
                        br#"{"hello":"cdp"}"#.to_vec(),
                    ),
                    "/dot.png" => ("200 OK", "image/png", png_srv.clone()),
                    _ => ("404 Not Found", "text/plain", b"nope".to_vec()),
                };
                let head = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: {ct}\r\nCache-Control: no-store\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(&body);
                let _ = stream.flush();
            }
        });

        static SEQ: AtomicUsize = AtomicUsize::new(0);
        let tmp_dir = std::env::temp_dir().join(format!(
            "feather-cdp-events-ws-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&tmp_dir);
        std::fs::create_dir_all(&tmp_dir).unwrap();

        let profile = FeatherProfile::open(
            tmp_dir.clone(),
            worker_exe,
            true,
            crate::BUILTIN_BLOCKLIST,
            Some("blocked-cdp.invalid\n"),
        )
        .expect("open profile");

        let cdp_server =
            FeatherCdpServer::start_headless(profile, CdpServerConfig::with_port(0), &[])
                .expect("start headless cdp");

        // Discover the initial target ID from /json/list.
        let mut http = TcpStream::connect(cdp_server.addr()).unwrap();
        http.write_all(
            format!(
                "GET /json/list HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n\r\n",
                cdp_server.addr()
            )
            .as_bytes(),
        )
        .unwrap();
        let mut raw_list = String::new();
        http.read_to_string(&mut raw_list).unwrap();
        let body_json = raw_list.split("\r\n\r\n").nth(1).unwrap();
        let targets = JsonValue::parse(body_json).unwrap();
        let tid = targets.as_array().unwrap()[0]
            .get("id")
            .and_then(JsonValue::as_str)
            .unwrap()
            .to_owned();

        let mut ws = WsClient::connect(cdp_server.addr(), &format!("/devtools/page/{tid}"));
        assert!(
            ws.send_cmd("Runtime.enable", JsonValue::empty_object())
                .get("error")
                .is_none()
        );
        assert!(
            ws.send_cmd("Page.enable", JsonValue::empty_object())
                .get("error")
                .is_none()
        );
        assert!(
            ws.send_cmd("Network.enable", JsonValue::empty_object())
                .get("error")
                .is_none()
        );
        assert!(
            ws.send_cmd(
                "Page.handleJavaScriptDialog",
                JsonValue::obj([
                    ("accept", JsonValue::Bool(true)),
                    ("promptText", JsonValue::from("secret-val")),
                ]),
            )
            .get("error")
            .is_none()
        );

        let nav = ws.send_cmd(
            "Page.navigate",
            JsonValue::obj([("url", JsonValue::from(format!("http://{http_addr}/")))]),
        );
        assert!(nav.get("error").is_none(), "navigate failed: {nav:?}");

        // Wait for async fetch('/payload.json') to complete and events to arrive.
        for _ in 0..15 {
            let check = ws.send_cmd(
                "Runtime.evaluate",
                JsonValue::obj([("expression", JsonValue::from("window.__json || ''"))]),
            );
            if check
                .get("result")
                .and_then(|r| r.get("result"))
                .and_then(|r| r.get("value"))
                .and_then(JsonValue::as_str)
                .is_some_and(|s| s.contains("cdp"))
            {
                break;
            }
            thread::sleep(Duration::from_millis(40));
        }

        // Trigger a blocked subresource fetch to verify Network.loadingFailed.
        let _ = ws.send_cmd(
            "Runtime.evaluate",
            JsonValue::obj([(
                "expression",
                JsonValue::from("fetch('http://blocked-cdp.invalid/t.js').catch(() => {})"),
            )]),
        );
        for _ in 0..10 {
            ws.drain_events_for(Duration::from_millis(60));
            if ws.events.iter().any(|e| {
                e.get("method").and_then(JsonValue::as_str) == Some("Network.loadingFailed")
            }) {
                break;
            }
        }

        let has_event = |method: &str| {
            ws.events
                .iter()
                .any(|e| e.get("method").and_then(JsonValue::as_str) == Some(method))
        };

        assert!(
            ws.events.iter().any(|e| {
                e.get("method").and_then(JsonValue::as_str) == Some("Runtime.consoleAPICalled")
                    && e.get("params")
                        .and_then(|p| p.get("type"))
                        .and_then(JsonValue::as_str)
                        == Some("warning")
                    && e.get("params")
                        .and_then(|p| p.get("args"))
                        .and_then(JsonValue::as_array)
                        .and_then(|a| a.first())
                        .and_then(|v| v.get("value"))
                        .and_then(JsonValue::as_str)
                        .is_some_and(|s| s.contains("cdp-warn-1"))
            }),
            "expected Runtime.consoleAPICalled warning event in {:?}",
            ws.events
        );
        assert!(
            ws.events.iter().any(|e| {
                e.get("method").and_then(JsonValue::as_str) == Some("Runtime.exceptionThrown")
                    && e.get("params")
                        .and_then(|p| p.get("exceptionDetails"))
                        .and_then(|d| d.get("text"))
                        .and_then(JsonValue::as_str)
                        .is_some_and(|s| s.contains("RangeError") && s.contains("cdp-boom"))
            }),
            "expected Runtime.exceptionThrown event in {:?}",
            ws.events
        );
        assert!(
            ws.events.iter().any(|e| {
                e.get("method").and_then(JsonValue::as_str) == Some("Page.javascriptDialogOpening")
                    && e.get("params")
                        .and_then(|p| p.get("type"))
                        .and_then(JsonValue::as_str)
                        == Some("prompt")
                    && e.get("params")
                        .and_then(|p| p.get("defaultPrompt"))
                        .and_then(JsonValue::as_str)
                        == Some("abc")
            }),
            "expected Page.javascriptDialogOpening event in {:?}",
            ws.events
        );
        assert!(
            ws.events.iter().any(|e| {
                e.get("method").and_then(JsonValue::as_str) == Some("Page.javascriptDialogClosed")
                    && e.get("params")
                        .and_then(|p| p.get("result"))
                        .and_then(JsonValue::as_bool)
                        == Some(true)
                    && e.get("params")
                        .and_then(|p| p.get("userInput"))
                        .and_then(JsonValue::as_str)
                        == Some("secret-val")
            }),
            "expected Page.javascriptDialogClosed event in {:?}",
            ws.events
        );
        assert!(has_event("Network.requestWillBeSent"));
        assert!(has_event("Network.responseReceived"));
        assert!(has_event("Network.loadingFinished"));
        assert!(has_event("Network.loadingFailed"));

        // Find requestIds from Network.responseReceived events for /payload.json and /dot.png.
        let find_req_id = |suffix: &str| -> String {
            ws.events
                .iter()
                .find_map(|e| {
                    if e.get("method").and_then(JsonValue::as_str)
                        != Some("Network.responseReceived")
                    {
                        return None;
                    }
                    let url = e
                        .get("params")
                        .and_then(|p| p.get("response"))
                        .and_then(|r| r.get("url"))
                        .and_then(JsonValue::as_str)?;
                    if url.ends_with(suffix) {
                        e.get("params")
                            .and_then(|p| p.get("requestId"))
                            .and_then(JsonValue::as_str)
                            .map(str::to_owned)
                    } else {
                        None
                    }
                })
                .unwrap_or_else(|| panic!("missing responseReceived for {suffix}"))
        };

        let json_req_id = find_req_id("/payload.json");
        let png_req_id = find_req_id("/dot.png");

        let json_body_resp = ws.send_cmd(
            "Network.getResponseBody",
            JsonValue::obj([("requestId", JsonValue::from(json_req_id.as_str()))]),
        );
        assert_eq!(
            json_body_resp
                .get("result")
                .and_then(|r| r.get("body"))
                .and_then(JsonValue::as_str),
            Some(r#"{"hello":"cdp"}"#)
        );
        assert_eq!(
            json_body_resp
                .get("result")
                .and_then(|r| r.get("base64Encoded"))
                .and_then(JsonValue::as_bool),
            Some(false)
        );

        let png_body_resp = ws.send_cmd(
            "Network.getResponseBody",
            JsonValue::obj([("requestId", JsonValue::from(png_req_id.as_str()))]),
        );
        assert_eq!(
            png_body_resp
                .get("result")
                .and_then(|r| r.get("base64Encoded"))
                .and_then(JsonValue::as_bool),
            Some(true)
        );
        assert_eq!(
            png_body_resp
                .get("result")
                .and_then(|r| r.get("body"))
                .and_then(JsonValue::as_str),
            Some(base64_encode(&png_bytes).as_str())
        );

        let missing_body = ws.send_cmd(
            "Network.getResponseBody",
            JsonValue::obj([("requestId", JsonValue::from("999999"))]),
        );
        assert!(missing_body.get("error").is_some());

        cdp_server.shutdown();
        stop.store(true, Ordering::Release);
        let _ = TcpStream::connect(http_addr);
        let _ = server_thread.join();
        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn cdp_network_cookies_and_cache_controls_work_end_to_end() {
        use std::io::{Read, Write};
        use std::net::{TcpListener, TcpStream};
        use std::sync::atomic::AtomicUsize;
        use std::thread;

        let worker_exe =
            crate::feather_tab::discover_worker_exe(None).expect("locate built feather-viewer.exe");

        let cached_hits = Arc::new(AtomicUsize::new(0));
        let cached_hits_srv = Arc::clone(&cached_hits);
        let last_cookie_hdr = Arc::new(Mutex::new(String::new()));
        let last_cookie_srv = Arc::clone(&last_cookie_hdr);

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind test HTTP server");
        let addr = listener.local_addr().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_srv = Arc::clone(&stop);
        let server_thread = thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                if stop_srv.load(Ordering::Acquire) {
                    break;
                }
                let mut stream = stream;
                let mut buf = [0u8; 4096];
                let n = stream.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let path = req
                    .lines()
                    .next()
                    .and_then(|l| l.split_whitespace().nth(1))
                    .unwrap_or("/");
                let cookie_line = req
                    .lines()
                    .find(|l| l.to_ascii_lowercase().starts_with("cookie:"))
                    .map(|l| l.split_once(':').map_or("", |(_, v)| v).trim().to_owned())
                    .unwrap_or_default();
                let (ct, cache_ctrl, body): (&str, &str, Vec<u8>) = match path {
                    "/app" => (
                        "text/html; charset=utf-8",
                        "no-store",
                        b"<!doctype html><html><head><title>Cookies</title></head><body>ok</body></html>"
                            .to_vec(),
                    ),
                    "/echo-cookie" => {
                        *last_cookie_srv.lock().unwrap() = cookie_line.clone();
                        (
                            "text/html; charset=utf-8",
                            "no-store",
                            format!(
                                "<!doctype html><html><body><p id=\"c\">{cookie_line}</p></body></html>"
                            )
                            .into_bytes(),
                        )
                    }
                    "/cached" => {
                        let count = cached_hits_srv.fetch_add(1, Ordering::SeqCst) + 1;
                        (
                            "text/html; charset=utf-8",
                            "public, max-age=600",
                            format!("<!doctype html><html><body>hit-{count}</body></html>")
                                .into_bytes(),
                        )
                    }
                    _ => ("text/plain", "no-store", b"missing".to_vec()),
                };
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: {ct}\r\nCache-Control: {cache_ctrl}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(&body);
                let _ = stream.flush();
            }
        });

        static SEQ: AtomicUsize = AtomicUsize::new(0);
        let tmp_dir = std::env::temp_dir().join(format!(
            "feather-cdp-cookies-cache-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&tmp_dir);
        std::fs::create_dir_all(&tmp_dir).unwrap();

        let profile = FeatherProfile::open(
            tmp_dir.clone(),
            worker_exe,
            true,
            crate::BUILTIN_BLOCKLIST,
            None,
        )
        .expect("open profile");

        let event_sink_cell = Arc::new(OnceLock::new());
        let protocol_states = Arc::new(Mutex::new(HashMap::new()));
        let started_at = Instant::now();
        let backend = FeatherCdpBackend::new(
            HeadlessTargetStore::new(
                Arc::clone(&profile),
                Arc::clone(&protocol_states),
                Arc::clone(&event_sink_cell),
                started_at,
            ),
            Arc::clone(&profile),
            protocol_states,
            event_sink_cell,
            started_at,
        );

        let app_url = format!("http://{addr}/app");
        let echo_url = format!("http://{addr}/echo-cookie");
        let cached_url = format!("http://{addr}/cached");
        let target = backend.create_target(&app_url).expect("create target");
        let tid = target.target_id.as_str();

        let eval_str = |expr: &str| -> String {
            backend
                .dispatch_command(
                    Some(tid),
                    "Runtime.evaluate",
                    &JsonValue::obj([("expression", JsonValue::from(expr))]),
                )
                .unwrap()
                .get("result")
                .and_then(|r| r.get("value"))
                .and_then(JsonValue::as_str)
                .unwrap_or("")
                .to_owned()
        };

        // 1. Network.setCookie (non-HttpOnly) immediately reflects in worker document.cookie.
        let future_exp = (current_unix_seconds() + 3600) as f64;
        let set_res = backend
            .dispatch_command(
                Some(tid),
                "Network.setCookie",
                &JsonValue::obj([
                    ("name", JsonValue::from("visible")),
                    ("value", JsonValue::from("yes123")),
                    ("url", JsonValue::from(app_url.as_str())),
                    ("path", JsonValue::from("/")),
                    ("sameSite", JsonValue::from("Strict")),
                    ("expires", JsonValue::from(future_exp)),
                ]),
            )
            .unwrap();
        assert_eq!(
            set_res.get("success").and_then(JsonValue::as_bool),
            Some(true)
        );
        assert!(
            eval_str("document.cookie").contains("visible=yes123"),
            "worker document.cookie must reflect Network.setCookie immediately"
        );

        // 2. Network.setCookies sets an HttpOnly cookie + another host cookie.
        backend
            .dispatch_command(
                Some(tid),
                "Network.setCookies",
                &JsonValue::obj([(
                    "cookies",
                    JsonValue::Array(vec![
                        JsonValue::obj([
                            ("name", JsonValue::from("secret")),
                            ("value", JsonValue::from("hidden")),
                            ("url", JsonValue::from(app_url.as_str())),
                            ("path", JsonValue::from("/")),
                            ("httpOnly", JsonValue::Bool(true)),
                        ]),
                        JsonValue::obj([
                            ("name", JsonValue::from("other")),
                            ("value", JsonValue::from("val")),
                            ("domain", JsonValue::from(".other.example")),
                            ("path", JsonValue::from("/")),
                        ]),
                    ]),
                )]),
            )
            .unwrap();

        // HttpOnly must stay invisible to JS document.cookie but be sent on HTTP requests.
        let js_cookies = eval_str("document.cookie");
        assert!(js_cookies.contains("visible=yes123"));
        assert!(!js_cookies.contains("secret=hidden"));

        // 3. Network.getCookies with `urls` filter returns only matching cookies + standard fields.
        let filtered = backend
            .dispatch_command(
                Some(tid),
                "Network.getCookies",
                &JsonValue::obj([(
                    "urls",
                    JsonValue::Array(vec![JsonValue::from(echo_url.as_str())]),
                )]),
            )
            .unwrap();
        let arr = filtered
            .get("cookies")
            .and_then(JsonValue::as_array)
            .unwrap();
        assert_eq!(
            arr.len(),
            2,
            "expected 2 cookies for {echo_url}, got {arr:?}"
        );
        let vis_cookie = arr
            .iter()
            .find(|c| c.get("name").and_then(JsonValue::as_str) == Some("visible"))
            .unwrap();
        assert_eq!(
            vis_cookie.get("session").and_then(JsonValue::as_bool),
            Some(false)
        );
        assert_eq!(
            vis_cookie.get("sameSite").and_then(JsonValue::as_str),
            Some("Strict")
        );
        assert_eq!(vis_cookie.get("size").and_then(JsonValue::as_u64), Some(13));
        assert!(
            vis_cookie
                .get("expires")
                .and_then(JsonValue::as_f64)
                .is_some_and(|e| e > 0.0)
        );
        let sec_cookie = arr
            .iter()
            .find(|c| c.get("name").and_then(JsonValue::as_str) == Some("secret"))
            .unwrap();
        assert_eq!(
            sec_cookie.get("session").and_then(JsonValue::as_bool),
            Some(true)
        );
        assert_eq!(
            sec_cookie.get("expires").and_then(JsonValue::as_f64),
            Some(-1.0)
        );

        // Navigate to /echo-cookie and confirm both visible + HttpOnly secret arrived over HTTP.
        backend
            .dispatch_command(
                Some(tid),
                "Page.navigate",
                &JsonValue::obj([("url", JsonValue::from(echo_url.as_str()))]),
            )
            .unwrap();
        let sent_hdr = last_cookie_hdr.lock().unwrap().clone();
        assert!(
            sent_hdr.contains("visible=yes123") && sent_hdr.contains("secret=hidden"),
            "expected both cookies in HTTP Cookie header, got {sent_hdr:?}"
        );

        // 4. Network.deleteCookies removes `visible` and immediately updates document.cookie.
        backend
            .dispatch_command(
                Some(tid),
                "Network.deleteCookies",
                &JsonValue::obj([
                    ("name", JsonValue::from("visible")),
                    ("url", JsonValue::from(echo_url.as_str())),
                ]),
            )
            .unwrap();
        assert!(
            !eval_str("document.cookie").contains("visible=yes123"),
            "document.cookie must reflect Network.deleteCookies immediately"
        );

        // 5. Cache behavior: cached resource hits server once, then served from cache.
        backend
            .dispatch_command(
                Some(tid),
                "Page.navigate",
                &JsonValue::obj([("url", JsonValue::from(cached_url.as_str()))]),
            )
            .unwrap();
        assert_eq!(cached_hits.load(Ordering::SeqCst), 1);

        backend
            .dispatch_command(
                Some(tid),
                "Page.navigate",
                &JsonValue::obj([("url", JsonValue::from(cached_url.as_str()))]),
            )
            .unwrap();
        assert_eq!(
            cached_hits.load(Ordering::SeqCst),
            1,
            "second navigation must hit HttpCache"
        );

        // 6. Network.setCacheDisabled(true) bypasses HttpCache and hits origin again.
        backend
            .dispatch_command(
                Some(tid),
                "Network.setCacheDisabled",
                &JsonValue::obj([("cacheDisabled", JsonValue::Bool(true))]),
            )
            .unwrap();
        backend
            .dispatch_command(
                Some(tid),
                "Page.navigate",
                &JsonValue::obj([("url", JsonValue::from(cached_url.as_str()))]),
            )
            .unwrap();
        assert_eq!(
            cached_hits.load(Ordering::SeqCst),
            2,
            "setCacheDisabled(true) must bypass HttpCache"
        );

        // Re-enable cache: cached entry from hit 1 is still present unless cleared.
        backend
            .dispatch_command(
                Some(tid),
                "Network.setCacheDisabled",
                &JsonValue::obj([("cacheDisabled", JsonValue::Bool(false))]),
            )
            .unwrap();
        backend
            .dispatch_command(
                Some(tid),
                "Page.navigate",
                &JsonValue::obj([("url", JsonValue::from(cached_url.as_str()))]),
            )
            .unwrap();
        assert_eq!(cached_hits.load(Ordering::SeqCst), 2);

        // 7. Network.clearBrowserCache evicts the cached entry so next navigation hits origin.
        backend
            .dispatch_command(
                Some(tid),
                "Network.clearBrowserCache",
                &JsonValue::empty_object(),
            )
            .unwrap();
        backend
            .dispatch_command(
                Some(tid),
                "Page.navigate",
                &JsonValue::obj([("url", JsonValue::from(cached_url.as_str()))]),
            )
            .unwrap();
        assert_eq!(
            cached_hits.load(Ordering::SeqCst),
            3,
            "clearBrowserCache must evict cached entry"
        );

        backend.shutdown_store();
        stop.store(true, Ordering::Release);
        let _ = TcpStream::connect(addr);
        let _ = server_thread.join();
        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn cdp_set_user_agent_override_updates_http_headers_and_navigator() {
        use std::io::{Read, Write};
        use std::net::{TcpListener, TcpStream};
        use std::time::Duration;

        let Ok(worker_exe) = crate::feather_tab::discover_worker_exe(None) else {
            return;
        };
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr = listener.local_addr().expect("local_addr");
        let stop = Arc::new(AtomicBool::new(false));
        let stop_srv = Arc::clone(&stop);
        let last_ua = Arc::new(Mutex::new(String::new()));
        let last_ua_srv = Arc::clone(&last_ua);
        let last_lang = Arc::new(Mutex::new(String::new()));
        let last_lang_srv = Arc::clone(&last_lang);

        let server_thread = std::thread::spawn(move || {
            for incoming in listener.incoming() {
                if stop_srv.load(Ordering::Acquire) {
                    break;
                }
                let Ok(mut stream) = incoming else { break };
                let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                let mut buf = [0u8; 4096];
                let n = stream.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let mut ua = String::new();
                let mut al = String::new();
                for line in req.lines() {
                    if let Some((k, v)) = line.split_once(':') {
                        if k.eq_ignore_ascii_case("user-agent") {
                            ua = v.trim().to_owned();
                        } else if k.eq_ignore_ascii_case("accept-language") {
                            al = v.trim().to_owned();
                        }
                    }
                }
                *last_ua_srv.lock().unwrap() = ua;
                *last_lang_srv.lock().unwrap() = al;
                let body = "<!doctype html><html><body><p id=x>ua</p><script>window.__ok = 1;</script></body></html>";
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nCache-Control: no-store\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.flush();
            }
        });

        let tmp_dir =
            std::env::temp_dir().join(format!("feather-cdp-ua-test-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&tmp_dir);
        let profile = FeatherProfile::open(tmp_dir.clone(), worker_exe, false, "", None).unwrap();
        let event_sink_cell = Arc::new(OnceLock::new());
        let protocol_states = Arc::new(Mutex::new(HashMap::new()));
        let started_at = Instant::now();
        let backend = FeatherCdpBackend::new(
            HeadlessTargetStore::new(
                Arc::clone(&profile),
                Arc::clone(&protocol_states),
                Arc::clone(&event_sink_cell),
                started_at,
            ),
            Arc::clone(&profile),
            protocol_states,
            event_sink_cell,
            started_at,
        );
        let target = backend.create_target("about:blank").unwrap();
        let tid = target.target_id.as_str();

        let eval_str = |expr: &str| -> String {
            let res = backend
                .dispatch_command(
                    Some(tid),
                    "Runtime.evaluate",
                    &JsonValue::obj([("expression", JsonValue::from(expr))]),
                )
                .unwrap();
            res.get("result")
                .and_then(|r| r.get("value"))
                .and_then(JsonValue::as_str)
                .unwrap_or("")
                .to_owned()
        };

        // 1. Network.setUserAgentOverride overrides HTTP headers and JS navigator.
        backend
            .dispatch_command(
                Some(tid),
                "Network.setUserAgentOverride",
                &JsonValue::obj([
                    ("userAgent", JsonValue::from("FeatherTestBot/2.0")),
                    ("acceptLanguage", JsonValue::from("fr-FR,fr;q=0.9,en;q=0.8")),
                    ("platform", JsonValue::from("Linux x86_64")),
                ]),
            )
            .unwrap();
        let page_url = format!("http://{addr}/page");
        backend
            .dispatch_command(
                Some(tid),
                "Page.navigate",
                &JsonValue::obj([("url", JsonValue::from(page_url.as_str()))]),
            )
            .unwrap();
        assert_eq!(last_ua.lock().unwrap().as_str(), "FeatherTestBot/2.0");
        assert_eq!(
            last_lang.lock().unwrap().as_str(),
            "fr-FR,fr;q=0.9,en;q=0.8"
        );
        assert_eq!(eval_str("navigator.userAgent"), "FeatherTestBot/2.0");
        assert_eq!(eval_str("navigator.platform"), "Linux x86_64");
        assert_eq!(eval_str("navigator.language"), "fr-FR");
        assert_eq!(eval_str("navigator.languages.join(',')"), "fr-FR,fr,en");

        // 2. Emulation.setUserAgentOverride dynamically updates the live page without reload.
        backend
            .dispatch_command(
                Some(tid),
                "Emulation.setUserAgentOverride",
                &JsonValue::obj([
                    ("userAgent", JsonValue::from("MobileFeather/3.0")),
                    ("acceptLanguage", JsonValue::from("ja-JP")),
                    ("platform", JsonValue::from("iPhone")),
                ]),
            )
            .unwrap();
        assert_eq!(eval_str("navigator.userAgent"), "MobileFeather/3.0");
        assert_eq!(eval_str("navigator.platform"), "iPhone");
        assert_eq!(eval_str("navigator.language"), "ja-JP");

        backend.shutdown_store();
        stop.store(true, Ordering::Release);
        let _ = TcpStream::connect(addr);
        let _ = server_thread.join();
        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn cdp_emulated_media_and_script_execution_disabled_work_end_to_end() {
        let Ok(worker_exe) = crate::feather_tab::discover_worker_exe(None) else {
            return;
        };
        let tmp_dir =
            std::env::temp_dir().join(format!("feather-cdp-media-js-test-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&tmp_dir);
        let profile = FeatherProfile::open(tmp_dir.clone(), worker_exe, false, "", None).unwrap();
        let event_sink_cell = Arc::new(OnceLock::new());
        let protocol_states = Arc::new(Mutex::new(HashMap::new()));
        let started_at = Instant::now();
        let backend = FeatherCdpBackend::new(
            HeadlessTargetStore::new(
                Arc::clone(&profile),
                Arc::clone(&protocol_states),
                Arc::clone(&event_sink_cell),
                started_at,
            ),
            Arc::clone(&profile),
            protocol_states,
            event_sink_cell,
            started_at,
        );
        let html = "<!doctype html><html><head><style>\
            #box { color: rgb(1, 2, 3); }\
            @media (prefers-color-scheme: dark) { #box { color: rgb(200, 210, 220); } }\
            @media print { #box { color: rgb(10, 20, 30); } }\
            @media (scripting: none) { #sc { color: rgb(99, 88, 77); } }\
            </style></head><body>\
            <div id=box>hello</div><div id=sc>s</div>\
            <noscript><p id=ns>fallback-text</p></noscript>\
            <script>window.__ran = 'yes';</script>\
            </body></html>";
        let data_url = format!("data:text/html;charset=utf-8,{}", url_encode_simple(html));
        let target = backend.create_target(&data_url).unwrap();
        let tid = target.target_id.as_str();

        let eval_str = |expr: &str| -> String {
            let res = backend
                .dispatch_command(
                    Some(tid),
                    "Runtime.evaluate",
                    &JsonValue::obj([("expression", JsonValue::from(expr))]),
                )
                .unwrap();
            res.get("result")
                .and_then(|r| r.get("value"))
                .and_then(JsonValue::as_str)
                .unwrap_or("")
                .to_owned()
        };
        let eval_bool = |expr: &str| -> bool {
            let res = backend
                .dispatch_command(
                    Some(tid),
                    "Runtime.evaluate",
                    &JsonValue::obj([("expression", JsonValue::from(expr))]),
                )
                .unwrap();
            res.get("result")
                .and_then(|r| r.get("value"))
                .and_then(JsonValue::as_bool)
                .unwrap_or(false)
        };

        // Default: screen + light + scripting enabled.
        assert_eq!(eval_str("window.__ran"), "yes");
        assert!(eval_bool("window.matchMedia('screen').matches"));
        assert!(!eval_bool("window.matchMedia('print').matches"));
        assert!(eval_bool(
            "window.matchMedia('(prefers-color-scheme: light)').matches"
        ));
        assert!(!eval_bool(
            "window.matchMedia('(prefers-color-scheme: dark)').matches"
        ));
        assert_eq!(
            eval_str("getComputedStyle(document.getElementById('box')).color"),
            "rgb(1, 2, 3)"
        );

        // 1. Emulate dark mode.
        backend
            .dispatch_command(
                Some(tid),
                "Emulation.setEmulatedMedia",
                &JsonValue::obj([(
                    "features",
                    JsonValue::Array(vec![JsonValue::obj([
                        ("name", JsonValue::from("prefers-color-scheme")),
                        ("value", JsonValue::from("dark")),
                    ])]),
                )]),
            )
            .unwrap();
        assert!(eval_bool(
            "window.matchMedia('(prefers-color-scheme: dark)').matches"
        ));
        assert!(!eval_bool(
            "window.matchMedia('(prefers-color-scheme: light)').matches"
        ));
        assert_eq!(
            eval_str("getComputedStyle(document.getElementById('box')).color"),
            "rgb(200, 210, 220)"
        );

        // 2. Emulate print media.
        backend
            .dispatch_command(
                Some(tid),
                "Emulation.setEmulatedMedia",
                &JsonValue::obj([("media", JsonValue::from("print"))]),
            )
            .unwrap();
        assert!(eval_bool("window.matchMedia('print').matches"));
        assert!(!eval_bool("window.matchMedia('screen').matches"));
        assert_eq!(
            eval_str("getComputedStyle(document.getElementById('box')).color"),
            "rgb(10, 20, 30)"
        );

        // 3. Disable script execution and reload: <script> skipped, <noscript> parsed, @media (scripting: none) matches.
        backend
            .dispatch_command(
                Some(tid),
                "Emulation.setScriptExecutionDisabled",
                &JsonValue::obj([("value", JsonValue::Bool(true))]),
            )
            .unwrap();
        backend
            .dispatch_command(
                Some(tid),
                "Page.navigate",
                &JsonValue::obj([("url", JsonValue::from(data_url.as_str()))]),
            )
            .unwrap();
        assert_eq!(eval_str("typeof window.__ran"), "undefined");
        assert_eq!(
            eval_str(
                "document.getElementById('ns') ? document.getElementById('ns').textContent : ''"
            ),
            "fallback-text"
        );
        assert!(eval_bool("window.matchMedia('(scripting: none)').matches"));
        assert_eq!(
            eval_str("getComputedStyle(document.getElementById('sc')).color"),
            "rgb(99, 88, 77)"
        );

        // Re-enable script execution: navigation runs <script> again.
        backend
            .dispatch_command(
                Some(tid),
                "Emulation.setScriptExecutionDisabled",
                &JsonValue::obj([("value", JsonValue::Bool(false))]),
            )
            .unwrap();
        backend
            .dispatch_command(
                Some(tid),
                "Page.navigate",
                &JsonValue::obj([("url", JsonValue::from(data_url.as_str()))]),
            )
            .unwrap();
        assert_eq!(eval_str("window.__ran"), "yes");
        assert!(eval_bool(
            "window.matchMedia('(scripting: enabled)').matches"
        ));

        backend.shutdown_store();
        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn cdp_emulation_timezone_locale_and_geolocation_work_end_to_end() {
        let Ok(worker_exe) = crate::feather_tab::discover_worker_exe(None) else {
            return;
        };
        let tmp_dir = std::env::temp_dir().join(format!(
            "feather-cdp-tz-loc-geo-test-{}",
            std::process::id()
        ));
        let _ = std::fs::create_dir_all(&tmp_dir);
        let profile = FeatherProfile::open(tmp_dir.clone(), worker_exe, false, "", None).unwrap();
        let event_sink_cell = Arc::new(OnceLock::new());
        let protocol_states = Arc::new(Mutex::new(HashMap::new()));
        let started_at = Instant::now();
        let backend = FeatherCdpBackend::new(
            HeadlessTargetStore::new(
                Arc::clone(&profile),
                Arc::clone(&protocol_states),
                Arc::clone(&event_sink_cell),
                started_at,
            ),
            Arc::clone(&profile),
            protocol_states,
            event_sink_cell,
            started_at,
        );
        let target = backend.create_target("about:blank").unwrap();
        let tid = target.target_id.as_str();

        let eval_str = |expr: &str| -> String {
            let res = backend
                .dispatch_command(
                    Some(tid),
                    "Runtime.evaluate",
                    &JsonValue::obj([("expression", JsonValue::from(expr))]),
                )
                .unwrap();
            res.get("result")
                .and_then(|r| r.get("value"))
                .and_then(JsonValue::as_str)
                .unwrap_or("")
                .to_owned()
        };
        let eval_num = |expr: &str| -> f64 {
            let res = backend
                .dispatch_command(
                    Some(tid),
                    "Runtime.evaluate",
                    &JsonValue::obj([("expression", JsonValue::from(expr))]),
                )
                .unwrap();
            res.get("result")
                .and_then(|r| r.get("value"))
                .and_then(JsonValue::as_f64)
                .unwrap_or(f64::NAN)
        };

        // 1. Invalid timezone returns invalid_params.
        let bad_tz = backend.dispatch_command(
            Some(tid),
            "Emulation.setTimezoneOverride",
            &JsonValue::obj([("timezoneId", JsonValue::from("Mars/Olympus_Mons"))]),
        );
        assert!(bad_tz.is_err(), "invalid timezone ID must fail");
        assert_eq!(bad_tz.unwrap_err().code, -32602);

        // 2. Valid timezone override updates Date.getTimezoneOffset & Intl.DateTimeFormat.
        backend
            .dispatch_command(
                Some(tid),
                "Emulation.setTimezoneOverride",
                &JsonValue::obj([("timezoneId", JsonValue::from("Asia/Tokyo"))]),
            )
            .unwrap();
        assert_eq!(eval_num("new Date(0).getTimezoneOffset()"), -540.0);
        assert_eq!(
            eval_str("Intl.DateTimeFormat().resolvedOptions().timeZone"),
            "Asia/Tokyo"
        );

        // 3. Locale override updates navigator.language and Intl.DateTimeFormat().resolvedOptions().locale.
        backend
            .dispatch_command(
                Some(tid),
                "Emulation.setLocaleOverride",
                &JsonValue::obj([("locale", JsonValue::from("de-DE"))]),
            )
            .unwrap();
        assert_eq!(eval_str("navigator.language"), "de-DE");
        assert_eq!(
            eval_str("Intl.DateTimeFormat().resolvedOptions().locale"),
            "de-DE"
        );

        // 4. Geolocation override delivers GeolocationPosition asynchronously.
        backend
            .dispatch_command(
                Some(tid),
                "Emulation.setGeolocationOverride",
                &JsonValue::obj([
                    ("latitude", JsonValue::from(35.6762)),
                    ("longitude", JsonValue::from(139.6503)),
                    ("accuracy", JsonValue::from(15.0)),
                ]),
            )
            .unwrap();
        let _ = eval_str(
            "window.__geo = null; navigator.geolocation.getCurrentPosition(p => { window.__geo = p.coords.latitude + ',' + p.coords.longitude + ',' + p.coords.accuracy; }); 'ok'",
        );
        // Pump one script eval (run_due runs queued geolocation task).
        assert_eq!(eval_str("window.__geo || ''"), "35.6762,139.6503,15");

        // 5. Clear geolocation override -> error callback gets code 2 (POSITION_UNAVAILABLE).
        backend
            .dispatch_command(
                Some(tid),
                "Emulation.clearGeolocationOverride",
                &JsonValue::empty_object(),
            )
            .unwrap();
        let _ = eval_str(
            "window.__geoErr = 0; navigator.geolocation.getCurrentPosition(() => {}, e => { window.__geoErr = e.code; }); 'ok'",
        );
        assert_eq!(eval_num("window.__geoErr"), 2.0);

        backend.shutdown_store();
        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn cdp_runtime_remote_objects_promises_call_function_and_dom_resolve_request() {
        let Ok(worker_exe) = crate::feather_tab::discover_worker_exe(None) else {
            return;
        };
        let tmp_dir = std::env::temp_dir().join(format!(
            "feather-cdp-remote-obj-test-{}",
            std::process::id()
        ));
        let _ = std::fs::create_dir_all(&tmp_dir);
        let profile = FeatherProfile::open(tmp_dir.clone(), worker_exe, false, "", None).unwrap();
        let event_sink_cell = Arc::new(OnceLock::new());
        let protocol_states = Arc::new(Mutex::new(HashMap::new()));
        let started_at = Instant::now();
        let backend = FeatherCdpBackend::new(
            HeadlessTargetStore::new(
                Arc::clone(&profile),
                Arc::clone(&protocol_states),
                Arc::clone(&event_sink_cell),
                started_at,
            ),
            Arc::clone(&profile),
            protocol_states,
            event_sink_cell,
            started_at,
        );
        let html = "<!doctype html><html><body><div id='hero' data-k='v1'>Hello <b>CDP</b></div></body></html>";
        let data_url = format!("data:text/html;charset=utf-8,{}", url_encode_simple(html));
        let target = backend.create_target(&data_url).unwrap();
        let tid = target.target_id.as_str();

        // 1. undefined vs null vs NaN/Infinity/-0
        let u = backend
            .dispatch_command(
                Some(tid),
                "Runtime.evaluate",
                &JsonValue::obj([("expression", JsonValue::from("undefined"))]),
            )
            .unwrap();
        let u_res = u.get("result").unwrap();
        assert_eq!(
            u_res.get("type").and_then(JsonValue::as_str),
            Some("undefined")
        );
        assert!(u_res.get("value").is_none(), "undefined must omit 'value'");

        let n = backend
            .dispatch_command(
                Some(tid),
                "Runtime.evaluate",
                &JsonValue::obj([("expression", JsonValue::from("null"))]),
            )
            .unwrap();
        let n_res = n.get("result").unwrap();
        assert_eq!(
            n_res.get("type").and_then(JsonValue::as_str),
            Some("object")
        );
        assert_eq!(
            n_res.get("subtype").and_then(JsonValue::as_str),
            Some("null")
        );
        assert_eq!(n_res.get("value"), Some(&JsonValue::Null));

        for (expr, expected) in [
            ("NaN", "NaN"),
            ("Infinity", "Infinity"),
            ("-Infinity", "-Infinity"),
            ("-0", "-0"),
        ] {
            let r = backend
                .dispatch_command(
                    Some(tid),
                    "Runtime.evaluate",
                    &JsonValue::obj([("expression", JsonValue::from(expr))]),
                )
                .unwrap();
            let res = r.get("result").unwrap();
            assert_eq!(
                res.get("unserializableValue").and_then(JsonValue::as_str),
                Some(expected),
                "expr {expr}"
            );
            assert!(res.get("value").is_none());
        }

        // 2. returnByValue: true deep JSON + cycle detection error.
        let deep = backend
            .dispatch_command(
                Some(tid),
                "Runtime.evaluate",
                &JsonValue::obj([
                    (
                        "expression",
                        JsonValue::from("({ a: 1, b: [true, 'x', null] })"),
                    ),
                    ("returnByValue", JsonValue::Bool(true)),
                ]),
            )
            .unwrap();
        let deep_val = deep.get("result").and_then(|r| r.get("value")).unwrap();
        assert_eq!(deep_val.get("a").and_then(JsonValue::as_i64), Some(1));
        assert_eq!(
            deep_val
                .get("b")
                .and_then(JsonValue::as_array)
                .map(|a| a.len()),
            Some(3)
        );

        let cyclic = backend.dispatch_command(
            Some(tid),
            "Runtime.evaluate",
            &JsonValue::obj([
                (
                    "expression",
                    JsonValue::from("(() => { const o = {}; o.self = o; return o; })()"),
                ),
                ("returnByValue", JsonValue::Bool(true)),
            ]),
        );
        assert!(
            cyclic.is_err(),
            "circular object with returnByValue must error"
        );

        // 3. awaitPromise: true resolves microtask & timer-backed Promises and reports rejections.
        let p_fast = backend
            .dispatch_command(
                Some(tid),
                "Runtime.evaluate",
                &JsonValue::obj([
                    ("expression", JsonValue::from("Promise.resolve({ ok: 42 })")),
                    ("awaitPromise", JsonValue::Bool(true)),
                    ("returnByValue", JsonValue::Bool(true)),
                ]),
            )
            .unwrap();
        assert_eq!(
            p_fast
                .get("result")
                .and_then(|r| r.get("value"))
                .and_then(|v| v.get("ok"))
                .and_then(JsonValue::as_i64),
            Some(42)
        );

        let p_timer = backend
            .dispatch_command(
                Some(tid),
                "Runtime.evaluate",
                &JsonValue::obj([
                    (
                        "expression",
                        JsonValue::from("new Promise(r => setTimeout(() => r('after-timer'), 25))"),
                    ),
                    ("awaitPromise", JsonValue::Bool(true)),
                    ("returnByValue", JsonValue::Bool(true)),
                ]),
            )
            .unwrap();
        assert_eq!(
            p_timer
                .get("result")
                .and_then(|r| r.get("value"))
                .and_then(JsonValue::as_str),
            Some("after-timer")
        );

        let p_rej = backend
            .dispatch_command(
                Some(tid),
                "Runtime.evaluate",
                &JsonValue::obj([
                    (
                        "expression",
                        JsonValue::from("Promise.reject(new Error('boom'))"),
                    ),
                    ("awaitPromise", JsonValue::Bool(true)),
                ]),
            )
            .unwrap();
        assert!(
            p_rej
                .get("exceptionDetails")
                .and_then(|e| e.get("text"))
                .and_then(JsonValue::as_str)
                .is_some_and(|t| t.contains("boom")),
            "rejected promise must produce exceptionDetails: {p_rej:?}"
        );

        // 4. DOM.querySelector -> DOM.resolveNode -> Runtime.callFunctionOn -> DOM.requestNode -> DOM.getOuterHTML.
        let q = backend
            .dispatch_command(
                Some(tid),
                "DOM.querySelector",
                &JsonValue::obj([("selector", JsonValue::from("#hero"))]),
            )
            .unwrap();
        let hero_node_id = q.get("nodeId").and_then(JsonValue::as_i64).unwrap();
        assert!(hero_node_id > 0);

        let resolved = backend
            .dispatch_command(
                Some(tid),
                "DOM.resolveNode",
                &JsonValue::obj([
                    ("nodeId", JsonValue::from(hero_node_id)),
                    ("objectGroup", JsonValue::from("dom-grp")),
                ]),
            )
            .unwrap();
        let oid = resolved
            .get("object")
            .and_then(|o| o.get("objectId"))
            .and_then(JsonValue::as_str)
            .unwrap()
            .to_owned();
        assert_eq!(
            resolved
                .get("object")
                .and_then(|o| o.get("subtype"))
                .and_then(JsonValue::as_str),
            Some("node")
        );

        let called = backend
            .dispatch_command(
                Some(tid),
                "Runtime.callFunctionOn",
                &JsonValue::obj([
                    ("objectId", JsonValue::from(oid.as_str())),
                    (
                        "functionDeclaration",
                        JsonValue::from("function(suffix) { return this.getAttribute('data-k') + ':' + suffix; }"),
                    ),
                    (
                        "arguments",
                        JsonValue::Array(vec![JsonValue::obj([(
                            "value",
                            JsonValue::from("ok"),
                        )])]),
                    ),
                    ("returnByValue", JsonValue::Bool(true)),
                ]),
            )
            .unwrap();
        assert_eq!(
            called
                .get("result")
                .and_then(|r| r.get("value"))
                .and_then(JsonValue::as_str),
            Some("v1:ok")
        );

        let req = backend
            .dispatch_command(
                Some(tid),
                "DOM.requestNode",
                &JsonValue::obj([("objectId", JsonValue::from(oid.as_str()))]),
            )
            .unwrap();
        assert_eq!(
            req.get("nodeId").and_then(JsonValue::as_i64),
            Some(hero_node_id)
        );

        // 5. Release object group invalidates oid.
        backend
            .dispatch_command(
                Some(tid),
                "Runtime.releaseObjectGroup",
                &JsonValue::obj([("objectGroup", JsonValue::from("dom-grp"))]),
            )
            .unwrap();
        let after_release = backend.dispatch_command(
            Some(tid),
            "Runtime.callFunctionOn",
            &JsonValue::obj([
                ("objectId", JsonValue::from(oid.as_str())),
                (
                    "functionDeclaration",
                    JsonValue::from("function() { return 1; }"),
                ),
            ]),
        );
        assert!(after_release.is_err(), "released objectId must fail");

        backend.shutdown_store();
        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn cdp_dom_describe_focus_and_file_input_work_end_to_end() {
        let Ok(worker_exe) = crate::feather_tab::discover_worker_exe(None) else {
            return;
        };
        let tmp_dir =
            std::env::temp_dir().join(format!("feather-cdp-dom-file-test-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&tmp_dir);
        let sample_file = tmp_dir.join("hello-upload.txt");
        std::fs::write(&sample_file, b"hello from trusted broker").unwrap();

        let profile = FeatherProfile::open(tmp_dir.clone(), worker_exe, false, "", None).unwrap();
        let event_sink_cell = Arc::new(OnceLock::new());
        let protocol_states = Arc::new(Mutex::new(HashMap::new()));
        let started_at = Instant::now();
        let backend = FeatherCdpBackend::new(
            HeadlessTargetStore::new(
                Arc::clone(&profile),
                Arc::clone(&protocol_states),
                Arc::clone(&event_sink_cell),
                started_at,
            ),
            Arc::clone(&profile),
            protocol_states,
            event_sink_cell,
            started_at,
        );
        let html = "<!doctype html><html><head><style>\
            #txt:focus { color: rgb(11, 22, 33); }\
            </style></head><body>\
            <div id='host'></div>\
            <input id='txt' type='text'>\
            <input id='up' type='file'>\
            <script>\
              const host = document.getElementById('host');\
              const sr = host.attachShadow({ mode: 'open' });\
              sr.innerHTML = '<span class=\"inner\">inside-shadow</span>';\
              window.__events = [];\
              const up = document.getElementById('up');\
              up.addEventListener('input', () => window.__events.push('input'));\
              up.addEventListener('change', () => window.__events.push('change'));\
            </script>\
            </body></html>";
        let data_url = format!("data:text/html;charset=utf-8,{}", url_encode_simple(html));
        let target = backend.create_target(&data_url).unwrap();
        let tid = target.target_id.as_str();

        // 1. DOM.describeNode with pierce: true includes shadowRoots.
        let host_id = backend
            .dispatch_command(
                Some(tid),
                "DOM.querySelector",
                &JsonValue::obj([("selector", JsonValue::from("#host"))]),
            )
            .unwrap()
            .get("nodeId")
            .and_then(JsonValue::as_i64)
            .unwrap();
        let desc = backend
            .dispatch_command(
                Some(tid),
                "DOM.describeNode",
                &JsonValue::obj([
                    ("nodeId", JsonValue::from(host_id)),
                    ("depth", JsonValue::from(3_i64)),
                    ("pierce", JsonValue::Bool(true)),
                ]),
            )
            .unwrap();
        let shadow_roots = desc
            .get("node")
            .and_then(|n| n.get("shadowRoots"))
            .and_then(JsonValue::as_array)
            .expect("pierce: true must include shadowRoots");
        assert_eq!(shadow_roots.len(), 1);
        assert_eq!(
            shadow_roots[0]
                .get("children")
                .and_then(JsonValue::as_array)
                .and_then(|c| c.first())
                .and_then(|n| n.get("localName"))
                .and_then(JsonValue::as_str),
            Some("span")
        );

        // 2. DOM.focus updates document.activeElement.
        let txt_id = backend
            .dispatch_command(
                Some(tid),
                "DOM.querySelector",
                &JsonValue::obj([("selector", JsonValue::from("#txt"))]),
            )
            .unwrap()
            .get("nodeId")
            .and_then(JsonValue::as_i64)
            .unwrap();
        backend
            .dispatch_command(
                Some(tid),
                "DOM.focus",
                &JsonValue::obj([("nodeId", JsonValue::from(txt_id))]),
            )
            .unwrap();
        let active_id = backend
            .dispatch_command(
                Some(tid),
                "Runtime.evaluate",
                &JsonValue::obj([(
                    "expression",
                    JsonValue::from("document.activeElement && document.activeElement.id"),
                )]),
            )
            .unwrap()
            .get("result")
            .and_then(|r| r.get("value"))
            .and_then(JsonValue::as_str)
            .unwrap_or("")
            .to_owned();
        assert_eq!(active_id, "txt");

        // 3. DOM.setFileInputFiles rejects directories / missing files in the broker.
        let up_id = backend
            .dispatch_command(
                Some(tid),
                "DOM.querySelector",
                &JsonValue::obj([("selector", JsonValue::from("#up"))]),
            )
            .unwrap()
            .get("nodeId")
            .and_then(JsonValue::as_i64)
            .unwrap();
        let dir_err = backend.dispatch_command(
            Some(tid),
            "DOM.setFileInputFiles",
            &JsonValue::obj([
                ("nodeId", JsonValue::from(up_id)),
                (
                    "files",
                    JsonValue::Array(vec![JsonValue::from(tmp_dir.to_string_lossy().as_ref())]),
                ),
            ]),
        );
        assert!(
            dir_err.is_err(),
            "directory path must be rejected by broker"
        );

        // 4. DOM.setFileInputFiles uploads validated file, sets fakepath, fires input+change, readable via FileReader.
        backend
            .dispatch_command(
                Some(tid),
                "DOM.setFileInputFiles",
                &JsonValue::obj([
                    ("nodeId", JsonValue::from(up_id)),
                    (
                        "files",
                        JsonValue::Array(vec![JsonValue::from(
                            sample_file.to_string_lossy().as_ref(),
                        )]),
                    ),
                ]),
            )
            .unwrap();
        let upload_check = backend
            .dispatch_command(
                Some(tid),
                "Runtime.evaluate",
                &JsonValue::obj([
                    (
                        "expression",
                        JsonValue::from(
                            "new Promise((resolve, reject) => {\
                                const up = document.getElementById('up');\
                                const f = up.files[0];\
                                const reader = new FileReader();\
                                reader.onload = () => resolve({\
                                  value: up.value,\
                                  name: f.name,\
                                  type: f.type,\
                                  size: f.size,\
                                  events: window.__events.join(','),\
                                  text: reader.result\
                                });\
                                reader.onerror = () => reject(new Error('read failed'));\
                                reader.readAsText(f);\
                            })",
                        ),
                    ),
                    ("awaitPromise", JsonValue::Bool(true)),
                    ("returnByValue", JsonValue::Bool(true)),
                ]),
            )
            .unwrap();
        let uv = upload_check
            .get("result")
            .and_then(|r| r.get("value"))
            .unwrap();
        assert_eq!(
            uv.get("value").and_then(JsonValue::as_str),
            Some(r"C:\fakepath\hello-upload.txt")
        );
        assert_eq!(
            uv.get("name").and_then(JsonValue::as_str),
            Some("hello-upload.txt")
        );
        assert_eq!(
            uv.get("type").and_then(JsonValue::as_str),
            Some("text/plain")
        );
        assert_eq!(uv.get("size").and_then(JsonValue::as_i64), Some(25));
        assert_eq!(
            uv.get("events").and_then(JsonValue::as_str),
            Some("input,change")
        );
        assert_eq!(
            uv.get("text").and_then(JsonValue::as_str),
            Some("hello from trusted broker")
        );

        backend.shutdown_store();
        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn cdp_page_set_document_content_works_end_to_end() {
        let Ok(worker_exe) = crate::feather_tab::discover_worker_exe(None) else {
            return;
        };
        let tmp_dir = std::env::temp_dir().join(format!(
            "feather-cdp-set-doc-content-test-{}",
            std::process::id()
        ));
        let _ = std::fs::create_dir_all(&tmp_dir);
        let profile = FeatherProfile::open(tmp_dir.clone(), worker_exe, false, "", None).unwrap();
        let event_sink_cell = Arc::new(OnceLock::new());
        let protocol_states = Arc::new(Mutex::new(HashMap::new()));
        let started_at = Instant::now();
        let backend = FeatherCdpBackend::new(
            HeadlessTargetStore::new(
                Arc::clone(&profile),
                Arc::clone(&protocol_states),
                Arc::clone(&event_sink_cell),
                started_at,
            ),
            Arc::clone(&profile),
            protocol_states,
            event_sink_cell,
            started_at,
        );
        let target = backend.create_target("about:blank").unwrap();
        let tid = target.target_id.as_str();

        // Register script on new document before calling Page.setDocumentContent.
        backend
            .dispatch_command(
                Some(tid),
                "Page.addScriptToEvaluateOnNewDocument",
                &JsonValue::obj([("source", JsonValue::from("window.__injected = 'yes';"))]),
            )
            .unwrap();

        backend
            .dispatch_command(
                Some(tid),
                "Page.setDocumentContent",
                &JsonValue::obj([
                    ("frameId", JsonValue::from(tid)),
                    (
                        "html",
                        JsonValue::from(
                            "<!doctype html><html><head><title>Injected Title</title></head><body><h1 id='h'>Hello Content</h1></body></html>",
                        ),
                    ),
                ]),
            )
            .unwrap();

        let eval_str = |expr: &str| -> String {
            backend
                .dispatch_command(
                    Some(tid),
                    "Runtime.evaluate",
                    &JsonValue::obj([("expression", JsonValue::from(expr))]),
                )
                .unwrap()
                .get("result")
                .and_then(|r| r.get("value"))
                .and_then(JsonValue::as_str)
                .unwrap_or("")
                .to_owned()
        };
        assert_eq!(eval_str("document.title"), "Injected Title");
        assert_eq!(
            eval_str("document.getElementById('h').textContent"),
            "Hello Content"
        );
        assert_eq!(eval_str("window.__injected"), "yes");

        backend.shutdown_store();
        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn cdp_fetch_interception_fulfill_fail_continue_and_disable_unblock() {
        use std::io::{BufRead, BufReader, Read, Write};
        use std::net::{TcpListener, TcpStream};
        use std::thread;
        use std::time::Duration;

        use feather_cdp::ws::{
            DEFAULT_MAX_FRAME_BYTES, DEFAULT_MAX_MESSAGE_BYTES, Opcode, WsMessage, read_message,
            write_frame,
        };

        struct AsyncWsClient {
            reader: BufReader<TcpStream>,
            writer: TcpStream,
            next_id: i64,
            replies: HashMap<i64, JsonValue>,
            events: Vec<JsonValue>,
        }

        impl AsyncWsClient {
            fn connect(addr: SocketAddr, path: &str) -> Self {
                let mut stream = TcpStream::connect(addr).expect("connect CDP ws");
                stream
                    .set_read_timeout(Some(Duration::from_secs(10)))
                    .unwrap();
                let req = format!(
                    "GET {path} HTTP/1.1\r\nHost: {addr}\r\nUpgrade: websocket\r\n\
                     Connection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\
                     Sec-WebSocket-Version: 13\r\n\r\n"
                );
                stream.write_all(req.as_bytes()).unwrap();
                stream.flush().unwrap();
                let writer = stream.try_clone().unwrap();
                let mut reader = BufReader::new(stream);
                let mut status = String::new();
                reader.read_line(&mut status).unwrap();
                assert!(status.contains("101"), "expected 101, got {status}");
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    if line == "\r\n" || line.is_empty() {
                        break;
                    }
                }
                Self {
                    reader,
                    writer,
                    next_id: 1,
                    replies: HashMap::new(),
                    events: Vec::new(),
                }
            }

            fn send_async(&mut self, method: &str, params: JsonValue) -> i64 {
                let id = self.next_id;
                self.next_id += 1;
                let msg = JsonValue::obj([
                    ("id", JsonValue::from(id)),
                    ("method", JsonValue::from(method)),
                    ("params", params),
                ])
                .to_json_string();
                write_frame(
                    &mut self.writer,
                    Opcode::Text,
                    true,
                    msg.as_bytes(),
                    Some([0x11, 0x22, 0x33, 0x44]),
                )
                .unwrap();
                self.writer.flush().unwrap();
                id
            }

            fn pump_one(&mut self) {
                loop {
                    let frame = read_message(
                        &mut self.reader,
                        false,
                        DEFAULT_MAX_FRAME_BYTES,
                        DEFAULT_MAX_MESSAGE_BYTES,
                        None,
                        |_| Ok(()),
                    )
                    .expect("read ws frame");
                    if let WsMessage::Text(txt) = frame {
                        let parsed = JsonValue::parse(&txt).expect("parse cdp json");
                        if let Some(id) = parsed.get("id").and_then(JsonValue::as_i64) {
                            self.replies.insert(id, parsed);
                        } else {
                            self.events.push(parsed);
                        }
                        return;
                    }
                }
            }

            fn wait_reply(&mut self, id: i64) -> JsonValue {
                loop {
                    if let Some(reply) = self.replies.remove(&id) {
                        return reply;
                    }
                    self.pump_one();
                }
            }

            fn send_cmd(&mut self, method: &str, params: JsonValue) -> JsonValue {
                let id = self.send_async(method, params);
                self.wait_reply(id)
            }

            fn take_paused_event(&mut self) -> JsonValue {
                loop {
                    if let Some(idx) = self.events.iter().position(|e| {
                        e.get("method").and_then(JsonValue::as_str) == Some("Fetch.requestPaused")
                    }) {
                        return self.events.remove(idx);
                    }
                    self.pump_one();
                }
            }
        }

        let Ok(worker_exe) = crate::feather_tab::discover_worker_exe(None) else {
            return;
        };

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind test HTTP server");
        let http_addr = listener.local_addr().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_srv = Arc::clone(&stop);
        let server_thread = thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                if stop_srv.load(Ordering::Acquire) {
                    break;
                }
                let mut stream = stream;
                let mut buf = [0u8; 4096];
                let n = stream.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let path = req
                    .lines()
                    .next()
                    .and_then(|l| l.split_whitespace().nth(1))
                    .unwrap_or("/");
                let intercepted_hdr = req
                    .lines()
                    .find_map(|line| {
                        let (k, v) = line.split_once(':')?;
                        if k.trim().eq_ignore_ascii_case("x-intercepted") {
                            Some(v.trim().to_owned())
                        } else {
                            None
                        }
                    })
                    .unwrap_or_default();
                let (status, ct, body) = match path {
                    "/rewritten" => (
                        "200 OK",
                        "text/plain",
                        format!("rewritten:{intercepted_hdr}"),
                    ),
                    "/unblock-me" => ("200 OK", "text/plain", "unblocked-ok".to_owned()),
                    "/" => (
                        "200 OK",
                        "text/html; charset=utf-8",
                        "<!doctype html><html><head><title>Host</title></head><body>ok</body></html>"
                            .to_owned(),
                    ),
                    _ => ("404 Not Found", "text/plain", format!("miss:{path}")),
                };
                let resp = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nAccess-Control-Allow-Origin: *\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.flush();
            }
        });

        let tmp_dir = std::env::temp_dir().join(format!(
            "feather-cdp-fetch-intercept-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&tmp_dir);
        std::fs::create_dir_all(&tmp_dir).unwrap();

        let profile = FeatherProfile::open(tmp_dir.clone(), worker_exe, false, "", None).unwrap();
        let cdp_server =
            FeatherCdpServer::start_headless(profile, CdpServerConfig::with_port(0), &[])
                .expect("start headless cdp");

        let mut http = TcpStream::connect(cdp_server.addr()).unwrap();
        http.write_all(
            format!(
                "GET /json/list HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n\r\n",
                cdp_server.addr()
            )
            .as_bytes(),
        )
        .unwrap();
        let mut raw_list = String::new();
        http.read_to_string(&mut raw_list).unwrap();
        let body_json = raw_list.split("\r\n\r\n").nth(1).unwrap();
        let targets = JsonValue::parse(body_json).unwrap();
        let tid = targets.as_array().unwrap()[0]
            .get("id")
            .and_then(JsonValue::as_str)
            .unwrap()
            .to_owned();

        let mut ws = AsyncWsClient::connect(cdp_server.addr(), &format!("/devtools/page/{tid}"));

        let enable_resp = ws.send_cmd(
            "Fetch.enable",
            JsonValue::obj([(
                "patterns",
                JsonValue::Array(vec![JsonValue::obj([(
                    "urlPattern",
                    JsonValue::from(format!("http://{http_addr}/*")),
                )])]),
            )]),
        );
        assert!(
            enable_resp.get("error").is_none(),
            "Fetch.enable failed: {enable_resp:?}"
        );

        // 1. Synthetic fulfill on Page.navigate.
        let synth_html = "<!doctype html><html><head><title>Synthetic</title></head><body><p id='msg'>From Fetch.fulfillRequest</p></body></html>";
        let nav_id = ws.send_async(
            "Page.navigate",
            JsonValue::obj([(
                "url",
                JsonValue::from(format!("http://{http_addr}/synthetic")),
            )]),
        );
        let paused = ws.take_paused_event();
        let paused_params = paused.get("params").unwrap();
        let req_id = paused_params
            .get("requestId")
            .and_then(JsonValue::as_str)
            .unwrap()
            .to_owned();
        let fulfill_resp = ws.send_cmd(
            "Fetch.fulfillRequest",
            JsonValue::obj([
                ("requestId", JsonValue::from(req_id)),
                ("responseCode", JsonValue::from(200_i64)),
                ("responsePhrase", JsonValue::from("OK")),
                (
                    "responseHeaders",
                    JsonValue::Array(vec![JsonValue::obj([
                        ("name", JsonValue::from("Content-Type")),
                        ("value", JsonValue::from("text/html; charset=utf-8")),
                    ])]),
                ),
                (
                    "body",
                    JsonValue::from(base64_encode(synth_html.as_bytes())),
                ),
            ]),
        );
        assert!(
            fulfill_resp.get("error").is_none(),
            "fulfill failed: {fulfill_resp:?}"
        );
        let nav_resp = ws.wait_reply(nav_id);
        assert!(
            nav_resp.get("error").is_none(),
            "navigate failed: {nav_resp:?}"
        );

        let title_resp = ws.send_cmd(
            "Runtime.evaluate",
            JsonValue::obj([(
                "expression",
                JsonValue::from(
                    "document.title + ':' + document.getElementById('msg').textContent",
                ),
            )]),
        );
        assert_eq!(
            title_resp
                .get("result")
                .and_then(|r| r.get("result"))
                .and_then(|r| r.get("value"))
                .and_then(JsonValue::as_str),
            Some("Synthetic:From Fetch.fulfillRequest")
        );

        // 2. Continue with URL + header rewrite.
        let rewrite_eval_id = ws.send_async(
            "Runtime.evaluate",
            JsonValue::obj([
                (
                    "expression",
                    JsonValue::from(format!(
                        "fetch('http://{http_addr}/orig').then(r => r.text())"
                    )),
                ),
                ("awaitPromise", JsonValue::Bool(true)),
            ]),
        );
        let paused2 = ws.take_paused_event();
        let req_id2 = paused2
            .get("params")
            .and_then(|p| p.get("requestId"))
            .and_then(JsonValue::as_str)
            .unwrap()
            .to_owned();
        let cont_resp = ws.send_cmd(
            "Fetch.continueRequest",
            JsonValue::obj([
                ("requestId", JsonValue::from(req_id2)),
                (
                    "url",
                    JsonValue::from(format!("http://{http_addr}/rewritten")),
                ),
                (
                    "headers",
                    JsonValue::Array(vec![JsonValue::obj([
                        ("name", JsonValue::from("X-Intercepted")),
                        ("value", JsonValue::from("feather-ok")),
                    ])]),
                ),
            ]),
        );
        assert!(
            cont_resp.get("error").is_none(),
            "continueRequest failed: {cont_resp:?}"
        );
        let rewrite_resp = ws.wait_reply(rewrite_eval_id);
        assert_eq!(
            rewrite_resp
                .get("result")
                .and_then(|r| r.get("result"))
                .and_then(|r| r.get("value"))
                .and_then(JsonValue::as_str),
            Some("rewritten:feather-ok")
        );

        // 3. Fail/abort a fetch via Fetch.failRequest.
        let fail_eval_id = ws.send_async(
            "Runtime.evaluate",
            JsonValue::obj([
                (
                    "expression",
                    JsonValue::from(format!(
                        "fetch('http://{http_addr}/abort-me').then(() => 'ok', () => 'failed')"
                    )),
                ),
                ("awaitPromise", JsonValue::Bool(true)),
            ]),
        );
        let paused3 = ws.take_paused_event();
        let req_id3 = paused3
            .get("params")
            .and_then(|p| p.get("requestId"))
            .and_then(JsonValue::as_str)
            .unwrap()
            .to_owned();
        let fail_cmd = ws.send_cmd(
            "Fetch.failRequest",
            JsonValue::obj([
                ("requestId", JsonValue::from(req_id3)),
                ("errorReason", JsonValue::from("BlockedByClient")),
            ]),
        );
        assert!(
            fail_cmd.get("error").is_none(),
            "failRequest failed: {fail_cmd:?}"
        );
        let fail_resp = ws.wait_reply(fail_eval_id);
        assert_eq!(
            fail_resp
                .get("result")
                .and_then(|r| r.get("result"))
                .and_then(|r| r.get("value"))
                .and_then(JsonValue::as_str),
            Some("failed")
        );

        // 4. Pause a request and call Fetch.disable — must unblock cleanly.
        let unblock_eval_id = ws.send_async(
            "Runtime.evaluate",
            JsonValue::obj([
                (
                    "expression",
                    JsonValue::from(format!(
                        "fetch('http://{http_addr}/unblock-me').then(r => r.text())"
                    )),
                ),
                ("awaitPromise", JsonValue::Bool(true)),
            ]),
        );
        let _paused4 = ws.take_paused_event();
        let disable_resp = ws.send_cmd("Fetch.disable", JsonValue::empty_object());
        assert!(
            disable_resp.get("error").is_none(),
            "Fetch.disable failed: {disable_resp:?}"
        );
        let unblock_resp = ws.wait_reply(unblock_eval_id);
        assert_eq!(
            unblock_resp
                .get("result")
                .and_then(|r| r.get("result"))
                .and_then(|r| r.get("value"))
                .and_then(JsonValue::as_str),
            Some("unblocked-ok")
        );

        drop(ws);
        cdp_server.shutdown();
        stop.store(true, Ordering::Release);
        let _ = TcpStream::connect(http_addr);
        let _ = server_thread.join();
        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn cdp_page_print_to_pdf_multipage_media_print_and_restore() {
        let Ok(worker_exe) = crate::feather_tab::discover_worker_exe(None) else {
            return;
        };
        let tmp_dir =
            std::env::temp_dir().join(format!("feather-cdp-print-pdf-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp_dir);
        std::fs::create_dir_all(&tmp_dir).unwrap();

        let profile = FeatherProfile::open(tmp_dir.clone(), worker_exe, false, "", None).unwrap();
        let event_sink_cell = Arc::new(OnceLock::new());
        let protocol_states = Arc::new(Mutex::new(HashMap::new()));
        let started_at = Instant::now();
        let backend = FeatherCdpBackend::new(
            HeadlessTargetStore::new(
                Arc::clone(&profile),
                Arc::clone(&protocol_states),
                Arc::clone(&event_sink_cell),
                started_at,
            ),
            Arc::clone(&profile),
            protocol_states,
            event_sink_cell,
            started_at,
        );
        let target = backend.create_target("about:blank").unwrap();
        let tid = target.target_id.as_str();

        // Set a distinctive screen viewport to verify restoration after printToPDF.
        backend
            .dispatch_command(
                Some(tid),
                "Emulation.setDeviceMetricsOverride",
                &JsonValue::obj([
                    ("width", JsonValue::from(640_i64)),
                    ("height", JsonValue::from(480_i64)),
                    ("deviceScaleFactor", JsonValue::from(1.0)),
                ]),
            )
            .unwrap();

        // Document has a tall block ONLY visible under `@media print` so we prove:
        // 1) `@media print` activates during PDF generation (producing 3 pages at 5x4 in),
        // 2) screen media and 640x480 viewport are restored immediately afterward.
        let html = concat!(
            "<!doctype html><html><head><style>",
            "body { margin: 0; }",
            ".print-tall { display: none; }",
            "@media print { .print-tall { display: block; height: 900px; background: #1155aa; } }",
            "</style></head><body>",
            "<div class='print-tall'>Print content</div>",
            "</body></html>"
        );
        backend
            .dispatch_command(
                Some(tid),
                "Page.setDocumentContent",
                &JsonValue::obj([
                    ("frameId", JsonValue::from(tid)),
                    ("html", JsonValue::from(html)),
                ]),
            )
            .unwrap();

        let eval_str = |expr: &str| -> String {
            backend
                .dispatch_command(
                    Some(tid),
                    "Runtime.evaluate",
                    &JsonValue::obj([("expression", JsonValue::from(expr))]),
                )
                .unwrap()
                .get("result")
                .and_then(|r| r.get("value"))
                .and_then(JsonValue::as_str)
                .unwrap_or("")
                .to_owned()
        };
        assert_eq!(
            eval_str(
                "window.innerWidth + 'x' + window.innerHeight + ':' + matchMedia('screen').matches + ':' + matchMedia('print').matches"
            ),
            "640x480:true:false"
        );

        // Paper 5x4 in with 0.25 in margins -> printable 4.5x3.5 in = 432x336 CSS px.
        // 900px tall print-only block -> ceil(900 / 336) = 3 pages!
        let pdf_resp = backend
            .dispatch_command(
                Some(tid),
                "Page.printToPDF",
                &JsonValue::obj([
                    ("paperWidth", JsonValue::from(5.0)),
                    ("paperHeight", JsonValue::from(4.0)),
                    ("marginTop", JsonValue::from(0.25)),
                    ("marginBottom", JsonValue::from(0.25)),
                    ("marginLeft", JsonValue::from(0.25)),
                    ("marginRight", JsonValue::from(0.25)),
                    ("printBackground", JsonValue::Bool(true)),
                ]),
            )
            .unwrap();
        let data_b64 = pdf_resp
            .get("data")
            .and_then(JsonValue::as_str)
            .expect("PDF base64 data");
        let decode_b64 = |s: &str| -> Vec<u8> {
            let val = |c: u8| -> Option<u8> {
                match c {
                    b'A'..=b'Z' => Some(c - b'A'),
                    b'a'..=b'z' => Some(c - b'a' + 26),
                    b'0'..=b'9' => Some(c - b'0' + 52),
                    b'+' => Some(62),
                    b'/' => Some(63),
                    _ => None,
                }
            };
            let mut out = Vec::with_capacity(s.len() * 3 / 4);
            let mut buf = 0u32;
            let mut bits = 0u32;
            for b in s.bytes() {
                if b == b'=' {
                    break;
                }
                if let Some(v) = val(b) {
                    buf = (buf << 6) | u32::from(v);
                    bits += 6;
                    if bits >= 8 {
                        bits -= 8;
                        out.push((buf >> bits) as u8);
                    }
                }
            }
            out
        };

        let pdf_bytes = decode_b64(data_b64);
        assert!(pdf_bytes.starts_with(b"%PDF-1.4\n"));
        assert!(pdf_bytes.ends_with(b"%%EOF\n"));
        let pdf_text = String::from_utf8_lossy(&pdf_bytes);
        assert!(
            pdf_text.contains("/Type /Pages /Count 3 "),
            "expected 3-page PDF under @media print, got header: {}",
            &pdf_text[..pdf_text.len().min(300)]
        );

        // pageRanges subset: "1, 3" -> /Count 2
        let subset_resp = backend
            .dispatch_command(
                Some(tid),
                "Page.printToPDF",
                &JsonValue::obj([
                    ("paperWidth", JsonValue::from(5.0)),
                    ("paperHeight", JsonValue::from(4.0)),
                    ("marginTop", JsonValue::from(0.25)),
                    ("marginBottom", JsonValue::from(0.25)),
                    ("marginLeft", JsonValue::from(0.25)),
                    ("marginRight", JsonValue::from(0.25)),
                    ("pageRanges", JsonValue::from("1, 3")),
                ]),
            )
            .unwrap();
        let subset_bytes = decode_b64(subset_resp.get("data").and_then(JsonValue::as_str).unwrap());
        let subset_text = String::from_utf8_lossy(&subset_bytes);
        assert!(subset_text.contains("/Type /Pages /Count 2 "));

        // Verify viewport and screen media were restored cleanly!
        assert_eq!(
            eval_str(
                "window.innerWidth + 'x' + window.innerHeight + ':' + matchMedia('screen').matches + ':' + matchMedia('print').matches"
            ),
            "640x480:true:false"
        );

        backend.shutdown_store();
        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    fn url_encode_simple(s: &str) -> String {
        let mut out = String::with_capacity(s.len() * 2);
        for b in s.bytes() {
            match b {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                    out.push(b as char);
                }
                _ => out.push_str(&format!("%{b:02X}")),
            }
        }
        out
    }
}
