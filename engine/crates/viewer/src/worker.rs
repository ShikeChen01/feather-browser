#![forbid(unsafe_code)]
//! Sandboxed content-process worker (`feather-viewer --content-worker`).
//!
//! Runs inside a Windows AppContainer + Low-IL + ACG + Job Object sandbox with
//! zero direct network sockets. Every `http:`/`https:` request is proxied over
//! [`IpcChannel`] to the parent broker (`SandboxedTab`), and every rendered
//! frame's straight-alpha RGBA8888 pixels are written directly into the
//! brokered [`SharedFrameSlot`] with zero pixel bytes crossing the IPC pipe.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use feather_cdp::JsonValue;
use feather_dom::{Document, NodeId, NodeKind, atom};
use feather_fetch::{CacheMode, Fetcher, Transport};
use feather_forms::InputType;
use feather_sandbox::{IpcChannel, IpcError, SharedFrameSlot};
use feather_security::{base64_decode, base64_encode};
use feather_url::Url;

use crate::broker::{
    BrokerFetchRequest, BrokerFetchResponse, BrokerMessage, CdpEvalResult, CompactMemoryResult,
    ConsoleLogEntry, DialogRecord, ExceptionRecord, JsEvalResult, MAX_BROKER_FETCH_BODY_BYTES,
    MAX_CONSOLE_LOG_ENTRIES, MAX_DIALOG_LOG_ENTRIES, NavigationHistory, NavigationHistoryEntry,
    TabCursor, TabFrameMeta, WorkerMessage, WorkerSecurityStatus, export_document_cookies_for_url,
    ingest_response_cookies,
};
use crate::interact::{
    Action, Interaction, Key, Modifiers, Outcome, Pointer, PointerKind, fragment_scroll_target,
    hit_at, needs_restyle, scroll_key_target,
};
use crate::render::{render_state, restyle};
use crate::resource::{FetchedDocument, Resource, ResourceFetcher, fetch_data_url};
use crate::{
    LoadError, MAX_HISTORY, Page, PageScript, RenderCache, RenderOptions, Rendered, Scripting,
    Syntax, link_href_of, load_with_fetcher, refresh_sheets_with_fetcher, title,
};

const WORKER_USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/134.0.0.0 Safari/537.36 Feather/0.1";
const ABOUT_BLANK_DATA_URL: &str =
    "data:text/html;charset=utf-8,<!doctype html><html><head></head><body></body></html>";

// =========================================================================
// Deadlock-Free Shared IPC (main loop + runtime async fetch threads)
// =========================================================================

struct IpcState {
    channel: IpcChannel,
    in_command: bool,
    shutting_down: bool,
    next_fetch_id: u64,
    waiting_fetches: usize,
    active_fetches: usize,
    completed_fetches: u64,
}

#[derive(Clone)]
struct SharedIpc {
    inner: Arc<(Mutex<IpcState>, Condvar)>,
}

impl SharedIpc {
    fn new(channel: IpcChannel) -> Self {
        Self {
            inner: Arc::new((
                Mutex::new(IpcState {
                    channel,
                    in_command: false,
                    shutting_down: false,
                    next_fetch_id: 1,
                    waiting_fetches: 0,
                    active_fetches: 0,
                    completed_fetches: 0,
                }),
                Condvar::new(),
            )),
        }
    }

    fn send_initial(&self, msg: &WorkerMessage) -> Result<(), String> {
        let mut guard = self
            .inner
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard
            .channel
            .send(&msg.encode())
            .map_err(|e| format!("failed to send startup message: {e}"))
    }

    fn recv_command(&self) -> Result<Option<BrokerMessage>, String> {
        let mut guard = self
            .inner
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match guard.channel.recv() {
            Ok(raw) => {
                let msg = BrokerMessage::decode(&raw)
                    .map_err(|e| format!("invalid broker message: {e}"))?;
                guard.in_command = true;
                self.inner.1.notify_all();
                Ok(Some(msg))
            }
            Err(IpcError::Closed) => {
                guard.shutting_down = true;
                guard.in_command = false;
                self.inner.1.notify_all();
                Ok(None)
            }
            Err(err) => {
                guard.shutting_down = true;
                guard.in_command = false;
                self.inner.1.notify_all();
                Err(format!("IPC recv failed: {err}"))
            }
        }
    }

    fn send_reply(&self, msg: &WorkerMessage) -> Result<(), String> {
        let mut guard = self
            .inner
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.in_command = false;
        guard
            .channel
            .send(&msg.encode())
            .map_err(|e| format!("IPC send reply failed: {e}"))
    }

    fn send_event(&self, msg: &WorkerMessage) {
        let mut guard = self
            .inner
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !guard.in_command || guard.shutting_down {
            return;
        }
        let _ = guard.channel.send(&msg.encode());
    }

    fn mark_shutdown(&self) {
        let mut guard = self
            .inner
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.shutting_down = true;
        guard.in_command = false;
        self.inner.1.notify_all();
    }

    fn has_pending_fetches(&self) -> bool {
        let guard = self
            .inner
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.waiting_fetches > 0 || guard.active_fetches > 0
    }

    /// Gives background JS `fetch()` / `XHR` helper threads an opportunity to
    /// run their brokered IPC round-trip while `in_command` is active (so
    /// `SandboxedTab::send_and_pump` services their `FetchRequest`s).
    fn pump_fetches(&self, has_in_flight_net: bool) {
        let mut guard = self
            .inner
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !guard.in_command || guard.shutting_down {
            return;
        }
        let start_completed = guard.completed_fetches;
        if guard.waiting_fetches == 0 && guard.active_fetches == 0 && has_in_flight_net {
            let deadline = Instant::now() + Duration::from_millis(15);
            while guard.waiting_fetches == 0
                && guard.active_fetches == 0
                && guard.completed_fetches == start_completed
                && !guard.shutting_down
            {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    break;
                }
                let (next_guard, timeout) = self
                    .inner
                    .1
                    .wait_timeout(guard, remaining)
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                guard = next_guard;
                if timeout.timed_out() {
                    break;
                }
            }
        }
        for _ in 0..8 {
            let mut serviced = false;
            while (guard.waiting_fetches > 0 || guard.active_fetches > 0) && !guard.shutting_down {
                serviced = true;
                let (next_guard, _) = self
                    .inner
                    .1
                    .wait_timeout(guard, Duration::from_millis(100))
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                guard = next_guard;
            }
            if !serviced || guard.shutting_down {
                break;
            }
            // Brief window so the completed fetch thread can either deliver its
            // NetEvent into the runtime or issue an HTTP redirect hop.
            let (next_guard, _) = self
                .inner
                .1
                .wait_timeout(guard, Duration::from_millis(2))
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            guard = next_guard;
            if guard.waiting_fetches == 0 && guard.active_fetches == 0 {
                break;
            }
        }
    }

    fn broker_fetch(&self, mut req: BrokerFetchRequest) -> Result<BrokerFetchResponse, String> {
        let mut guard = self
            .inner
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.waiting_fetches = guard.waiting_fetches.saturating_add(1);
        self.inner.1.notify_all();
        while !guard.in_command && !guard.shutting_down {
            guard = self
                .inner
                .1
                .wait(guard)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
        guard.waiting_fetches = guard.waiting_fetches.saturating_sub(1);
        if guard.shutting_down {
            self.inner.1.notify_all();
            return Err("content worker is shutting down".into());
        }
        guard.active_fetches = guard.active_fetches.saturating_add(1);
        let id = guard.next_fetch_id;
        guard.next_fetch_id = guard.next_fetch_id.saturating_add(1);
        req.id = id;

        let result = (|| -> Result<BrokerFetchResponse, String> {
            let encoded = WorkerMessage::FetchRequest(req).encode();
            guard
                .channel
                .send(&encoded)
                .map_err(|e| format!("IPC FetchRequest send failed: {e}"))?;

            let raw = guard
                .channel
                .recv()
                .map_err(|e| format!("IPC FetchResponse recv failed: {e}"))?;
            let decoded = BrokerMessage::decode(&raw)
                .map_err(|e| format!("invalid FetchResponse from broker: {e}"))?;
            match decoded {
                BrokerMessage::FetchResponse(resp) if resp.id == id => Ok(resp),
                BrokerMessage::FetchResponse(resp) => Err(format!(
                    "mismatched FetchResponse id: expected {id}, got {}",
                    resp.id
                )),
                other => Err(format!(
                    "unexpected message while waiting for FetchResponse: {other:?}"
                )),
            }
        })();

        guard.active_fetches = guard.active_fetches.saturating_sub(1);
        guard.completed_fetches = guard.completed_fetches.saturating_add(1);
        self.inner.1.notify_all();
        result
    }
}

// =========================================================================
// Broker-Backed Transports (ResourceFetcher + ScriptLoader + Fetch Transport)
// =========================================================================

/// Implements [`feather_fetch::Transport`] by forwarding single HTTP hops over
/// [`SharedIpc`] to the parent broker's [`BrowserSession`].
struct BrokerTransport {
    ipc: SharedIpc,
    cookie_fetcher: Arc<Mutex<Option<Fetcher>>>,
}

impl BrokerTransport {
    fn export_cookies(&self, raw_url: &str) -> Vec<String> {
        let Ok(url) = Url::parse(raw_url, None) else {
            return Vec::new();
        };
        let fetcher = self
            .cookie_fetcher
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        match fetcher {
            Some(f) => {
                let now = crate::current_unix_seconds();
                let jar = f.cookies();
                export_document_cookies_for_url(&jar, &url, now)
            }
            None => Vec::new(),
        }
    }

    fn ingest_cookies(&self, resp: &BrokerFetchResponse) {
        let fetcher = self
            .cookie_fetcher
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        if let Some(f) = fetcher {
            ingest_response_cookies(&f, &resp.final_url, &resp.headers, &resp.document_cookies);
        }
    }
}

impl Transport for BrokerTransport {
    fn send(
        &self,
        request: &feather_net::Request<'_>,
    ) -> Result<feather_net::Response, feather_net::Error> {
        let body_b64 = match request.body {
            Some(bytes) => {
                if bytes.len() > MAX_BROKER_FETCH_BODY_BYTES {
                    return Err(feather_net::Error::TooLarge);
                }
                base64_encode(bytes)
            }
            None => String::new(),
        };
        // Strip raw `Cookie` headers so the broker's `BrowserSession` remains
        // authoritative for `Cookie` (preserving `HttpOnly` cookies); worker-side
        // non-`HttpOnly` JS cookie writes are synced via `document_cookies`.
        let headers: Vec<(String, String)> = request
            .headers
            .iter()
            .filter(|(k, _)| !k.eq_ignore_ascii_case("cookie"))
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        let document_cookies = self.export_cookies(request.url);
        let req = BrokerFetchRequest {
            id: 0,
            method: request.method.to_owned(),
            url: request.url.to_owned(),
            headers,
            body_b64,
            is_subresource: true,
            origin_url: None,
            cache_mode: None,
            manual_redirects: true,
            document_cookies,
        };
        let resp = self
            .ipc
            .broker_fetch(req)
            .map_err(|_| feather_net::Error::Transfer { code: 0 })?;
        if !resp.ok {
            return Err(feather_net::Error::Connect { code: 0 });
        }
        self.ingest_cookies(&resp);
        let body = if resp.body_b64.is_empty() {
            Vec::new()
        } else {
            base64_decode(&resp.body_b64).ok_or(feather_net::Error::Transfer { code: 0 })?
        };
        Ok(feather_net::Response {
            url: resp.final_url,
            status: resp.status,
            status_text: resp.status_text,
            headers: resp.headers,
            body,
        })
    }
}

/// Implements [`feather_runtime::ScriptLoader`] over broker IPC so external
/// `<script src="...">` and binary image/subresource loads work without any
/// direct network access.
struct BrokerScriptLoader {
    ipc: SharedIpc,
    page: Url,
    session_fetcher: Option<Fetcher>,
}

impl BrokerScriptLoader {
    fn fetch_raw(&mut self, address: &str) -> Result<Vec<u8>, String> {
        let url = Url::parse(address, None)
            .map_err(|_| format!("not a valid address: {address}"))?;
        let resource = fetch_subresource_via_ipc(
            &self.ipc,
            &self.page,
            &url,
            None,
            CacheMode::Default,
            self.session_fetcher.as_ref(),
        )?;
        Ok(resource.body)
    }
}

impl feather_runtime::ScriptLoader for BrokerScriptLoader {
    fn fetch(&mut self, address: &str) -> Result<String, String> {
        let bytes = self.fetch_raw(address)?;
        let body = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&bytes);
        Ok(String::from_utf8_lossy(body).into_owned())
    }

    fn fetch_bytes(&mut self, address: &str) -> Option<Result<Vec<u8>, String>> {
        Some(self.fetch_raw(address))
    }
}

/// Implements [`ResourceFetcher`] inside the sandboxed worker, routing every
/// `http:`/`https:`/`file:` fetch through broker IPC and decoding `data:` URLs
/// locally.
struct BrokerResourceFetcher<'a> {
    ipc: SharedIpc,
    cache_mode: CacheMode,
    post: Option<(&'a [u8], &'a str)>,
    session_fetcher: Option<Fetcher>,
    local_storage: feather_runtime::SharedStorage,
}

impl ResourceFetcher for BrokerResourceFetcher<'_> {
    fn session_fetcher(&self) -> Option<Fetcher> {
        self.session_fetcher.clone()
    }

    fn local_storage(&self) -> Option<feather_runtime::SharedStorage> {
        Some(Arc::clone(&self.local_storage))
    }

    fn script_loader(
        &self,
        page: &Url,
        _user_agent: &str,
    ) -> Option<Box<dyn feather_runtime::ScriptLoader>> {
        Some(Box::new(BrokerScriptLoader {
            ipc: self.ipc.clone(),
            page: page.clone(),
            session_fetcher: self.session_fetcher.clone(),
        }))
    }

    fn reset_for_redirect(&mut self, cache_mode: CacheMode) {
        self.post = None;
        self.cache_mode = cache_mode;
    }

    fn fetch_document(&mut self, url: &Url) -> Result<FetchedDocument, LoadError> {
        if url.scheme() == "data" {
            let resource = fetch_data_url(url).map_err(LoadError::Address)?;
            return Ok(FetchedDocument {
                status: 200,
                resource,
                headers: Vec::new(),
            });
        }

        let (method, headers, body_b64) = match self.post {
            Some((body, content_type)) => {
                if body.len() > MAX_BROKER_FETCH_BODY_BYTES {
                    return Err(LoadError::Address(
                        "POST body exceeds broker IPC transfer limit".into(),
                    ));
                }
                (
                    "POST".to_owned(),
                    vec![("Content-Type".to_owned(), content_type.to_owned())],
                    base64_encode(body),
                )
            }
            None => ("GET".to_owned(), Vec::new(), String::new()),
        };

        let document_cookies = self
            .session_fetcher
            .as_ref()
            .map(|f| {
                let now = crate::current_unix_seconds();
                let jar = f.cookies();
                export_document_cookies_for_url(&jar, url, now)
            })
            .unwrap_or_default();

        let req = BrokerFetchRequest {
            id: 0,
            method,
            url: url.href_without_fragment().to_owned(),
            headers,
            body_b64,
            is_subresource: false,
            origin_url: None,
            cache_mode: Some(cache_mode_str(self.cache_mode).to_owned()),
            manual_redirects: false,
            document_cookies,
        };

        let resp = self.ipc.broker_fetch(req).map_err(LoadError::Address)?;
        if !resp.ok {
            return Err(LoadError::Address(
                resp.error.unwrap_or_else(|| "broker fetch failed".into()),
            ));
        }
        if let Some(f) = self.session_fetcher.as_ref() {
            ingest_response_cookies(f, &resp.final_url, &resp.headers, &resp.document_cookies);
        }
        let body = if resp.body_b64.is_empty() {
            Vec::new()
        } else {
            base64_decode(&resp.body_b64)
                .ok_or_else(|| LoadError::Address("corrupt base64 body from broker".into()))?
        };
        let (media_type, charset) = parse_content_type_headers(&resp.headers);
        let resource = Resource {
            url: resp.final_url,
            media_type,
            charset,
            body,
        };
        Ok(FetchedDocument {
            status: resp.status,
            resource,
            headers: resp.headers,
        })
    }

    fn fetch_subresource(
        &mut self,
        from: &Url,
        url: &Url,
        referer: Option<&str>,
    ) -> Result<Resource, String> {
        fetch_subresource_via_ipc(
            &self.ipc,
            from,
            url,
            referer,
            self.cache_mode,
            self.session_fetcher.as_ref(),
        )
    }
}

fn fetch_subresource_via_ipc(
    ipc: &SharedIpc,
    from: &Url,
    url: &Url,
    referer: Option<&str>,
    cache_mode: CacheMode,
    session_fetcher: Option<&Fetcher>,
) -> Result<Resource, String> {
    if url.scheme() == "file" && from.scheme() != "file" {
        return Err("only a page that is a file may read files of this machine".into());
    }
    if url.scheme() == "data" {
        return fetch_data_url(url);
    }
    let mut headers = Vec::new();
    if let Some(r) = referer {
        headers.push(("Referer".to_owned(), r.to_owned()));
    }
    let document_cookies = session_fetcher
        .map(|f| {
            let now = crate::current_unix_seconds();
            let jar = f.cookies();
            export_document_cookies_for_url(&jar, url, now)
        })
        .unwrap_or_default();
    let req = BrokerFetchRequest {
        id: 0,
        method: "GET".to_owned(),
        url: url.href_without_fragment().to_owned(),
        headers,
        body_b64: String::new(),
        is_subresource: true,
        origin_url: Some(from.href().to_owned()),
        cache_mode: Some(cache_mode_str(cache_mode).to_owned()),
        manual_redirects: false,
        document_cookies,
    };
    let resp = ipc.broker_fetch(req)?;
    if !resp.ok {
        return Err(resp.error.unwrap_or_else(|| "broker fetch failed".into()));
    }
    if let Some(f) = session_fetcher {
        ingest_response_cookies(f, &resp.final_url, &resp.headers, &resp.document_cookies);
    }
    if !(200..300).contains(&resp.status) {
        return Err(format!("the server answered {}", resp.status));
    }
    let body = if resp.body_b64.is_empty() {
        Vec::new()
    } else {
        base64_decode(&resp.body_b64).ok_or_else(|| "corrupt base64 body from broker".to_owned())?
    };
    let (media_type, charset) = parse_content_type_headers(&resp.headers);
    Ok(Resource {
        url: resp.final_url,
        media_type,
        charset,
        body,
    })
}

fn cache_mode_str(mode: CacheMode) -> &'static str {
    match mode {
        CacheMode::Default => "default",
        CacheMode::NoStore => "no-store",
        CacheMode::Reload => "reload",
        CacheMode::NoCache => "no-cache",
        CacheMode::ForceCache => "force-cache",
    }
}

fn parse_content_type_headers(headers: &[(String, String)]) -> (Option<String>, Option<String>) {
    let Some((_, value)) = headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("content-type"))
    else {
        return (None, None);
    };
    let mut parts = value.split(';');
    let essence = parts
        .next()
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty());
    let charset = parts.find_map(|param| {
        let (k, v) = param.split_once('=')?;
        k.trim()
            .eq_ignore_ascii_case("charset")
            .then(|| v.trim().trim_matches(['"', '\'']).to_ascii_lowercase())
            .filter(|s| !s.is_empty())
    });
    (essence, charset)
}

// =========================================================================
// Worker Engine Loop
// =========================================================================

#[derive(Clone, Copy)]
enum HistoryOp {
    Push,
    ReplaceCurrent,
    GoTo(usize),
}

struct ContentWorker {
    ipc: SharedIpc,
    slot: SharedFrameSlot,
    broker_fetcher: Option<Fetcher>,
    transport_cookie_fetcher: Arc<Mutex<Option<Fetcher>>>,
    local_storage: feather_runtime::SharedStorage,
    history: Vec<NavigationHistoryEntry>,
    history_index: Option<usize>,
    next_history_id: u64,
    navigation_seq: u64,
    page: Option<Page>,
    cache: RenderCache,
    rendered: Option<Rendered>,
    interaction: Interaction,
    options: RenderOptions,
    scroll: (f32, f32),
    container_scrolls: HashMap<NodeId, (f32, f32)>,
    generation: u64,
    last_frame_size: (u32, u32),
    last_content_height: f32,
    cursor: TabCursor,
    url: String,
    title: String,
    console_log: VecDeque<ConsoleLogEntry>,
    next_console_id: u64,
    next_exception_id: u64,
    dialog_log: VecDeque<DialogRecord>,
    next_dialog_id: u64,
    dialog_policy: feather_runtime::DialogPolicy,
    user_agent: String,
    accept_language: Option<String>,
    platform_override: Option<String>,
    script_execution_disabled: bool,
    timezone_override: Option<String>,
    locale_override: Option<String>,
    geolocation_override: Option<crate::GeolocationOverride>,
}

impl ContentWorker {
    fn new(ipc: SharedIpc, slot: SharedFrameSlot) -> Self {
        // Create a Fetcher backed exclusively by `BrokerTransport` (zero
        // `WinHttpOpen` syscall!) so JS `fetch()`, `XMLHttpRequest`, and
        // subresource image probes all proxy over broker IPC inside a
        // zero-capability Windows AppContainer + Low-IL + ACG worker.
        let transport_cookie_fetcher = Arc::new(Mutex::new(None));
        let fetcher = Fetcher::from_transport(Arc::new(BrokerTransport {
            ipc: ipc.clone(),
            cookie_fetcher: Arc::clone(&transport_cookie_fetcher),
        }));
        *transport_cookie_fetcher
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(fetcher.clone());
        let broker_fetcher = Some(fetcher);
        let local_storage = Arc::new(Mutex::new(feather_webcore::StorageManager::new()));
        Self {
            ipc,
            slot,
            broker_fetcher,
            transport_cookie_fetcher,
            local_storage,
            history: Vec::new(),
            history_index: None,
            next_history_id: 1,
            navigation_seq: 0,
            page: None,
            cache: RenderCache::new(),
            rendered: None,
            interaction: Interaction::new(),
            options: RenderOptions::default(),
            scroll: (0.0, 0.0),
            container_scrolls: HashMap::new(),
            generation: 0,
            last_frame_size: (0, 0),
            last_content_height: 0.0,
            cursor: TabCursor::Default,
            url: "about:blank".to_owned(),
            title: String::new(),
            console_log: VecDeque::new(),
            next_console_id: 1,
            next_exception_id: 1,
            dialog_log: VecDeque::new(),
            next_dialog_id: 1,
            dialog_policy: feather_runtime::DialogPolicy::default(),
            user_agent: WORKER_USER_AGENT.to_owned(),
            accept_language: None,
            platform_override: None,
            script_execution_disabled: false,
            timezone_override: None,
            locale_override: None,
            geolocation_override: None,
        }
    }

    fn make_fetcher<'a>(
        &self,
        cache_mode: CacheMode,
        post: Option<(&'a [u8], &'a str)>,
    ) -> BrokerResourceFetcher<'a> {
        BrokerResourceFetcher {
            ipc: self.ipc.clone(),
            cache_mode,
            post,
            session_fetcher: self.broker_fetcher.clone(),
            local_storage: Arc::clone(&self.local_storage),
        }
    }

    fn scripting(&self) -> Scripting {
        Scripting {
            user_agent: self.user_agent.clone(),
            viewport: (self.options.width, self.options.height),
            settle: crate::SETTLE_TIME,
            dialog_policy: self.dialog_policy.clone(),
            accept_language: self.accept_language.clone(),
            platform: self.platform_override.clone(),
            emulated_media: self.options.media,
            timezone_override: self.timezone_override.clone(),
            locale_override: self.locale_override.clone(),
            geolocation_override: self.geolocation_override,
        }
    }

    fn drain_script_logs(&mut self) {
        let Some(script) = self.page.as_mut().and_then(|p| p.script.as_mut()) else {
            return;
        };
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64);
        let url = self.url.clone();
        let mut streamed_console = Vec::new();
        let mut streamed_exceptions = Vec::new();
        let mut streamed_dialogs = Vec::new();

        for msg in script.take_console() {
            if self.console_log.len() >= MAX_CONSOLE_LOG_ENTRIES {
                self.console_log.pop_front();
            }
            let id = self.next_console_id;
            self.next_console_id = self.next_console_id.saturating_add(1);
            let entry = ConsoleLogEntry {
                id,
                level: msg.level.as_str().to_owned(),
                text: msg.text,
                url: url.clone(),
                timestamp_ms: ts,
            };
            self.console_log.push_back(entry.clone());
            streamed_console.push(entry);
        }
        for exc in script.take_exceptions() {
            let id = self.next_exception_id;
            self.next_exception_id = self.next_exception_id.saturating_add(1);
            let exc_url = if exc.url.is_empty() {
                url.clone()
            } else {
                exc.url
            };
            streamed_exceptions.push(ExceptionRecord {
                id,
                text: exc.text,
                name: exc.name,
                message: exc.message,
                url: exc_url,
                line: exc.line,
                column: exc.column,
                timestamp_ms: ts,
            });
        }
        for dlg in script.take_dialogs() {
            if self.dialog_log.len() >= MAX_DIALOG_LOG_ENTRIES {
                self.dialog_log.pop_front();
            }
            let id = self.next_dialog_id;
            self.next_dialog_id = self.next_dialog_id.saturating_add(1);
            let record = DialogRecord {
                id,
                kind: dlg.kind,
                message: dlg.message,
                default_value: dlg.default_value,
                accepted: dlg.accepted,
                response: dlg.response,
                url: url.clone(),
                timestamp_ms: ts,
            };
            self.dialog_log.push_back(record.clone());
            streamed_dialogs.push(record);
        }

        if !streamed_console.is_empty()
            || !streamed_exceptions.is_empty()
            || !streamed_dialogs.is_empty()
        {
            self.ipc.send_event(&WorkerMessage::Events {
                console: streamed_console,
                exceptions: streamed_exceptions,
                dialogs: streamed_dialogs,
            });
        }
    }

    fn handle_get_console_messages(&mut self, clear: bool) -> Vec<ConsoleLogEntry> {
        self.drain_script_logs();
        if clear {
            self.console_log.drain(..).collect()
        } else {
            self.console_log.iter().cloned().collect()
        }
    }

    fn handle_get_dialogs(&mut self, clear: bool) -> Vec<DialogRecord> {
        self.drain_script_logs();
        if clear {
            self.dialog_log.drain(..).collect()
        } else {
            self.dialog_log.iter().cloned().collect()
        }
    }

    fn handle_set_dialog_policy(&mut self, accept: bool, prompt_text: Option<String>) {
        self.dialog_policy = feather_runtime::DialogPolicy {
            accept,
            prompt_text,
        };
        if let Some(script) = self.page.as_mut().and_then(|p| p.script.as_mut()) {
            script.set_dialog_policy(self.dialog_policy.clone());
        }
    }

    fn handle_sync_cookies(&mut self, url: &str, document_cookies: &[String]) {
        let Some(fetcher) = self.broker_fetcher.as_ref() else {
            return;
        };
        fetcher.cookies().clear();
        let target_url = if url.is_empty() {
            self.url.as_str()
        } else {
            url
        };
        ingest_response_cookies(fetcher, target_url, &[], document_cookies);
    }

    fn handle_set_user_agent_override(
        &mut self,
        user_agent: String,
        accept_language: Option<String>,
        platform: Option<String>,
    ) {
        let effective_ua = if user_agent.is_empty() {
            WORKER_USER_AGENT.to_owned()
        } else {
            user_agent
        };
        self.user_agent = effective_ua.clone();
        self.accept_language = accept_language.filter(|s| !s.is_empty());
        self.platform_override = platform.filter(|s| !s.is_empty());
        if let Some(script) = self.page.as_mut().and_then(|p| p.script.as_mut()) {
            script.set_user_agent_override(
                effective_ua,
                self.accept_language.clone(),
                self.platform_override.clone(),
            );
        }
    }

    fn handle_set_emulated_media(
        &mut self,
        media: Option<&str>,
        features: Option<&[(String, String)]>,
    ) -> Result<TabFrameMeta, String> {
        self.options.media.apply_cdp(media, features);
        if let Some(script) = self.page.as_mut().and_then(|p| p.script.as_mut()) {
            script.set_emulated_media(self.options.media);
        }
        if self.page.is_some() {
            self.rerender_and_publish()?;
        }
        Ok(self.frame_meta())
    }

    fn handle_set_script_execution_disabled(
        &mut self,
        disabled: bool,
    ) -> Result<TabFrameMeta, String> {
        self.script_execution_disabled = disabled;
        if let Some(page) = self.page.as_mut() {
            page.scripting_enabled = !disabled && page.syntax == Syntax::Html;
            if let Some(script) = page.script.as_mut() {
                script.set_script_execution_disabled(disabled);
            }
            self.rerender_and_publish()?;
        }
        Ok(self.frame_meta())
    }

    fn handle_set_timezone_override(&mut self, timezone_id: Option<String>) {
        self.timezone_override = timezone_id.filter(|s| !s.is_empty());
        if let Some(script) = self.page.as_mut().and_then(|p| p.script.as_mut()) {
            script.set_timezone_override(self.timezone_override.clone());
        }
    }

    fn handle_set_locale_override(&mut self, locale: Option<String>) {
        self.locale_override = locale.filter(|s| !s.is_empty());
        if let Some(script) = self.page.as_mut().and_then(|p| p.script.as_mut()) {
            script.set_locale_override(self.locale_override.clone());
        }
    }

    fn handle_set_geolocation_override(&mut self, geo: Option<crate::GeolocationOverride>) {
        self.geolocation_override = geo;
        if let Some(script) = self.page.as_mut().and_then(|p| p.script.as_mut()) {
            script.set_geolocation_override(geo);
        }
    }

    fn handle_print_to_pdf(&mut self, pdf_options: crate::PdfOptions) -> Result<String, String> {
        let saved_options = self.options;
        let saved_scroll = self.scroll;
        let mut fetcher = self.make_fetcher(CacheMode::Default, None);
        let Some(page) = self.page.as_mut() else {
            return Err("no page loaded to print".into());
        };
        let pdf_res = crate::pdf::render_page_to_pdf_bytes(
            page,
            &mut fetcher,
            &mut self.cache,
            &self.interaction,
            &saved_options,
            &pdf_options,
        );
        // Always restore original options, scroll, and screen framebuffer.
        self.options = saved_options;
        self.scroll = saved_scroll;
        let _ = self.rerender_and_publish();
        let pdf_bytes = pdf_res?;
        Ok(base64_encode(&pdf_bytes))
    }

    fn can_go_back(&self) -> bool {
        self.history_index.is_some_and(|i| i > 0)
    }

    fn can_go_forward(&self) -> bool {
        self.history_index
            .is_some_and(|i| i.saturating_add(1) < self.history.len())
    }

    fn current_url(&self) -> Option<&str> {
        let idx = self.history_index?;
        self.history.get(idx).map(|e| e.url.as_str())
    }

    fn push_history(&mut self, url: &str, page_title: &str) {
        if let Some(idx) = self.history_index {
            self.history.truncate(idx + 1);
        }
        if self.history.len() >= MAX_HISTORY {
            self.history.remove(0);
        }
        let id = self.next_history_id;
        self.next_history_id = self.next_history_id.saturating_add(1);
        self.history.push(NavigationHistoryEntry {
            id,
            url: url.to_owned(),
            title: page_title.to_owned(),
        });
        self.history_index = Some(self.history.len() - 1);
    }

    fn script_wakeup_ms(&self) -> Option<u64> {
        if self.ipc.has_pending_fetches() {
            return Some(0);
        }
        self.page
            .as_ref()
            .and_then(|p| p.script.as_ref())
            .and_then(PageScript::wakeup)
            .map(|d| d.as_millis().min(u64::MAX as u128) as u64)
    }

    fn sync_script_url_and_history(&mut self) {
        if let Some(page) = self.page.as_mut()
            && let Some(script) = page.script.as_mut()
        {
            let script_url = script.url();
            if !script_url.is_empty() && script_url != self.url {
                self.url = script_url.clone();
                if let Ok(parsed) = Url::parse(&script_url, None) {
                    page.url = parsed;
                }
            }
            script.set_history_length(self.history.len());
        }
        if let Some(idx) = self.history_index
            && let Some(entry) = self.history.get_mut(idx)
        {
            entry.url = self.url.clone();
            entry.title = self.title.clone();
        }
    }

    /// Applies any viewport or element scroll requests produced by scripts
    /// (`window.scrollTo`, `scrollIntoView`, `el.scrollTop = ...`, `#fragment`),
    /// clamping them against the latest layout and writing the clamped values
    /// back into the runtime so `window.scrollY` / `el.scrollTop` agree with
    /// the rendered and hit-tested view.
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
                script.set_scroll_silent(None, (f64::from(self.scroll.0), f64::from(self.scroll.1)));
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

    fn try_same_document_fragment(&mut self, target: &Url) -> Result<bool, String> {
        let is_same_doc = self.page.as_ref().is_some_and(|p| {
            !target.hash().is_empty()
                && target.href_without_fragment() == p.url.href_without_fragment()
        });
        if !is_same_doc {
            return Ok(false);
        }
        self.ensure_rendered()?;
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
            let page_title = self.title.clone();
            self.push_history(&href, &page_title);
        }
        if let Some(pos) = next_pos {
            let prev = self.scroll;
            self.scroll = pos;
            self.clamp_scrolls();
            if (self.scroll.0 - prev.0).abs() > 0.001 || (self.scroll.1 - prev.1).abs() > 0.001 {
                if let Some(page) = self.page.as_mut() {
                    self.interaction.scrolled(page, None, self.scroll);
                }
                self.repaint_and_publish()?;
            }
        }
        if let Some(page) = self.page.as_mut()
            && let Some(script) = page.script.as_mut()
        {
            script.set_history_length(self.history.len());
        }
        Ok(true)
    }

    fn frame_meta(&self) -> TabFrameMeta {
        TabFrameMeta {
            generation: self.generation,
            width: self.last_frame_size.0,
            height: self.last_frame_size.1,
            title: self.title.clone(),
            url: self.url.clone(),
            can_go_back: self.can_go_back(),
            can_go_forward: self.can_go_forward(),
            content_height: self.last_content_height,
            cursor: self.cursor,
            memory_bytes: worker_memory_bytes(),
            next_wakeup_ms: self.script_wakeup_ms(),
            navigation_seq: self.navigation_seq,
        }
    }

    fn publish_frame(&mut self) -> Result<(), String> {
        let Some(rendered) = self.rendered.as_ref() else {
            return Err("no rendered surface available".into());
        };
        let rgba = rendered
            .surface
            .read_pixels()
            .map_err(|e| format!("surface read_pixels failed: {e}"))?;
        let width = rendered.surface.width();
        let height = rendered.surface.height();
        let next_gen = self.generation.saturating_add(1);
        self.slot
            .write_frame(width, height, next_gen, &rgba)
            .map_err(|e| format!("shared frame write failed: {e}"))?;
        self.generation = next_gen;
        self.last_frame_size = (width, height);
        self.last_content_height = rendered.layout.size().1;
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

    fn repaint_and_publish(&mut self) -> Result<(), String> {
        let scrolls = self.container_scroll_pairs();
        if let (Some(page), Some(rendered)) = (self.page.as_ref(), self.rendered.as_mut()) {
            rendered
                .layout
                .paint_document_with_scrolls(
                    &page.document,
                    &mut rendered.surface,
                    self.scroll,
                    &scrolls,
                )
                .map_err(|e| format!("repaint failed: {e}"))?;
        }
        self.publish_frame()
    }

    fn ensure_rendered(&mut self) -> Result<(), String> {
        if self.rendered.is_some() {
            return Ok(());
        }
        self.rerender_and_publish()
    }

    fn rerender_and_publish(&mut self) -> Result<(), String> {
        let mut fetcher = self.make_fetcher(CacheMode::Default, None);
        let Some(page) = self.page.as_mut() else {
            return Err("no page loaded".into());
        };
        let rendered = render_state(
            page,
            &mut fetcher,
            &self.options,
            &mut self.cache,
            Some(&self.interaction),
            None,
        )
        .map_err(|e| format!("render failed: {e}"))?;
        if let Some(script) = page.script.as_mut() {
            script.sync_rendered(&page.document, &rendered);
            script.mark_drawn(&page.document);
        }
        self.title = title(&page.document).unwrap_or_default();
        self.rendered = Some(rendered);
        self.clamp_scrolls();
        self.sync_script_url_and_history();
        if self.scroll != (0.0, 0.0) || !self.container_scrolls.is_empty() {
            let scrolls = self.container_scroll_pairs();
            if let (Some(page), Some(rendered)) = (self.page.as_ref(), self.rendered.as_mut()) {
                rendered
                    .layout
                    .paint_document_with_scrolls(
                        &page.document,
                        &mut rendered.surface,
                        self.scroll,
                        &scrolls,
                    )
                    .map_err(|e| format!("repaint failed: {e}"))?;
            }
        }
        self.publish_frame()
    }

    fn load_url(
        &mut self,
        raw_url: &str,
        cache_mode: CacheMode,
        post: Option<(&[u8], &str)>,
        history_op: HistoryOp,
    ) -> Result<TabFrameMeta, String> {
        let trimmed = raw_url.trim();
        let is_blank = trimmed.is_empty() || trimmed.eq_ignore_ascii_case("about:blank");
        let scripting = (!self.script_execution_disabled).then(|| self.scripting());

        let mut fetcher = self.make_fetcher(cache_mode, post);
        let mut page = if is_blank {
            let mut blank = load_with_fetcher(&mut fetcher, ABOUT_BLANK_DATA_URL, scripting.as_ref())
                .map_err(|e| format!("about:blank load failed: {e}"))?;
            if let Ok(about_url) = Url::parse("about:blank", None) {
                blank.url = about_url.clone();
                blank.base = about_url;
            }
            blank
        } else {
            load_with_fetcher(&mut fetcher, trimmed, scripting.as_ref())
                .map_err(|e| format!("load failed: {e}"))?
        };

        let mut cache = RenderCache::new();
        cache.start_animation_clock();
        let interaction = Interaction::for_page(&page);
        let rendered = render_state(
            &page,
            &mut fetcher,
            &self.options,
            &mut cache,
            Some(&interaction),
            None,
        )
        .map_err(|e| format!("render failed: {e}"))?;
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

        match history_op {
            HistoryOp::Push => self.push_history(&final_url, &page_title),
            HistoryOp::GoTo(idx) => {
                self.history_index = Some(idx);
                if let Some(entry) = self.history.get_mut(idx) {
                    entry.url = final_url.clone();
                    entry.title = page_title.clone();
                }
            }
            HistoryOp::ReplaceCurrent => {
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
        }

        let initial_fragment = if is_blank {
            String::new()
        } else {
            page.url.hash().to_owned()
        };

        self.navigation_seq = self.navigation_seq.saturating_add(1);
        self.url = final_url;
        self.title = page_title;
        self.cache = cache;
        self.interaction = interaction;
        self.rendered = Some(rendered);
        self.page = Some(page);
        self.drain_script_logs();
        self.scroll = (0.0, 0.0);
        self.container_scrolls.clear();
        self.cursor = TabCursor::Default;

        // Honor any scroll requested by initial load scripts (`window.scrollTo`
        // / `scrollIntoView`) or a URL `#fragment`.
        let mut initial_scrolled = self.sync_script_scrolls();
        if !initial_scrolled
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
                initial_scrolled = true;
            }
        }

        if initial_scrolled {
            self.repaint_and_publish()?;
        } else {
            self.publish_frame()?;
        }
        Ok(self.frame_meta())
    }

    fn hit_at_css(&self, x: f32, y: f32) -> crate::Hit {
        let scrolls = self.container_scroll_pairs();
        match (self.page.as_ref(), self.rendered.as_ref()) {
            (Some(page), Some(rendered)) => {
                hit_at(&page.document, &rendered.layout, x, y, self.scroll, &scrolls)
            }
            _ => crate::Hit::default(),
        }
    }

    fn update_cursor_from_hit(&mut self, hit: crate::Hit) {
        let Some(page) = self.page.as_ref() else {
            self.cursor = TabCursor::Default;
            return;
        };
        let Some(node) = hit.node else {
            self.cursor = TabCursor::Default;
            return;
        };
        self.cursor = cursor_for_node(&page.document, node);
    }

    fn apply_outcome(&mut self, outcome: Outcome) -> Result<TabFrameMeta, String> {
        let mut action = outcome.action;
        let mut history_req: Option<i32> = None;
        let mut script_changed = false;
        let mut sheets_changed = false;

        let mut fetcher = self.make_fetcher(CacheMode::Default, None);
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
            sheets_changed = refresh_sheets_with_fetcher(&mut fetcher, page);
            self.interaction.sync(page);
            self.title = title(&page.document).unwrap_or_default();
        }
        self.sync_script_url_and_history();

        match action {
            Action::Navigate(url) => {
                if self.try_same_document_fragment(&url)? {
                    return Ok(self.frame_meta());
                }
                return self.load_url(url.href(), CacheMode::Default, None, HistoryOp::Push);
            }
            Action::Submit(submission) => {
                let (url, post) = crate::interact::submission_request(&submission);
                return match post {
                    Some((body, ct)) => self.load_url(
                        url.href(),
                        CacheMode::NoStore,
                        Some((body, ct)),
                        HistoryOp::Push,
                    ),
                    None => self.load_url(url.href(), CacheMode::Default, None, HistoryOp::Push),
                };
            }
            Action::None => {}
        }
        if let Some(delta) = history_req {
            return self.handle_history_delta(delta);
        }

        let needs_redraw = if sheets_changed || script_changed {
            true
        } else if let Some(rendered) = self.rendered.as_ref() {
            needs_restyle(outcome.changes, &rendered.styles)
        } else {
            false
        };

        let mut redrawn = false;
        if needs_redraw {
            let mut styles_override = None;
            let mut skip_render = false;
            if !sheets_changed
                && !script_changed
                && !outcome.changes.forms
                && !outcome.changes.focus
                && let (Some(page), Some(rendered)) = (self.page.as_ref(), self.rendered.as_mut())
            {
                let fresh = restyle(page, &self.options, &mut self.cache, &self.interaction)
                    .map_err(|e| format!("restyle failed: {e}"))?;
                if fresh.same_as(&rendered.styles) {
                    rendered.styles = fresh;
                    skip_render = true;
                } else {
                    styles_override = Some(fresh);
                }
            }

            if !skip_render {
                let mut fetcher = self.make_fetcher(CacheMode::Default, None);
                if let Some(page) = self.page.as_mut() {
                    let rendered = render_state(
                        page,
                        &mut fetcher,
                        &self.options,
                        &mut self.cache,
                        Some(&self.interaction),
                        styles_override,
                    )
                    .map_err(|e| format!("render failed: {e}"))?;
                    if let Some(script) = page.script.as_mut() {
                        script.sync_rendered(&page.document, &rendered);
                        script.mark_drawn(&page.document);
                    }
                    self.rendered = Some(rendered);
                    self.clamp_scrolls();
                    let _ = self.sync_script_scrolls();
                    if self.scroll != (0.0, 0.0) || !self.container_scrolls.is_empty() {
                        self.repaint_and_publish()?;
                    } else {
                        self.publish_frame()?;
                    }
                    redrawn = true;
                }
            }
        }

        if !redrawn && self.sync_script_scrolls() {
            self.ensure_rendered()?;
            self.clamp_scrolls();
            self.repaint_and_publish()?;
        }

        self.drain_script_logs();
        Ok(self.frame_meta())
    }

    fn handle_navigate(
        &mut self,
        url: &str,
        width: u32,
        height: u32,
        scale: f32,
    ) -> Result<TabFrameMeta, String> {
        self.options = RenderOptions {
            width: width.clamp(1, 8192),
            height: height.clamp(1, 8192),
            scale: if scale.is_finite() {
                scale.clamp(0.25, 8.0)
            } else {
                1.0
            },
            media: self.options.media,
        };
        self.load_url(url, CacheMode::Default, None, HistoryOp::Push)
    }

    fn handle_set_document_content(&mut self, html: &str) -> Result<TabFrameMeta, String> {
        let preserved_url = if self.url.is_empty() {
            "about:blank".to_owned()
        } else {
            self.url.clone()
        };
        let data_url = format!(
            "data:text/html;charset=utf-8;base64,{}",
            base64_encode(html.as_bytes())
        );
        let scripting = (!self.script_execution_disabled).then(|| self.scripting());
        let mut fetcher = self.make_fetcher(CacheMode::NoStore, None);
        let mut page = load_with_fetcher(&mut fetcher, &data_url, scripting.as_ref())
            .map_err(|e| format!("setDocumentContent failed: {e}"))?;
        if let Ok(parsed) = Url::parse(&preserved_url, None) {
            page.url = parsed.clone();
            page.base = parsed;
        }
        let mut cache = RenderCache::new();
        cache.start_animation_clock();
        let interaction = Interaction::for_page(&page);
        let rendered = render_state(
            &page,
            &mut fetcher,
            &self.options,
            &mut cache,
            Some(&interaction),
            None,
        )
        .map_err(|e| format!("render failed: {e}"))?;
        if let Some(script) = page.script.as_mut() {
            script.sync_rendered(&page.document, &rendered);
            script.mark_drawn(&page.document);
            script.set_history_length(self.history.len().max(1));
        }
        let page_title = title(&page.document).unwrap_or_default();
        if let Some(idx) = self.history_index
            && let Some(entry) = self.history.get_mut(idx)
        {
            entry.title = page_title.clone();
        } else {
            self.push_history(&preserved_url, &page_title);
        }
        self.navigation_seq = self.navigation_seq.saturating_add(1);
        self.url = preserved_url;
        self.title = page_title;
        self.cache = cache;
        self.interaction = interaction;
        self.rendered = Some(rendered);
        self.page = Some(page);
        self.drain_script_logs();
        self.scroll = (0.0, 0.0);
        self.container_scrolls.clear();
        self.cursor = TabCursor::Default;
        self.publish_frame()?;
        Ok(self.frame_meta())
    }

    fn handle_reload(&mut self) -> Result<TabFrameMeta, String> {
        let Some(url) = self.current_url().map(str::to_owned) else {
            return Err("no page loaded to reload".into());
        };
        self.load_url(&url, CacheMode::Reload, None, HistoryOp::ReplaceCurrent)
    }

    fn handle_go_back(&mut self) -> Result<TabFrameMeta, String> {
        self.handle_history_delta(-1)
    }

    fn handle_go_forward(&mut self) -> Result<TabFrameMeta, String> {
        self.handle_history_delta(1)
    }

    fn handle_history_delta(&mut self, delta: i32) -> Result<TabFrameMeta, String> {
        let Some(current) = self.history_index else {
            return Err("no page loaded".into());
        };
        if delta == 0 {
            return self.handle_reload();
        }
        let target_isize = (current as isize).saturating_add(delta as isize);
        let Ok(target) = usize::try_from(target_isize) else {
            return Ok(self.frame_meta());
        };
        let Some(url) = self.history.get(target).map(|e| e.url.clone()) else {
            return Ok(self.frame_meta());
        };
        self.load_url(&url, CacheMode::Default, None, HistoryOp::GoTo(target))
    }

    fn handle_get_navigation_history(&self) -> NavigationHistory {
        NavigationHistory {
            current_index: self.history_index,
            entries: self.history.clone(),
        }
    }

    fn handle_navigate_to_history_entry(&mut self, entry_id: u64) -> Result<TabFrameMeta, String> {
        let Some(target) = self.history.iter().position(|e| e.id == entry_id) else {
            return Err("No entry with passed id".into());
        };
        if self.history_index == Some(target) {
            return Ok(self.frame_meta());
        }
        let url = self.history[target].url.clone();
        self.load_url(&url, CacheMode::Default, None, HistoryOp::GoTo(target))
    }

    fn handle_resize(&mut self, width: u32, height: u32, scale: f32) -> Result<TabFrameMeta, String> {
        self.options = RenderOptions {
            width: width.clamp(1, 8192),
            height: height.clamp(1, 8192),
            scale: if scale.is_finite() {
                scale.clamp(0.25, 8.0)
            } else {
                1.0
            },
            media: self.options.media,
        };
        if let Some(page) = self.page.as_mut()
            && let Some(script) = page.script.as_mut()
        {
            script.set_viewport((self.options.width, self.options.height));
        }
        if self.page.is_none() {
            return Err("no page loaded".into());
        }
        self.rerender_and_publish()?;
        Ok(self.frame_meta())
    }

    fn handle_pointer(
        &mut self,
        kind: PointerKind,
        x: f32,
        y: f32,
        button: u16,
        modifiers: Modifiers,
    ) -> Result<TabFrameMeta, String> {
        if self.page.is_none() {
            return Err("no page loaded".into());
        }
        self.ensure_rendered()?;
        let hit = self.hit_at_css(x, y);
        self.update_cursor_from_hit(hit);
        let pointer = Pointer {
            hit,
            x,
            y,
            button,
            modifiers,
        };
        let outcome = match self.page.as_mut() {
            Some(page) => self.interaction.pointer(page, kind, &pointer),
            None => Outcome::default(),
        };
        self.apply_outcome(outcome)
    }

    fn handle_wheel(
        &mut self,
        x: f32,
        y: f32,
        delta_x: f32,
        delta_y: f32,
        modifiers: Modifiers,
    ) -> Result<TabFrameMeta, String> {
        if self.page.is_none() {
            return Err("no page loaded".into());
        }
        self.ensure_rendered()?;
        let hit = self.hit_at_css(x, y);
        let pointer = Pointer {
            hit,
            x,
            y,
            button: 0,
            modifiers,
        };
        let (outcome, prevented) = match self.page.as_mut() {
            Some(page) => self.interaction.wheel(page, &pointer, (delta_x, delta_y)),
            None => (Outcome::default(), false),
        };
        let had_action = !matches!(outcome.action, Action::None);
        let meta = self.apply_outcome(outcome)?;
        if had_action || prevented {
            return Ok(meta);
        }
        let wheel_info = self.rendered.as_ref().map(|rendered| {
            let scrolls = self.container_scroll_pairs();
            let container = rendered
                .layout
                .scroll_container_at(x, y, self.scroll, &scrolls)
                .and_then(|sc_node| {
                    rendered
                        .layout
                        .scroll_containers()
                        .iter()
                        .find(|c| c.node == sc_node)
                        .map(|sc| {
                            let max_x = (sc.content_size.0 - sc.viewport[2]).max(0.0);
                            let max_y = (sc.content_size.1 - sc.viewport[3]).max(0.0);
                            (sc_node, max_x, max_y)
                        })
                });
            (container, rendered.layout.size())
        });
        if let Some((container, (page_w, page_h))) = wheel_info {
            let mut scrolled_container = false;
            if let Some((sc_node, max_x, max_y)) = container {
                let (cur_x, cur_y) = self
                    .container_scrolls
                    .get(&sc_node)
                    .copied()
                    .unwrap_or((0.0, 0.0));
                let next_x = (cur_x + delta_x).clamp(0.0, max_x);
                let next_y = (cur_y + delta_y).clamp(0.0, max_y);
                if (next_x - cur_x).abs() > 0.001 || (next_y - cur_y).abs() > 0.001 {
                    if next_x > 0.0 || next_y > 0.0 {
                        self.container_scrolls.insert(sc_node, (next_x, next_y));
                    } else {
                        self.container_scrolls.remove(&sc_node);
                    }
                    if let Some(page) = self.page.as_mut() {
                        self.interaction
                            .scrolled(page, Some(sc_node), (next_x, next_y));
                    }
                    self.repaint_and_publish()?;
                    scrolled_container = true;
                }
            }
            if !scrolled_container {
                let max_x = (page_w - self.options.width as f32).max(0.0);
                let max_y = (page_h - self.options.height as f32).max(0.0);
                let next_x = (self.scroll.0 + delta_x).clamp(0.0, max_x);
                let next_y = (self.scroll.1 + delta_y).clamp(0.0, max_y);
                if (next_x - self.scroll.0).abs() > 0.001 || (next_y - self.scroll.1).abs() > 0.001 {
                    self.scroll = (next_x, next_y);
                    if let Some(page) = self.page.as_mut() {
                        self.interaction.scrolled(page, None, self.scroll);
                    }
                    self.repaint_and_publish()?;
                }
            }
        }
        Ok(self.frame_meta())
    }

    fn handle_key(
        &mut self,
        down: bool,
        key_name: Option<String>,
        code: Option<String>,
        vk: u32,
        modifiers: Modifiers,
        repeat: bool,
    ) -> Result<TabFrameMeta, String> {
        if self.page.is_none() {
            return Err("no page loaded".into());
        }
        self.ensure_rendered()?;
        let input = Key {
            vk,
            key: key_name.clone(),
            code,
            location: 0,
            repeat,
            modifiers,
        };
        let (outcome, handled) = match self.page.as_mut() {
            Some(page) if down => self.interaction.key(page, &input),
            Some(page) => (self.interaction.key_up(page, &input), true),
            None => (Outcome::default(), true),
        };
        let had_action = !matches!(outcome.action, Action::None);
        let nav_before = self.navigation_seq;
        let meta = self.apply_outcome(outcome)?;
        if down && !had_action && !handled && self.navigation_seq == nav_before {
            let page_size = self
                .rendered
                .as_ref()
                .map_or((0.0, 0.0), |r| r.layout.size());
            if let Some((next_x, next_y)) = scroll_key_target(
                vk,
                key_name.as_deref(),
                modifiers,
                self.scroll,
                (self.options.width as f32, self.options.height as f32),
                page_size,
            ) && ((next_x - self.scroll.0).abs() > 0.001
                || (next_y - self.scroll.1).abs() > 0.001)
            {
                self.scroll = (next_x, next_y);
                if let Some(page) = self.page.as_mut() {
                    self.interaction.scrolled(page, None, self.scroll);
                }
                self.repaint_and_publish()?;
                return Ok(self.frame_meta());
            }
        }
        Ok(meta)
    }

    fn handle_text_input(&mut self, text: &str) -> Result<TabFrameMeta, String> {
        if self.page.is_none() {
            return Err("no page loaded".into());
        }
        self.ensure_rendered()?;
        let outcome = match self.page.as_mut() {
            Some(page) => self.interaction.typed(page, text, Modifiers::default()),
            None => Outcome::default(),
        };
        self.apply_outcome(outcome)
    }

    fn handle_evaluate_js(
        &mut self,
        expression: &str,
    ) -> Result<(JsEvalResult, Option<TabFrameMeta>), String> {
        if self.page.is_none() {
            return Ok((
                JsEvalResult {
                    ok: false,
                    value_json: "null".to_owned(),
                    exception: Some("no document loaded".to_owned()),
                },
                None,
            ));
        }
        // If a scriptless page was compacted before its first JS evaluation,
        // re-render once so lazy script attachment gets probed image metrics.
        if self.rendered.is_none()
            && self
                .page
                .as_ref()
                .is_some_and(|p| p.script.is_none() && p.syntax == Syntax::Html)
        {
            self.ensure_rendered()?;
        }

        let scripting = self.scripting();
        let ipc = self.ipc.clone();
        let session_fetcher = self.broker_fetcher.clone();
        let local_storage = Arc::clone(&self.local_storage);
        let history_len = self.history.len();
        let cur_scroll = self.scroll;
        let cur_containers = self.container_scroll_pairs();
        let mut fetcher = self.make_fetcher(CacheMode::Default, None);

        let Some(page) = self.page.as_mut() else {
            return Ok((
                JsEvalResult {
                    ok: false,
                    value_json: "null".to_owned(),
                    exception: Some("no document loaded".to_owned()),
                },
                None,
            ));
        };

        if page.script.is_none() && page.syntax == Syntax::Html {
            let loader = Box::new(BrokerScriptLoader {
                ipc,
                page: page.url.clone(),
                session_fetcher: session_fetcher.clone(),
            });
            let network = feather_runtime::Network {
                fetcher: session_fetcher,
                local_storage: Some(local_storage),
                ..feather_runtime::Network::default()
            };
            page.script = PageScript::attach_with_loader(
                &page.url,
                &scripting,
                self.interaction.forms.clone(),
                loader,
                Some(network),
            );
            if let Some(script) = page.script.as_mut() {
                script.set_script_execution_disabled(self.script_execution_disabled);
                script.set_viewport((self.options.width, self.options.height));
                script.set_history_length(history_len);
                script.set_scroll_silent(None, (f64::from(cur_scroll.0), f64::from(cur_scroll.1)));
                for &(node, (sx, sy)) in &cur_containers {
                    script.set_scroll_silent(Some(node), (f64::from(sx), f64::from(sy)));
                }
                if let Some(rendered) = self.rendered.as_ref() {
                    script.sync_rendered(&page.document, rendered);
                }
                script.mark_drawn(&page.document);
            }
        }

        let Some(script) = page.script.as_mut() else {
            return Ok((
                JsEvalResult {
                    ok: false,
                    value_json: "null".to_owned(),
                    exception: Some("scripting is unavailable for this document".to_owned()),
                },
                Some(self.frame_meta()),
            ));
        };

        let eval = script.evaluate(&mut page.document, expression);
        script.run_due(&mut page.document, false);
        let changed = script.changed(&page.document);
        let nav_url = script.take_navigation_request();
        let submission = script.take_submission();
        let history_req = script.take_history_request();

        let sheets_changed = refresh_sheets_with_fetcher(&mut fetcher, page);
        self.interaction.sync(page);
        self.title = title(&page.document).unwrap_or_default();
        self.sync_script_url_and_history();
        self.drain_script_logs();

        let js_result = evaluation_to_js_result(&eval);

        let submission_target = submission.filter(|sub| {
            self.page
                .as_ref()
                .is_some_and(|p| crate::may_navigate(&p.url, &sub.url))
        });
        let nav_target = if submission_target.is_none() {
            nav_url.and_then(|addr| {
                let page = self.page.as_ref()?;
                let url = page.base.join(&addr).ok()?;
                crate::may_navigate(&page.url, &url).then_some(url)
            })
        } else {
            None
        };

        let nav_result: Option<Result<TabFrameMeta, String>> =
            if let Some(sub) = submission_target {
                let (url, post) = crate::interact::submission_request(&sub);
                Some(match post {
                    Some((body, ct)) => self.load_url(
                        url.href(),
                        CacheMode::NoStore,
                        Some((body, ct)),
                        HistoryOp::Push,
                    ),
                    None => self.load_url(url.href(), CacheMode::Default, None, HistoryOp::Push),
                })
            } else if let Some(url) = nav_target {
                if self.try_same_document_fragment(&url)? {
                    None
                } else {
                    Some(self.load_url(url.href(), CacheMode::Default, None, HistoryOp::Push))
                }
            } else {
                history_req.map(|delta| self.handle_history_delta(delta))
            };

        if let Some(res) = nav_result {
            match res {
                Ok(meta) => return Ok((js_result, Some(meta))),
                Err(err) => {
                    if changed || sheets_changed {
                        let _ = self.rerender_and_publish();
                    }
                    return Err(err);
                }
            }
        }

        if changed || sheets_changed {
            self.rerender_and_publish()?;
            if self.sync_script_scrolls() {
                self.repaint_and_publish()?;
            }
        } else if self.sync_script_scrolls() {
            self.ensure_rendered()?;
            self.clamp_scrolls();
            self.repaint_and_publish()?;
        }

        Ok((js_result, Some(self.frame_meta())))
    }

    fn ensure_script_attached_for_eval(&mut self) -> Result<bool, String> {
        if self.page.is_none() {
            return Ok(false);
        }
        if self.rendered.is_none()
            && self
                .page
                .as_ref()
                .is_some_and(|p| p.script.is_none() && p.syntax == Syntax::Html)
        {
            self.ensure_rendered()?;
        }
        let scripting = self.scripting();
        let ipc = self.ipc.clone();
        let session_fetcher = self.broker_fetcher.clone();
        let local_storage = Arc::clone(&self.local_storage);
        let history_len = self.history.len();
        let cur_scroll = self.scroll;
        let cur_containers = self.container_scroll_pairs();
        let script_disabled = self.script_execution_disabled;
        let Some(page) = self.page.as_mut() else {
            return Ok(false);
        };
        if page.script.is_none() && page.syntax == Syntax::Html {
            let loader = Box::new(BrokerScriptLoader {
                ipc,
                page: page.url.clone(),
                session_fetcher: session_fetcher.clone(),
            });
            let network = feather_runtime::Network {
                fetcher: session_fetcher,
                local_storage: Some(local_storage),
                ..feather_runtime::Network::default()
            };
            page.script = PageScript::attach_with_loader(
                &page.url,
                &scripting,
                self.interaction.forms.clone(),
                loader,
                Some(network),
            );
            if let Some(script) = page.script.as_mut() {
                script.set_script_execution_disabled(script_disabled);
                script.set_viewport((self.options.width, self.options.height));
                script.set_history_length(history_len);
                script.set_scroll_silent(None, (f64::from(cur_scroll.0), f64::from(cur_scroll.1)));
                for &(node, (sx, sy)) in &cur_containers {
                    script.set_scroll_silent(Some(node), (f64::from(sx), f64::from(sy)));
                }
                if let Some(rendered) = self.rendered.as_ref() {
                    script.sync_rendered(&page.document, rendered);
                }
                script.mark_drawn(&page.document);
            }
        }
        Ok(self.page.as_ref().is_some_and(|p| p.script.is_some()))
    }

    fn handle_cdp_eval_common<F>(
        &mut self,
        invoke: F,
    ) -> Result<(CdpEvalResult, Option<TabFrameMeta>), String>
    where
        F: FnOnce(&mut PageScript, &mut Document) -> Result<crate::CdpEvalOutcome, String>,
    {
        if !self.ensure_script_attached_for_eval()? {
            return Ok((
                CdpEvalResult {
                    result: crate::CdpRemoteObject::undefined(),
                    exception: Some("scripting is unavailable for this document".to_owned()),
                },
                Some(self.frame_meta()),
            ));
        }

        let mut fetcher = self.make_fetcher(CacheMode::Default, None);
        let ipc = self.ipc.clone();
        let Some(page) = self.page.as_mut() else {
            return Err("no document loaded".into());
        };
        let Some(script) = page.script.as_mut() else {
            return Err("scripting is unavailable for this document".into());
        };

        let outcome = invoke(script, &mut page.document)?;
        let eval_result = match outcome {
            crate::CdpEvalOutcome::Ready { result, exception } => CdpEvalResult {
                result,
                exception,
            },
            crate::CdpEvalOutcome::Pending(pending_id) => {
                let deadline = Instant::now() + Duration::from_secs(10);
                let mut settled = None;
                for _ in 0..2_000 {
                    ipc.pump_fetches(script.has_in_flight_net());
                    script.run_due(&mut page.document, false);
                    if let Some(res) = script.poll_cdp_promise(&mut page.document, pending_id) {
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
                        std::thread::sleep(wait);
                    }
                }
                match settled {
                    Some(Ok((result, exception))) => CdpEvalResult { result, exception },
                    Some(Err(err)) => return Err(err),
                    None => {
                        script.cancel_cdp_promise(pending_id);
                        CdpEvalResult {
                            result: crate::CdpRemoteObject::undefined(),
                            exception: Some("Promise did not settle within timeout".to_owned()),
                        }
                    }
                }
            }
        };

        script.run_due(&mut page.document, false);
        let changed = script.changed(&page.document);
        let nav_url = script.take_navigation_request();
        let submission = script.take_submission();
        let history_req = script.take_history_request();

        let sheets_changed = refresh_sheets_with_fetcher(&mut fetcher, page);
        self.interaction.sync(page);
        self.title = title(&page.document).unwrap_or_default();
        self.sync_script_url_and_history();
        self.drain_script_logs();

        let submission_target = submission.filter(|sub| {
            self.page
                .as_ref()
                .is_some_and(|p| crate::may_navigate(&p.url, &sub.url))
        });
        let nav_target = if submission_target.is_none() {
            nav_url.and_then(|addr| {
                let page = self.page.as_ref()?;
                let url = page.base.join(&addr).ok()?;
                crate::may_navigate(&page.url, &url).then_some(url)
            })
        } else {
            None
        };

        let nav_result: Option<Result<TabFrameMeta, String>> =
            if let Some(sub) = submission_target {
                let (url, post) = crate::interact::submission_request(&sub);
                Some(match post {
                    Some((body, ct)) => self.load_url(
                        url.href(),
                        CacheMode::NoStore,
                        Some((body, ct)),
                        HistoryOp::Push,
                    ),
                    None => self.load_url(url.href(), CacheMode::Default, None, HistoryOp::Push),
                })
            } else if let Some(url) = nav_target {
                if self.try_same_document_fragment(&url)? {
                    None
                } else {
                    Some(self.load_url(url.href(), CacheMode::Default, None, HistoryOp::Push))
                }
            } else {
                history_req.map(|delta| self.handle_history_delta(delta))
            };

        if let Some(res) = nav_result {
            match res {
                Ok(meta) => return Ok((eval_result, Some(meta))),
                Err(err) => {
                    if changed || sheets_changed {
                        let _ = self.rerender_and_publish();
                    }
                    return Err(err);
                }
            }
        }

        if changed || sheets_changed {
            self.rerender_and_publish()?;
            if self.sync_script_scrolls() {
                self.repaint_and_publish()?;
            }
        } else if self.sync_script_scrolls() {
            self.ensure_rendered()?;
            self.clamp_scrolls();
            self.repaint_and_publish()?;
        }

        Ok((eval_result, Some(self.frame_meta())))
    }

    fn handle_evaluate_cdp(
        &mut self,
        expression: &str,
        options: crate::CdpEvalOptions,
    ) -> Result<(CdpEvalResult, Option<TabFrameMeta>), String> {
        self.handle_cdp_eval_common(|script, doc| script.evaluate_cdp(doc, expression, options))
    }

    fn handle_call_function_on(
        &mut self,
        function_declaration: &str,
        object_id: Option<&str>,
        arguments: &[crate::CdpCallArgument],
        options: crate::CdpEvalOptions,
    ) -> Result<(CdpEvalResult, Option<TabFrameMeta>), String> {
        self.handle_cdp_eval_common(|script, doc| {
            script.call_function_on(doc, function_declaration, object_id, arguments, options)
        })
    }

    fn handle_release_object(&mut self, object_id: &str) {
        if let Some(script) = self.page.as_mut().and_then(|p| p.script.as_mut()) {
            let _ = script.release_object(object_id);
        }
    }

    fn handle_release_object_group(&mut self, object_group: &str) {
        if let Some(script) = self.page.as_mut().and_then(|p| p.script.as_mut()) {
            script.release_object_group(object_group);
        }
    }

    fn handle_compact_memory(&mut self) -> CompactMemoryResult {
        let before_bytes = worker_memory_bytes();
        if let Some(page) = self.page.as_mut() {
            if let Some(script) = page.script.as_mut() {
                script.collect_garbage(&mut page.document);
                script.release_compile_state();
                script.release_layout_fonts();
            }
            page.document.compact();
            page.document.shrink_to_fit();
        }
        // Drop retained drawing surface, layout tree, styles, and image caches;
        // the latest painted pixels remain valid inside `SharedFrameSlot`.
        self.rendered = None;
        self.cache.clear_cached_resources();
        if let Some(fetcher) = self.broker_fetcher.as_mut() {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_secs());
            fetcher.trim_memory(0, now);
        }
        if let Ok(context) = feather_gfx::Context::acquire() {
            let _ = context.trim_glyph_cache();
        }
        feather_gfx::trim_font_cache();
        crate::memory::trim_heaps();
        let after_bytes = worker_memory_bytes();
        CompactMemoryResult {
            before_bytes,
            after_bytes,
        }
    }

    fn handle_tick(&mut self, animations: bool) -> Result<TabFrameMeta, String> {
        if self.page.is_none() {
            return Err("no page loaded".into());
        }
        let (anim_changed, anim_events) = if animations {
            let changed = self.cache.tick_animations();
            let events = self.cache.animations.take_events();
            (changed, events)
        } else {
            (false, Vec::new())
        };

        let has_in_flight_net = self
            .page
            .as_ref()
            .and_then(|p| p.script.as_ref())
            .is_some_and(PageScript::has_in_flight_net);
        if has_in_flight_net || self.ipc.has_pending_fetches() {
            self.ipc.pump_fetches(has_in_flight_net);
        }

        let mut script_dirty = false;
        let mut nav_target: Option<Url> = None;
        let mut submission_target: Option<feather_forms::FormSubmission> = None;
        let mut history_target: Option<i32> = None;
        let mut sheets_changed = false;

        let mut fetcher = self.make_fetcher(CacheMode::Default, None);
        if let Some(page) = self.page.as_mut() {
            if let Some(script) = page.script.as_mut() {
                if animations && anim_changed {
                    script.tick_animations();
                }
                if !anim_events.is_empty() {
                    script.dispatch_animation_events(&mut page.document, anim_events);
                }
                script_dirty = script.run_due(&mut page.document, true);
                if let Some(sub) = script.take_submission()
                    && crate::may_navigate(&page.url, &sub.url)
                {
                    submission_target = Some(sub);
                } else if let Some(addr) = script.take_navigation_request()
                    && let Ok(url) = page.base.join(&addr)
                    && crate::may_navigate(&page.url, &url)
                {
                    nav_target = Some(url);
                } else {
                    history_target = script.take_history_request();
                }
            }
            sheets_changed = refresh_sheets_with_fetcher(&mut fetcher, page);
            self.interaction.sync(page);
            self.title = title(&page.document).unwrap_or_default();
        }
        self.sync_script_url_and_history();
        self.drain_script_logs();

        if let Some(sub) = submission_target {
            let (url, post) = crate::interact::submission_request(&sub);
            let res = match post {
                Some((body, ct)) => self.load_url(
                    url.href(),
                    CacheMode::NoStore,
                    Some((body, ct)),
                    HistoryOp::Push,
                ),
                None => self.load_url(url.href(), CacheMode::Default, None, HistoryOp::Push),
            };
            return match res {
                Ok(meta) => Ok(meta),
                Err(_) => Ok(self.frame_meta()),
            };
        }
        if let Some(url) = nav_target {
            if self.try_same_document_fragment(&url)? {
                return Ok(self.frame_meta());
            }
            return match self.load_url(url.href(), CacheMode::Default, None, HistoryOp::Push) {
                Ok(meta) => Ok(meta),
                Err(_) => Ok(self.frame_meta()),
            };
        }
        if let Some(delta) = history_target {
            return match self.handle_history_delta(delta) {
                Ok(meta) => Ok(meta),
                Err(_) => Ok(self.frame_meta()),
            };
        }

        if anim_changed || script_dirty || sheets_changed {
            self.rerender_and_publish()?;
            if self.sync_script_scrolls() {
                self.repaint_and_publish()?;
            }
        } else if self.sync_script_scrolls() {
            self.ensure_rendered()?;
            self.clamp_scrolls();
            self.repaint_and_publish()?;
        }

        Ok(self.frame_meta())
    }

    fn shutdown_cleanup(&mut self) {
        self.ipc.mark_shutdown();
        // Explicitly release Direct2D/DirectWrite/WIC resources before thread/process exit.
        self.rendered = None;
        self.cache.clear_cached_resources();
        self.page = None;
        *self
            .transport_cookie_fetcher
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
        self.broker_fetcher = None;
        // Brief yield so any waking fetch helper thread observes `shutting_down`.
        std::thread::sleep(Duration::from_millis(1));
    }
}

impl Drop for ContentWorker {
    fn drop(&mut self) {
        *self
            .transport_cookie_fetcher
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
    }
}

/// Entrypoint for `feather-viewer --content-worker`.
///
/// Connects to the parent broker's inherited IPC pipes and shared framebuffer
/// slot, reports the active kernel sandbox probe, and serves commands until
/// `Shutdown` or pipe close.
pub fn run_content_worker() -> Result<(), String> {
    let channel = IpcChannel::from_child_env().map_err(|e| format!("IPC init failed: {e}"))?;
    let slot = SharedFrameSlot::from_child_env(false)
        .map_err(|e| format!("shared frame slot init failed: {e}"))?;
    let ipc = SharedIpc::new(channel);

    let probe = feather_sandbox::probe_current_process();
    let security = WorkerSecurityStatus {
        is_app_container: probe.is_app_container,
        is_low_integrity: probe.is_low_integrity(),
        acg_enforced: probe.acg_enforced,
        in_job: probe.in_job,
        child_process_restricted: probe.child_process_restricted,
        strict_handle_checks: probe.strict_handle_checks,
        win32k_disabled: probe.win32k_disabled,
        integrity_rid: probe.integrity_rid,
        app_container_sid: probe.app_container_sid,
    };
    ipc.send_initial(&WorkerMessage::Ready(security))?;

    let mut worker = ContentWorker::new(ipc.clone(), slot);

    loop {
        let Some(cmd) = ipc.recv_command()? else {
            break;
        };
        let reply = match cmd {
            BrokerMessage::Navigate {
                url,
                width,
                height,
                scale,
            } => wrap_frame(worker.handle_navigate(&url, width, height, scale)),
            BrokerMessage::SetDocumentContent { html } => {
                wrap_frame(worker.handle_set_document_content(&html))
            }
            BrokerMessage::Reload => wrap_frame(worker.handle_reload()),
            BrokerMessage::GoBack => wrap_frame(worker.handle_go_back()),
            BrokerMessage::GoForward => wrap_frame(worker.handle_go_forward()),
            BrokerMessage::GetNavigationHistory => {
                WorkerMessage::NavigationHistory(worker.handle_get_navigation_history())
            }
            BrokerMessage::NavigateToHistoryEntry { entry_id } => {
                wrap_frame(worker.handle_navigate_to_history_entry(entry_id))
            }
            BrokerMessage::Resize {
                width,
                height,
                scale,
            } => wrap_frame(worker.handle_resize(width, height, scale)),
            BrokerMessage::Pointer {
                kind,
                x,
                y,
                button,
                modifiers,
            } => wrap_frame(worker.handle_pointer(kind, x, y, button, modifiers)),
            BrokerMessage::Wheel {
                x,
                y,
                delta_x,
                delta_y,
                modifiers,
            } => wrap_frame(worker.handle_wheel(x, y, delta_x, delta_y, modifiers)),
            BrokerMessage::Key {
                down,
                key,
                code,
                vk,
                modifiers,
                repeat,
            } => wrap_frame(worker.handle_key(down, key, code, vk, modifiers, repeat)),
            BrokerMessage::TextInput { text } => wrap_frame(worker.handle_text_input(&text)),
            BrokerMessage::EvaluateJs { expression } => match worker.handle_evaluate_js(&expression)
            {
                Ok((eval, meta)) => WorkerMessage::EvalResult { eval, meta },
                Err(message) => WorkerMessage::Error { message },
            },
            BrokerMessage::EvaluateCdp {
                expression,
                options,
            } => match worker.handle_evaluate_cdp(&expression, options) {
                Ok((eval, meta)) => WorkerMessage::CdpEvalResult { eval, meta },
                Err(message) => WorkerMessage::Error { message },
            },
            BrokerMessage::CallFunctionOn {
                function_declaration,
                object_id,
                arguments,
                options,
            } => match worker.handle_call_function_on(
                &function_declaration,
                object_id.as_deref(),
                &arguments,
                options,
            ) {
                Ok((eval, meta)) => WorkerMessage::CdpEvalResult { eval, meta },
                Err(message) => WorkerMessage::Error { message },
            },
            BrokerMessage::ReleaseObject { object_id } => {
                worker.handle_release_object(&object_id);
                WorkerMessage::Ack
            }
            BrokerMessage::ReleaseObjectGroup { object_group } => {
                worker.handle_release_object_group(&object_group);
                WorkerMessage::Ack
            }
            BrokerMessage::CompactMemory => {
                WorkerMessage::CompactResult(worker.handle_compact_memory())
            }
            BrokerMessage::GetConsoleMessages { clear } => {
                WorkerMessage::ConsoleMessages(worker.handle_get_console_messages(clear))
            }
            BrokerMessage::GetDialogs { clear } => {
                WorkerMessage::Dialogs(worker.handle_get_dialogs(clear))
            }
            BrokerMessage::SetDialogPolicy {
                accept,
                prompt_text,
            } => {
                worker.handle_set_dialog_policy(accept, prompt_text);
                WorkerMessage::Ack
            }
            BrokerMessage::SyncCookies {
                url,
                document_cookies,
            } => {
                worker.handle_sync_cookies(&url, &document_cookies);
                WorkerMessage::Ack
            }
            BrokerMessage::SetUserAgentOverride {
                user_agent,
                accept_language,
                platform,
            } => {
                worker.handle_set_user_agent_override(user_agent, accept_language, platform);
                WorkerMessage::Ack
            }
            BrokerMessage::SetEmulatedMedia { media, features } => wrap_frame(
                worker.handle_set_emulated_media(media.as_deref(), features.as_deref()),
            ),
            BrokerMessage::SetScriptExecutionDisabled { disabled } => {
                wrap_frame(worker.handle_set_script_execution_disabled(disabled))
            }
            BrokerMessage::SetTimezoneOverride { timezone_id } => {
                worker.handle_set_timezone_override(timezone_id);
                WorkerMessage::Ack
            }
            BrokerMessage::SetLocaleOverride { locale } => {
                worker.handle_set_locale_override(locale);
                WorkerMessage::Ack
            }
            BrokerMessage::SetGeolocationOverride { geo } => {
                worker.handle_set_geolocation_override(geo);
                WorkerMessage::Ack
            }
            BrokerMessage::Tick { animations } => wrap_frame(worker.handle_tick(animations)),
            BrokerMessage::PrintToPdf(opts) => match worker.handle_print_to_pdf(opts) {
                Ok(data_b64) => WorkerMessage::PdfData { data_b64 },
                Err(message) => WorkerMessage::Error { message },
            },
            BrokerMessage::Shutdown => {
                let _ = ipc.send_reply(&WorkerMessage::ShutdownAck);
                break;
            }
            BrokerMessage::FetchResponse(_) => WorkerMessage::Error {
                message: "unexpected unsolicited FetchResponse".into(),
            },
        };
        ipc.send_reply(&reply)?;
    }

    worker.shutdown_cleanup();
    Ok(())
}

fn wrap_frame(res: Result<TabFrameMeta, String>) -> WorkerMessage {
    match res {
        Ok(meta) => WorkerMessage::FrameResult(meta),
        Err(message) => WorkerMessage::Error { message },
    }
}

fn evaluation_to_js_result(eval: &feather_runtime::Evaluation) -> JsEvalResult {
    if let Some(ex) = &eval.exception {
        return JsEvalResult {
            ok: false,
            value_json: "null".to_owned(),
            exception: Some(ex.clone()),
        };
    }
    let val = match eval.kind.as_str() {
        "string" => JsonValue::from(eval.text.as_str()),
        "number" => match eval.number {
            Some(n) if n.is_finite() => JsonValue::from(n),
            _ => JsonValue::from(eval.text.as_str()),
        },
        "boolean" => JsonValue::Bool(eval.boolean.unwrap_or(false)),
        "undefined" => JsonValue::Null,
        "object" if eval.text == "null" => JsonValue::Null,
        _ => JsonValue::from(eval.text.as_str()),
    };
    JsEvalResult {
        ok: true,
        value_json: val.to_json_string(),
        exception: None,
    }
}

fn worker_memory_bytes() -> u64 {
    crate::process_memory().map_or(0, |m| m.private_bytes as u64)
}

fn cursor_for_node(doc: &Document, node: NodeId) -> TabCursor {
    if link_href_of(doc, node).is_some() {
        return TabCursor::Pointer;
    }
    let mut cur = Some(node);
    let mut guard = doc.node_count().saturating_add(1);
    while let Some(at) = cur {
        guard = guard.saturating_sub(1);
        if guard == 0 {
            break;
        }
        if doc.kind(at) == NodeKind::Element {
            if doc.is_html_element(at, atom::TEXTAREA)
                || (doc.is_html_element(at, atom::INPUT)
                    && InputType::from_element(doc, at).is_text_editable())
            {
                return TabCursor::Text;
            }
            if doc.is_html_element(at, atom::BUTTON)
                || doc.is_html_element(at, atom::SELECT)
                || doc.is_html_element(at, atom::LABEL)
                || doc.is_html_element(at, atom::INPUT)
            {
                return TabCursor::Pointer;
            }
        }
        cur = doc.parent(at);
    }
    TabCursor::Default
}
