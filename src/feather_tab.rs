//! Sandboxed Rust engine tab backend for `--engine feather`.
//!
//! Each live [`FeatherTab`] owns a dedicated broker actor thread driving one
//! OS-sandboxed [`feather_viewer::SandboxedTab`] (`feather-viewer.exe --content-worker`
//! inside Windows AppContainer + Low-IL + ACG + private desktop + strict handles
//! + Job Object memory cap).
//!
//! All tabs share a single [`FeatherProfile`] (`CookieJar`, `HttpCache`,
//! `StorageManager`, and `Arc<DomainBlocklist>` loaded from Feather's built-in
//! `assets/blocklist.txt` + optional user `blocklist.txt`).
//!
//! Low-RAM lifecycle:
//! - Backgrounding a tab calls [`FeatherTab::on_background`], triggering
//!   `CompactMemory` inside the worker while keeping the last rendered frame
//!   immediately available in shared memory.
//! - Unloading a tab drops [`FeatherTab`], cleanly shutting down the worker
//!   process and Job Object (0 MB background RAM, 0 orphan processes).

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use feather_fetch::{DomainBlocklist, Fetcher};
use feather_viewer::{
    BrokerError, BrokerEventObserver, BrowserSession, CdpCallArgument, CdpEvalOptions,
    CdpEvalResult, CompactMemoryResult, ConsoleLogEntry, DEFAULT_MAX_FRAME_HEIGHT,
    DEFAULT_MAX_FRAME_WIDTH, DialogRecord, ExceptionRecord, FetchInterceptHub, GeolocationOverride,
    JsEvalResult, PausedRequestInfo, PdfOptions,
    Modifiers, NavigationHistory, NetworkLogEntry, PointerKind, SandboxedTab, SandboxedTabConfig,
    TabCursor, TabFrameMeta, WorkerSecurityStatus,
};

/// Default User-Agent advertised by Feather's Rust engine profile.
pub const FEATHER_USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/134.0.0.0 Safari/537.36 Feather/0.1";

const MAX_SLOT_WIDTH: u32 = 3840;
const MAX_SLOT_HEIGHT: u32 = 2160;

/// Relative worker executable candidates searched in strict priority order.
const WORKER_RELATIVE_CANDIDATES: [&str; 4] = [
    "engine/target/viewer/release/feather-viewer.exe",
    "engine/target/viewer/debug/feather-viewer.exe",
    "engine/target/release/feather-viewer.exe",
    "engine/target/debug/feather-viewer.exe",
];

/// Resolves the `feather-viewer.exe` content-worker executable path.
///
/// Priority order:
/// 0. Explicit `--worker-exe <path>` argument (fails immediately if missing).
/// 1. Sibling `feather-viewer.exe` next to `current_exe()`.
/// 2. `FEATHER_WORKER_EXE` environment variable.
/// 3. `engine/target/viewer/release/feather-viewer.exe`
/// 4. `engine/target/viewer/debug/feather-viewer.exe`
/// 5. `engine/target/release/feather-viewer.exe`
/// 6. `engine/target/debug/feather-viewer.exe`
pub fn discover_worker_exe(explicit: Option<&Path>) -> Result<PathBuf, String> {
    if let Some(path) = explicit {
        if path.is_file() {
            return Ok(path.to_path_buf());
        }
        return Err(format!(
            "explicit --worker-exe path does not exist: {}",
            path.display()
        ));
    }

    let current_exe = std::env::current_exe().ok();
    let env_override = std::env::var_os("FEATHER_WORKER_EXE")
        .filter(|val| !val.is_empty())
        .map(PathBuf::from);
    let mut roots = Vec::new();
    if let Ok(cwd) = std::env::current_dir() {
        roots.push(cwd);
    }
    if let Some(exe) = current_exe.as_deref() {
        let mut dir = exe.parent();
        for _ in 0..6 {
            let Some(parent) = dir else {
                break;
            };
            if !roots.iter().any(|existing| existing == parent) {
                roots.push(parent.to_path_buf());
            }
            dir = parent.parent();
        }
    }

    discover_worker_exe_from(
        None,
        current_exe.as_deref(),
        env_override.as_deref(),
        &roots,
    )
    .ok_or_else(|| {
        "could not locate feather-viewer.exe (searched sibling of feather.exe, \
         FEATHER_WORKER_EXE, and engine/target/{viewer/,}{release,debug}/feather-viewer.exe; \
         build it with `cargo build -p feather-viewer --bin feather-viewer --target-dir target/viewer` \
         in engine/ or pass --worker-exe <path>)"
            .to_owned()
    })
}

fn discover_worker_exe_from(
    explicit: Option<&Path>,
    current_exe: Option<&Path>,
    env_override: Option<&Path>,
    search_roots: &[PathBuf],
) -> Option<PathBuf> {
    if let Some(path) = explicit {
        return path.is_file().then(|| path.to_path_buf());
    }
    if let Some(sibling) = current_exe
        .and_then(Path::parent)
        .map(|dir| dir.join("feather-viewer.exe"))
        && sibling.is_file()
    {
        return Some(sibling);
    }
    if let Some(env_path) = env_override
        && env_path.is_file()
    {
        return Some(env_path.to_path_buf());
    }
    for rel in WORKER_RELATIVE_CANDIDATES {
        for root in search_roots {
            let candidate = root.join(rel);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

/// Shared profile, network session, tracker blocklist, and worker executable path
/// used by every sandboxed [`FeatherTab`].
pub struct FeatherProfile {
    master_session: Mutex<BrowserSession>,
    fetcher: Fetcher,
    blocklist: Arc<DomainBlocklist>,
    profile_dir: PathBuf,
    worker_exe: PathBuf,
}

impl FeatherProfile {
    /// Opens (or initializes) a Feather engine profile under `profile_dir`,
    /// loading persisted cookies/cache/storage and attaching the tracker blocklist.
    pub fn open(
        profile_dir: PathBuf,
        worker_exe: PathBuf,
        block_trackers: bool,
        builtin_blocklist: &str,
        extra_blocklist: Option<&str>,
    ) -> Result<Arc<Self>, String> {
        let mut list = DomainBlocklist::parse(builtin_blocklist);
        if let Some(extra) = extra_blocklist {
            list.extend_from_str(extra);
        }
        let blocklist = Arc::new(list.with_enabled(block_trackers));

        let mut session = BrowserSession::new(FEATHER_USER_AGENT)
            .map_err(|err| format!("failed to initialize Feather engine session: {err}"))?;
        if let Err(err) = session.load_profile(&profile_dir) {
            eprintln!(
                "feather: could not load profile from {}: {err}",
                profile_dir.display()
            );
        }
        session.set_blocklist(Some(Arc::clone(&blocklist)));
        let fetcher = session.fetcher().clone();

        Ok(Arc::new(Self {
            master_session: Mutex::new(session),
            fetcher,
            blocklist,
            profile_dir,
            worker_exe,
        }))
    }

    /// Creates a per-tab [`BrowserSession`] sharing this profile's `CookieJar`,
    /// `HttpCache`, `PreflightCache`, `DomainBlocklist`, and WinHTTP client.
    pub fn new_tab_session(&self) -> BrowserSession {
        BrowserSession::from_fetcher(self.fetcher.clone())
    }

    /// Atomically persists cookies, HTTP cache, and storage to `profile_dir`.
    pub fn save(&self) {
        let session = self
            .master_session
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Err(err) = session.save_profile(&self.profile_dir) {
            eprintln!(
                "feather: could not save profile to {}: {err}",
                self.profile_dir.display()
            );
        }
    }

    pub fn blocklist(&self) -> &Arc<DomainBlocklist> {
        &self.blocklist
    }

    pub fn fetcher(&self) -> &Fetcher {
        &self.fetcher
    }

    pub fn worker_exe(&self) -> &Path {
        &self.worker_exe
    }

    pub fn clear_cookies(&self) {
        self.fetcher.cookies().clear();
    }

    pub fn clear_cache(&self) {
        self.fetcher.cache().clear();
    }
}

/// Latest RGBA8888 pixels copied out of a tab's shared memory frame slot.
#[derive(Clone)]
pub struct FramePixels {
    #[allow(dead_code)]
    pub generation: u64,
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// Thread-safe snapshot of a [`FeatherTab`]'s navigation and renderer state.
#[derive(Clone, Debug)]
pub struct FeatherTabSnapshot {
    pub url: String,
    pub title: String,
    pub can_back: bool,
    pub can_forward: bool,
    pub cursor: TabCursor,
    pub width: u32,
    pub height: u32,
    pub scale: f32,
    pub memory_bytes: u64,
    pub blocked_count: u32,
    pub sleeping: bool,
    pub crashed: bool,
    pub navigation_seq: u64,
    pub security: WorkerSecurityStatus,
}

/// Lifecycle callback interface notified by a [`FeatherTab`]'s background actor.
pub trait FeatherTabObserver: Send + Sync + 'static {
    fn on_loading(&self, _tab_id: u32, _loading: bool) {}
    fn on_frame(&self, _tab_id: u32, _meta: &TabFrameMeta) {}
    fn on_crashed(&self, _tab_id: u32) {}
    fn on_console(&self, _tab_id: u32, _entry: &ConsoleLogEntry) {}
    fn on_exception(&self, _tab_id: u32, _record: &ExceptionRecord) {}
    fn on_dialog(&self, _tab_id: u32, _record: &DialogRecord) {}
    #[allow(clippy::too_many_arguments)]
    fn on_network_request_will_be_sent(
        &self,
        _tab_id: u32,
        _id: u64,
        _method: &str,
        _url: &str,
        _headers: &[(String, String)],
        _is_subresource: bool,
        _timestamp_ms: u64,
    ) {
    }
    fn on_network_response_received(&self, _tab_id: u32, _entry: &NetworkLogEntry) {}
    fn on_network_loading_finished(
        &self,
        _tab_id: u32,
        _id: u64,
        _encoded_data_length: usize,
        _timestamp_ms: u64,
    ) {
    }
    fn on_network_loading_failed(
        &self,
        _tab_id: u32,
        _id: u64,
        _error: &str,
        _blocked: bool,
        _timestamp_ms: u64,
    ) {
    }
    fn on_fetch_request_paused(&self, _tab_id: u32, _paused: &PausedRequestInfo) {}
}

/// No-op observer used by headless CDP tabs and standalone unit tests.
pub struct NoopObserver;

impl FeatherTabObserver for NoopObserver {}

struct SharedTabState {
    pid: AtomicU32,
    sleeping: AtomicBool,
    backgrounded: AtomicBool,
    snapshot: Mutex<FeatherTabSnapshot>,
    latest_frame: Mutex<Option<Arc<FramePixels>>>,
    cdp_observer: Mutex<Option<Arc<dyn FeatherTabObserver>>>,
    intercept_hub: Arc<FetchInterceptHub>,
}

struct TabBrokerObserverBridge {
    tab_id: u32,
    primary: Arc<dyn FeatherTabObserver>,
    shared: Arc<SharedTabState>,
}

impl TabBrokerObserverBridge {
    fn secondary(&self) -> Option<Arc<dyn FeatherTabObserver>> {
        self.shared
            .cdp_observer
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }
}

impl BrokerEventObserver for TabBrokerObserverBridge {
    fn on_console(&self, entry: &ConsoleLogEntry) {
        self.primary.on_console(self.tab_id, entry);
        if let Some(sec) = self.secondary() {
            sec.on_console(self.tab_id, entry);
        }
    }

    fn on_exception(&self, record: &ExceptionRecord) {
        self.primary.on_exception(self.tab_id, record);
        if let Some(sec) = self.secondary() {
            sec.on_exception(self.tab_id, record);
        }
    }

    fn on_dialog(&self, record: &DialogRecord) {
        self.primary.on_dialog(self.tab_id, record);
        if let Some(sec) = self.secondary() {
            sec.on_dialog(self.tab_id, record);
        }
    }

    fn on_network_request_will_be_sent(
        &self,
        id: u64,
        method: &str,
        url: &str,
        headers: &[(String, String)],
        is_subresource: bool,
        timestamp_ms: u64,
    ) {
        self.primary.on_network_request_will_be_sent(
            self.tab_id,
            id,
            method,
            url,
            headers,
            is_subresource,
            timestamp_ms,
        );
        if let Some(sec) = self.secondary() {
            sec.on_network_request_will_be_sent(
                self.tab_id,
                id,
                method,
                url,
                headers,
                is_subresource,
                timestamp_ms,
            );
        }
    }

    fn on_network_response_received(&self, entry: &NetworkLogEntry) {
        self.primary
            .on_network_response_received(self.tab_id, entry);
        if let Some(sec) = self.secondary() {
            sec.on_network_response_received(self.tab_id, entry);
        }
    }

    fn on_network_loading_finished(
        &self,
        id: u64,
        encoded_data_length: usize,
        timestamp_ms: u64,
    ) {
        self.primary.on_network_loading_finished(
            self.tab_id,
            id,
            encoded_data_length,
            timestamp_ms,
        );
        if let Some(sec) = self.secondary() {
            sec.on_network_loading_finished(self.tab_id, id, encoded_data_length, timestamp_ms);
        }
    }

    fn on_network_loading_failed(
        &self,
        id: u64,
        error: &str,
        blocked: bool,
        timestamp_ms: u64,
    ) {
        self.primary
            .on_network_loading_failed(self.tab_id, id, error, blocked, timestamp_ms);
        if let Some(sec) = self.secondary() {
            sec.on_network_loading_failed(self.tab_id, id, error, blocked, timestamp_ms);
        }
    }

    fn on_fetch_request_paused(&self, paused: &PausedRequestInfo) {
        self.primary.on_fetch_request_paused(self.tab_id, paused);
        if let Some(sec) = self.secondary() {
            sec.on_fetch_request_paused(self.tab_id, paused);
        }
    }
}

enum TabCmd {
    Navigate {
        url: String,
        width: u32,
        height: u32,
        scale: f32,
        reply: Option<mpsc::SyncSender<Result<TabFrameMeta, BrokerError>>>,
    },
    SetDocumentContent {
        html: String,
        reply: mpsc::SyncSender<Result<TabFrameMeta, BrokerError>>,
    },
    Reload {
        reply: Option<mpsc::SyncSender<Result<TabFrameMeta, BrokerError>>>,
    },
    Back {
        reply: Option<mpsc::SyncSender<Result<TabFrameMeta, BrokerError>>>,
    },
    Forward {
        reply: Option<mpsc::SyncSender<Result<TabFrameMeta, BrokerError>>>,
    },
    GetNavigationHistory {
        reply: mpsc::SyncSender<Result<NavigationHistory, BrokerError>>,
    },
    NavigateToHistoryEntry {
        entry_id: u64,
        reply: mpsc::SyncSender<Result<TabFrameMeta, BrokerError>>,
    },
    Resize {
        width: u32,
        height: u32,
        scale: f32,
        reply: Option<mpsc::SyncSender<Result<TabFrameMeta, BrokerError>>>,
    },
    Pointer {
        kind: PointerKind,
        x: f32,
        y: f32,
        button: u16,
        modifiers: Modifiers,
        reply: Option<mpsc::SyncSender<Result<TabFrameMeta, BrokerError>>>,
    },
    Wheel {
        x: f32,
        y: f32,
        delta_x: f32,
        delta_y: f32,
        modifiers: Modifiers,
        reply: Option<mpsc::SyncSender<Result<TabFrameMeta, BrokerError>>>,
    },
    Key {
        down: bool,
        key: Option<String>,
        code: Option<String>,
        vk: u32,
        modifiers: Modifiers,
        repeat: bool,
        reply: Option<mpsc::SyncSender<Result<TabFrameMeta, BrokerError>>>,
    },
    TextInput {
        text: String,
        reply: Option<mpsc::SyncSender<Result<TabFrameMeta, BrokerError>>>,
    },
    EvaluateJs {
        expression: String,
        reply: mpsc::SyncSender<Result<JsEvalResult, BrokerError>>,
    },
    EvaluateCdp {
        expression: String,
        options: CdpEvalOptions,
        reply: mpsc::SyncSender<Result<CdpEvalResult, BrokerError>>,
    },
    CallFunctionOn {
        function_declaration: String,
        object_id: Option<String>,
        arguments: Vec<CdpCallArgument>,
        options: CdpEvalOptions,
        reply: mpsc::SyncSender<Result<CdpEvalResult, BrokerError>>,
    },
    ReleaseObject {
        object_id: String,
        reply: mpsc::SyncSender<Result<(), BrokerError>>,
    },
    ReleaseObjectGroup {
        object_group: String,
        reply: mpsc::SyncSender<Result<(), BrokerError>>,
    },
    CompactMemory {
        reply: Option<mpsc::SyncSender<Result<CompactMemoryResult, BrokerError>>>,
    },
    GetConsoleMessages {
        clear: bool,
        reply: mpsc::SyncSender<Result<Vec<ConsoleLogEntry>, BrokerError>>,
    },
    GetDialogs {
        clear: bool,
        reply: mpsc::SyncSender<Result<Vec<DialogRecord>, BrokerError>>,
    },
    SetDialogPolicy {
        accept: bool,
        prompt_text: Option<String>,
        reply: mpsc::SyncSender<Result<(), BrokerError>>,
    },
    GetNetworkRequests {
        clear: bool,
        reply: mpsc::SyncSender<Vec<NetworkLogEntry>>,
    },
    GetNetworkRequest {
        id: u64,
        reply: mpsc::SyncSender<Option<NetworkLogEntry>>,
    },
    GetResponseBody {
        id: u64,
        reply: mpsc::SyncSender<Option<(String, bool)>>,
    },
    SetExtraHeaders {
        headers: Vec<(String, String)>,
        reply: mpsc::SyncSender<()>,
    },
    SetCacheDisabled {
        disabled: bool,
        reply: mpsc::SyncSender<()>,
    },
    SyncCookies {
        reply: mpsc::SyncSender<Result<(), BrokerError>>,
    },
    SetUserAgentOverride {
        user_agent: String,
        accept_language: Option<String>,
        platform: Option<String>,
        reply: mpsc::SyncSender<Result<(), BrokerError>>,
    },
    SetEmulatedMedia {
        media: Option<String>,
        features: Option<Vec<(String, String)>>,
        reply: mpsc::SyncSender<Result<TabFrameMeta, BrokerError>>,
    },
    SetScriptExecutionDisabled {
        disabled: bool,
        reply: mpsc::SyncSender<Result<TabFrameMeta, BrokerError>>,
    },
    SetTimezoneOverride {
        timezone_id: Option<String>,
        reply: mpsc::SyncSender<Result<(), BrokerError>>,
    },
    SetLocaleOverride {
        locale: Option<String>,
        reply: mpsc::SyncSender<Result<(), BrokerError>>,
    },
    SetGeolocationOverride {
        geo: Option<GeolocationOverride>,
        reply: mpsc::SyncSender<Result<(), BrokerError>>,
    },
    Tick,
    ScriptTick,
    CapturePng {
        reply: mpsc::SyncSender<Result<Vec<u8>, String>>,
    },
    PrintToPdf {
        options: PdfOptions,
        reply: mpsc::SyncSender<Result<String, BrokerError>>,
    },
    #[allow(dead_code)]
    ReadFrame {
        reply: mpsc::SyncSender<Result<FramePixels, String>>,
    },
    RestoreCachedFrame {
        reply: mpsc::SyncSender<bool>,
    },
    Shutdown,
}

/// Cloneable thread-safe command handle to a running [`FeatherTab`] actor.
///
/// Used both by [`FeatherTab`] on the UI thread and by [`crate::feather_cdp_bridge`]
/// on CDP WebSocket threads without blocking the Win32 event loop.
#[derive(Clone)]
pub struct FeatherTabHandle {
    tx: mpsc::Sender<TabCmd>,
    shared: Arc<SharedTabState>,
}

impl FeatherTabHandle {
    pub fn pid(&self) -> u32 {
        self.shared.pid.load(Ordering::Acquire)
    }

    pub fn snapshot(&self) -> FeatherTabSnapshot {
        let mut snap = self
            .shared
            .snapshot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        snap.sleeping = self.shared.sleeping.load(Ordering::Acquire);
        snap
    }

    pub fn latest_frame(&self) -> Option<Arc<FramePixels>> {
        self.shared
            .latest_frame
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    pub fn blocked_count(&self) -> u32 {
        self.shared
            .snapshot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .blocked_count
    }

    pub fn is_sleeping(&self) -> bool {
        self.shared.sleeping.load(Ordering::Acquire)
    }

    pub fn set_sleeping(&self, sleeping: bool) {
        self.shared.sleeping.store(sleeping, Ordering::Release);
    }

    pub fn set_backgrounded(&self, backgrounded: bool) {
        self.shared
            .backgrounded
            .store(backgrounded, Ordering::Release);
    }

    /// Attaches or clears an auxiliary observer (used by CDP bridges on
    /// pre-existing windowed tabs to receive broker telemetry events).
    pub fn set_cdp_observer(&self, observer: Option<Arc<dyn FeatherTabObserver>>) {
        *self
            .shared
            .cdp_observer
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = observer;
    }

    /// Returns this tab's shared deadlock-free [`FetchInterceptHub`].
    pub fn intercept_hub(&self) -> Arc<FetchInterceptHub> {
        Arc::clone(&self.shared.intercept_hub)
    }

    /// Immediately clears and shrinks any broker-side cached RGBA framebuffer
    /// copy so backgrounded tabs do not retain duplicate pixel buffers in
    /// `feather.exe` (pixels remain available directly in `SharedFrameSlot`).
    pub fn clear_cached_frame(&self) {
        clear_cached_frame(&self.shared);
    }

    // ---- Non-blocking UI commands ------------------------------------------

    pub fn navigate(&self, url: impl Into<String>, width: u32, height: u32, scale: f32) {
        let _ = self.tx.send(TabCmd::Navigate {
            url: url.into(),
            width,
            height,
            scale,
            reply: None,
        });
    }

    pub fn reload(&self) {
        let _ = self.tx.send(TabCmd::Reload { reply: None });
    }

    pub fn go_back(&self) {
        let _ = self.tx.send(TabCmd::Back { reply: None });
    }

    pub fn go_forward(&self) {
        let _ = self.tx.send(TabCmd::Forward { reply: None });
    }

    pub fn resize(&self, width: u32, height: u32, scale: f32) {
        let _ = self.tx.send(TabCmd::Resize {
            width,
            height,
            scale,
            reply: None,
        });
    }

    pub fn pointer(&self, kind: PointerKind, x: f32, y: f32, button: u16, modifiers: Modifiers) {
        let _ = self.tx.send(TabCmd::Pointer {
            kind,
            x,
            y,
            button,
            modifiers,
            reply: None,
        });
    }

    pub fn wheel(&self, x: f32, y: f32, delta_x: f32, delta_y: f32, modifiers: Modifiers) {
        let _ = self.tx.send(TabCmd::Wheel {
            x,
            y,
            delta_x,
            delta_y,
            modifiers,
            reply: None,
        });
    }

    pub fn key(
        &self,
        down: bool,
        key: Option<String>,
        code: Option<String>,
        vk: u32,
        modifiers: Modifiers,
        repeat: bool,
    ) {
        let _ = self.tx.send(TabCmd::Key {
            down,
            key,
            code,
            vk,
            modifiers,
            repeat,
            reply: None,
        });
    }

    pub fn text_input(&self, text: impl Into<String>) {
        let _ = self.tx.send(TabCmd::TextInput {
            text: text.into(),
            reply: None,
        });
    }

    pub fn compact_memory(&self) {
        let _ = self.tx.send(TabCmd::CompactMemory { reply: None });
    }

    pub fn tick(&self) {
        let _ = self.tx.send(TabCmd::Tick);
    }

    // ---- Synchronous RPC commands (CDP & tests) ----------------------------

    pub fn navigate_sync(
        &self,
        url: impl Into<String>,
        width: u32,
        height: u32,
        scale: f32,
    ) -> Result<TabFrameMeta, BrokerError> {
        let (reply, rx) = mpsc::sync_channel(1);
        self.tx
            .send(TabCmd::Navigate {
                url: url.into(),
                width,
                height,
                scale,
                reply: Some(reply),
            })
            .map_err(|_| BrokerError::WorkerCrashed)?;
        rx.recv().unwrap_or(Err(BrokerError::WorkerCrashed))
    }

    pub fn set_document_content_sync(
        &self,
        html: impl Into<String>,
    ) -> Result<TabFrameMeta, BrokerError> {
        let (reply, rx) = mpsc::sync_channel(1);
        self.tx
            .send(TabCmd::SetDocumentContent {
                html: html.into(),
                reply,
            })
            .map_err(|_| BrokerError::WorkerCrashed)?;
        rx.recv().unwrap_or(Err(BrokerError::WorkerCrashed))
    }

    pub fn reload_sync(&self) -> Result<TabFrameMeta, BrokerError> {
        let (reply, rx) = mpsc::sync_channel(1);
        self.tx
            .send(TabCmd::Reload { reply: Some(reply) })
            .map_err(|_| BrokerError::WorkerCrashed)?;
        rx.recv().unwrap_or(Err(BrokerError::WorkerCrashed))
    }

    #[allow(dead_code)]
    pub fn go_back_sync(&self) -> Result<TabFrameMeta, BrokerError> {
        let (reply, rx) = mpsc::sync_channel(1);
        self.tx
            .send(TabCmd::Back { reply: Some(reply) })
            .map_err(|_| BrokerError::WorkerCrashed)?;
        rx.recv().unwrap_or(Err(BrokerError::WorkerCrashed))
    }

    #[allow(dead_code)]
    pub fn go_forward_sync(&self) -> Result<TabFrameMeta, BrokerError> {
        let (reply, rx) = mpsc::sync_channel(1);
        self.tx
            .send(TabCmd::Forward { reply: Some(reply) })
            .map_err(|_| BrokerError::WorkerCrashed)?;
        rx.recv().unwrap_or(Err(BrokerError::WorkerCrashed))
    }

    pub fn navigation_history_sync(&self) -> Result<NavigationHistory, BrokerError> {
        let (reply, rx) = mpsc::sync_channel(1);
        self.tx
            .send(TabCmd::GetNavigationHistory { reply })
            .map_err(|_| BrokerError::WorkerCrashed)?;
        rx.recv().unwrap_or(Err(BrokerError::WorkerCrashed))
    }

    pub fn navigate_to_history_entry_sync(
        &self,
        entry_id: u64,
    ) -> Result<TabFrameMeta, BrokerError> {
        let (reply, rx) = mpsc::sync_channel(1);
        self.tx
            .send(TabCmd::NavigateToHistoryEntry { entry_id, reply })
            .map_err(|_| BrokerError::WorkerCrashed)?;
        rx.recv().unwrap_or(Err(BrokerError::WorkerCrashed))
    }

    pub fn console_messages_sync(&self, clear: bool) -> Result<Vec<ConsoleLogEntry>, BrokerError> {
        let (reply, rx) = mpsc::sync_channel(1);
        self.tx
            .send(TabCmd::GetConsoleMessages { clear, reply })
            .map_err(|_| BrokerError::WorkerCrashed)?;
        rx.recv().unwrap_or(Err(BrokerError::WorkerCrashed))
    }

    pub fn dialogs_sync(&self, clear: bool) -> Result<Vec<DialogRecord>, BrokerError> {
        let (reply, rx) = mpsc::sync_channel(1);
        self.tx
            .send(TabCmd::GetDialogs { clear, reply })
            .map_err(|_| BrokerError::WorkerCrashed)?;
        rx.recv().unwrap_or(Err(BrokerError::WorkerCrashed))
    }

    pub fn set_dialog_policy_sync(
        &self,
        accept: bool,
        prompt_text: Option<String>,
    ) -> Result<(), BrokerError> {
        let (reply, rx) = mpsc::sync_channel(1);
        self.tx
            .send(TabCmd::SetDialogPolicy {
                accept,
                prompt_text,
                reply,
            })
            .map_err(|_| BrokerError::WorkerCrashed)?;
        rx.recv().unwrap_or(Err(BrokerError::WorkerCrashed))
    }

    pub fn network_requests_sync(&self, clear: bool) -> Result<Vec<NetworkLogEntry>, BrokerError> {
        let (reply, rx) = mpsc::sync_channel(1);
        self.tx
            .send(TabCmd::GetNetworkRequests { clear, reply })
            .map_err(|_| BrokerError::WorkerCrashed)?;
        rx.recv().map_err(|_| BrokerError::WorkerCrashed)
    }

    pub fn network_request_sync(&self, id: u64) -> Result<Option<NetworkLogEntry>, BrokerError> {
        let (reply, rx) = mpsc::sync_channel(1);
        self.tx
            .send(TabCmd::GetNetworkRequest { id, reply })
            .map_err(|_| BrokerError::WorkerCrashed)?;
        rx.recv().map_err(|_| BrokerError::WorkerCrashed)
    }

    pub fn network_response_body_sync(
        &self,
        id: u64,
    ) -> Result<Option<(String, bool)>, BrokerError> {
        let (reply, rx) = mpsc::sync_channel(1);
        self.tx
            .send(TabCmd::GetResponseBody { id, reply })
            .map_err(|_| BrokerError::WorkerCrashed)?;
        rx.recv().map_err(|_| BrokerError::WorkerCrashed)
    }

    pub fn set_extra_headers_sync(&self, headers: Vec<(String, String)>) -> Result<(), BrokerError> {
        let (reply, rx) = mpsc::sync_channel(1);
        self.tx
            .send(TabCmd::SetExtraHeaders { headers, reply })
            .map_err(|_| BrokerError::WorkerCrashed)?;
        rx.recv().map_err(|_| BrokerError::WorkerCrashed)
    }

    pub fn set_cache_disabled_sync(&self, disabled: bool) -> Result<(), BrokerError> {
        let (reply, rx) = mpsc::sync_channel(1);
        self.tx
            .send(TabCmd::SetCacheDisabled { disabled, reply })
            .map_err(|_| BrokerError::WorkerCrashed)?;
        rx.recv().map_err(|_| BrokerError::WorkerCrashed)
    }

    pub fn sync_cookies_sync(&self) -> Result<(), BrokerError> {
        let (reply, rx) = mpsc::sync_channel(1);
        self.tx
            .send(TabCmd::SyncCookies { reply })
            .map_err(|_| BrokerError::WorkerCrashed)?;
        rx.recv().unwrap_or(Err(BrokerError::WorkerCrashed))
    }

    pub fn set_user_agent_override_sync(
        &self,
        user_agent: String,
        accept_language: Option<String>,
        platform: Option<String>,
    ) -> Result<(), BrokerError> {
        let (reply, rx) = mpsc::sync_channel(1);
        self.tx
            .send(TabCmd::SetUserAgentOverride {
                user_agent,
                accept_language,
                platform,
                reply,
            })
            .map_err(|_| BrokerError::WorkerCrashed)?;
        rx.recv().unwrap_or(Err(BrokerError::WorkerCrashed))
    }

    pub fn set_emulated_media_sync(
        &self,
        media: Option<String>,
        features: Option<Vec<(String, String)>>,
    ) -> Result<TabFrameMeta, BrokerError> {
        let (reply, rx) = mpsc::sync_channel(1);
        self.tx
            .send(TabCmd::SetEmulatedMedia {
                media,
                features,
                reply,
            })
            .map_err(|_| BrokerError::WorkerCrashed)?;
        rx.recv().unwrap_or(Err(BrokerError::WorkerCrashed))
    }

    pub fn set_script_execution_disabled_sync(
        &self,
        disabled: bool,
    ) -> Result<TabFrameMeta, BrokerError> {
        let (reply, rx) = mpsc::sync_channel(1);
        self.tx
            .send(TabCmd::SetScriptExecutionDisabled { disabled, reply })
            .map_err(|_| BrokerError::WorkerCrashed)?;
        rx.recv().unwrap_or(Err(BrokerError::WorkerCrashed))
    }

    pub fn set_timezone_override_sync(
        &self,
        timezone_id: Option<String>,
    ) -> Result<(), BrokerError> {
        let (reply, rx) = mpsc::sync_channel(1);
        self.tx
            .send(TabCmd::SetTimezoneOverride { timezone_id, reply })
            .map_err(|_| BrokerError::WorkerCrashed)?;
        rx.recv().unwrap_or(Err(BrokerError::WorkerCrashed))
    }

    pub fn set_locale_override_sync(&self, locale: Option<String>) -> Result<(), BrokerError> {
        let (reply, rx) = mpsc::sync_channel(1);
        self.tx
            .send(TabCmd::SetLocaleOverride { locale, reply })
            .map_err(|_| BrokerError::WorkerCrashed)?;
        rx.recv().unwrap_or(Err(BrokerError::WorkerCrashed))
    }

    pub fn set_geolocation_override_sync(
        &self,
        geo: Option<GeolocationOverride>,
    ) -> Result<(), BrokerError> {
        let (reply, rx) = mpsc::sync_channel(1);
        self.tx
            .send(TabCmd::SetGeolocationOverride { geo, reply })
            .map_err(|_| BrokerError::WorkerCrashed)?;
        rx.recv().unwrap_or(Err(BrokerError::WorkerCrashed))
    }

    pub fn resize_sync(
        &self,
        width: u32,
        height: u32,
        scale: f32,
    ) -> Result<TabFrameMeta, BrokerError> {
        let (reply, rx) = mpsc::sync_channel(1);
        self.tx
            .send(TabCmd::Resize {
                width,
                height,
                scale,
                reply: Some(reply),
            })
            .map_err(|_| BrokerError::WorkerCrashed)?;
        rx.recv().unwrap_or(Err(BrokerError::WorkerCrashed))
    }

    pub fn pointer_sync(
        &self,
        kind: PointerKind,
        x: f32,
        y: f32,
        button: u16,
        modifiers: Modifiers,
    ) -> Result<TabFrameMeta, BrokerError> {
        let (reply, rx) = mpsc::sync_channel(1);
        self.tx
            .send(TabCmd::Pointer {
                kind,
                x,
                y,
                button,
                modifiers,
                reply: Some(reply),
            })
            .map_err(|_| BrokerError::WorkerCrashed)?;
        rx.recv().unwrap_or(Err(BrokerError::WorkerCrashed))
    }

    pub fn wheel_sync(
        &self,
        x: f32,
        y: f32,
        delta_x: f32,
        delta_y: f32,
        modifiers: Modifiers,
    ) -> Result<TabFrameMeta, BrokerError> {
        let (reply, rx) = mpsc::sync_channel(1);
        self.tx
            .send(TabCmd::Wheel {
                x,
                y,
                delta_x,
                delta_y,
                modifiers,
                reply: Some(reply),
            })
            .map_err(|_| BrokerError::WorkerCrashed)?;
        rx.recv().unwrap_or(Err(BrokerError::WorkerCrashed))
    }

    pub fn key_sync(
        &self,
        down: bool,
        key: Option<String>,
        code: Option<String>,
        vk: u32,
        modifiers: Modifiers,
        repeat: bool,
    ) -> Result<TabFrameMeta, BrokerError> {
        let (reply, rx) = mpsc::sync_channel(1);
        self.tx
            .send(TabCmd::Key {
                down,
                key,
                code,
                vk,
                modifiers,
                repeat,
                reply: Some(reply),
            })
            .map_err(|_| BrokerError::WorkerCrashed)?;
        rx.recv().unwrap_or(Err(BrokerError::WorkerCrashed))
    }

    pub fn text_input_sync(&self, text: impl Into<String>) -> Result<TabFrameMeta, BrokerError> {
        let (reply, rx) = mpsc::sync_channel(1);
        self.tx
            .send(TabCmd::TextInput {
                text: text.into(),
                reply: Some(reply),
            })
            .map_err(|_| BrokerError::WorkerCrashed)?;
        rx.recv().unwrap_or(Err(BrokerError::WorkerCrashed))
    }

    pub fn evaluate_js_sync(
        &self,
        expression: impl Into<String>,
    ) -> Result<JsEvalResult, BrokerError> {
        let (reply, rx) = mpsc::sync_channel(1);
        self.tx
            .send(TabCmd::EvaluateJs {
                expression: expression.into(),
                reply,
            })
            .map_err(|_| BrokerError::WorkerCrashed)?;
        rx.recv().unwrap_or(Err(BrokerError::WorkerCrashed))
    }

    pub fn evaluate_cdp_sync(
        &self,
        expression: impl Into<String>,
        options: CdpEvalOptions,
    ) -> Result<CdpEvalResult, BrokerError> {
        let (reply, rx) = mpsc::sync_channel(1);
        self.tx
            .send(TabCmd::EvaluateCdp {
                expression: expression.into(),
                options,
                reply,
            })
            .map_err(|_| BrokerError::WorkerCrashed)?;
        rx.recv().unwrap_or(Err(BrokerError::WorkerCrashed))
    }

    pub fn call_function_on_sync(
        &self,
        function_declaration: impl Into<String>,
        object_id: Option<String>,
        arguments: Vec<CdpCallArgument>,
        options: CdpEvalOptions,
    ) -> Result<CdpEvalResult, BrokerError> {
        let (reply, rx) = mpsc::sync_channel(1);
        self.tx
            .send(TabCmd::CallFunctionOn {
                function_declaration: function_declaration.into(),
                object_id,
                arguments,
                options,
                reply,
            })
            .map_err(|_| BrokerError::WorkerCrashed)?;
        rx.recv().unwrap_or(Err(BrokerError::WorkerCrashed))
    }

    pub fn release_object_sync(&self, object_id: impl Into<String>) -> Result<(), BrokerError> {
        let (reply, rx) = mpsc::sync_channel(1);
        self.tx
            .send(TabCmd::ReleaseObject {
                object_id: object_id.into(),
                reply,
            })
            .map_err(|_| BrokerError::WorkerCrashed)?;
        rx.recv().unwrap_or(Err(BrokerError::WorkerCrashed))
    }

    pub fn release_object_group_sync(
        &self,
        object_group: impl Into<String>,
    ) -> Result<(), BrokerError> {
        let (reply, rx) = mpsc::sync_channel(1);
        self.tx
            .send(TabCmd::ReleaseObjectGroup {
                object_group: object_group.into(),
                reply,
            })
            .map_err(|_| BrokerError::WorkerCrashed)?;
        rx.recv().unwrap_or(Err(BrokerError::WorkerCrashed))
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn compact_memory_sync(&self) -> Result<CompactMemoryResult, BrokerError> {
        let (reply, rx) = mpsc::sync_channel(1);
        self.tx
            .send(TabCmd::CompactMemory { reply: Some(reply) })
            .map_err(|_| BrokerError::WorkerCrashed)?;
        rx.recv().unwrap_or(Err(BrokerError::WorkerCrashed))
    }

    pub fn capture_png_sync(&self) -> Result<Vec<u8>, String> {
        let (reply, rx) = mpsc::sync_channel(1);
        self.tx
            .send(TabCmd::CapturePng { reply })
            .map_err(|_| "sandboxed tab worker exited".to_owned())?;
        rx.recv()
            .unwrap_or_else(|_| Err("sandboxed tab worker exited".to_owned()))
    }

    pub fn print_to_pdf_sync(&self, options: PdfOptions) -> Result<String, BrokerError> {
        let (reply, rx) = mpsc::sync_channel(1);
        self.tx
            .send(TabCmd::PrintToPdf { options, reply })
            .map_err(|_| BrokerError::WorkerCrashed)?;
        rx.recv().unwrap_or(Err(BrokerError::WorkerCrashed))
    }

    #[allow(dead_code)]
    pub fn read_frame_sync(&self) -> Result<FramePixels, String> {
        let (reply, rx) = mpsc::sync_channel(1);
        self.tx
            .send(TabCmd::ReadFrame { reply })
            .map_err(|_| "sandboxed tab worker exited".to_owned())?;
        rx.recv()
            .unwrap_or_else(|_| Err("sandboxed tab worker exited".to_owned()))
    }

    pub fn restore_cached_frame_sync(&self) -> bool {
        let (reply, rx) = mpsc::sync_channel(1);
        if self.tx.send(TabCmd::RestoreCachedFrame { reply }).is_err() {
            return false;
        }
        rx.recv().unwrap_or(false)
    }
}

/// Owned handle to one live sandboxed Feather engine tab and its background
/// broker actor thread.
///
/// Dropping [`FeatherTab`] sends `Shutdown`, joins the actor thread, and shuts
/// down the underlying Windows Job Object (`KILL_ON_JOB_CLOSE`), guaranteeing
/// 0 MB background RAM and 0 orphan processes.
pub struct FeatherTab {
    handle: FeatherTabHandle,
    tx_shutdown: Option<mpsc::Sender<TabCmd>>,
    worker: Option<JoinHandle<()>>,
}

impl FeatherTab {
    /// Spawns a new sandboxed `feather-viewer.exe --content-worker` tab actor.
    pub fn spawn(
        tab_id: u32,
        profile: &Arc<FeatherProfile>,
        initial_viewport: (u32, u32, f32),
        observer: Arc<dyn FeatherTabObserver>,
    ) -> Result<Self, BrokerError> {
        let scale = sanitize_scale(initial_viewport.2);
        let init_w = initial_viewport.0.clamp(1, 8192);
        let init_h = initial_viewport.1.clamp(1, 8192);
        let phys_w = ((init_w as f32 * scale).ceil() as u32).max(1);
        let phys_h = ((init_h as f32 * scale).ceil() as u32).max(1);
        let max_width = phys_w.clamp(DEFAULT_MAX_FRAME_WIDTH, MAX_SLOT_WIDTH);
        let max_height = phys_h.clamp(DEFAULT_MAX_FRAME_HEIGHT, MAX_SLOT_HEIGHT);

        let config = SandboxedTabConfig {
            max_width,
            max_height,
            ..SandboxedTabConfig::default()
        };

        let (tx, rx) = mpsc::channel::<TabCmd>();
        let (ready_tx, ready_rx) =
            mpsc::sync_channel::<Result<(u32, WorkerSecurityStatus), BrokerError>>(1);

        let shared = Arc::new(SharedTabState {
            pid: AtomicU32::new(0),
            sleeping: AtomicBool::new(false),
            backgrounded: AtomicBool::new(false),
            snapshot: Mutex::new(FeatherTabSnapshot {
                url: String::new(),
                title: String::new(),
                can_back: false,
                can_forward: false,
                cursor: TabCursor::Default,
                width: init_w,
                height: init_h,
                scale,
                memory_bytes: 0,
                blocked_count: 0,
                sleeping: false,
                crashed: false,
                navigation_seq: 0,
                security: WorkerSecurityStatus {
                    is_app_container: false,
                    is_low_integrity: false,
                    acg_enforced: false,
                    in_job: false,
                    child_process_restricted: false,
                    strict_handle_checks: false,
                    win32k_disabled: false,
                    integrity_rid: 0,
                    app_container_sid: String::new(),
                },
            }),
            latest_frame: Mutex::new(None),
            cdp_observer: Mutex::new(None),
            intercept_hub: FetchInterceptHub::new(),
        });

        let profile_clone = Arc::clone(profile);
        let shared_worker = Arc::clone(&shared);
        let thread_name = format!("feather-tab-{tab_id}");
        let worker = thread::Builder::new()
            .name(thread_name)
            .spawn(move || {
                let session = profile_clone.new_tab_session();
                let mut sandboxed =
                    match SandboxedTab::spawn(profile_clone.worker_exe(), config, session) {
                        Ok(tab) => tab,
                        Err(err) => {
                            let _ = ready_tx.send(Err(err));
                            return;
                        }
                    };
                sandboxed.set_observer(Some(Arc::new(TabBrokerObserverBridge {
                    tab_id,
                    primary: Arc::clone(&observer),
                    shared: Arc::clone(&shared_worker),
                })));
                sandboxed.set_intercept_hub(Arc::clone(&shared_worker.intercept_hub));
                let pid = sandboxed.child_pid();
                let security = sandboxed.security_status().clone();
                shared_worker.pid.store(pid, Ordering::Release);
                {
                    let mut snap = shared_worker
                        .snapshot
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    snap.security = security.clone();
                    snap.memory_bytes = sandboxed.memory_usage_bytes().unwrap_or(0);
                }
                let _ = ready_tx.send(Ok((pid, security)));
                run_tab_actor(
                    tab_id,
                    sandboxed,
                    rx,
                    shared_worker,
                    profile_clone,
                    observer,
                    max_width,
                    max_height,
                );
            })
            .map_err(|_| BrokerError::InvalidArgument("failed to spawn tab broker thread"))?;

        match ready_rx.recv() {
            Ok(Ok((_pid, _sec))) => {
                let tx_shutdown = tx.clone();
                Ok(Self {
                    handle: FeatherTabHandle { tx, shared },
                    tx_shutdown: Some(tx_shutdown),
                    worker: Some(worker),
                })
            }
            Ok(Err(err)) => {
                let _ = worker.join();
                Err(err)
            }
            Err(_) => {
                let _ = worker.join();
                Err(BrokerError::WorkerCrashed)
            }
        }
    }

    pub fn handle(&self) -> FeatherTabHandle {
        self.handle.clone()
    }

    pub fn pid(&self) -> u32 {
        self.handle.pid()
    }

    pub fn snapshot(&self) -> FeatherTabSnapshot {
        self.handle.snapshot()
    }

    pub fn latest_frame(&self) -> Option<Arc<FramePixels>> {
        self.handle.latest_frame()
    }

    pub fn blocked_count(&self) -> u32 {
        self.handle.blocked_count()
    }

    pub fn is_sleeping(&self) -> bool {
        self.handle.is_sleeping()
    }

    pub fn mark_sleeping(&self) {
        self.handle.set_sleeping(true);
    }

    /// Compacts memory when this tab leaves the foreground, dropping both the
    /// broker-side RGBA framebuffer cache and worker private commit while
    /// preserving the rendered page & shared frame slot.
    pub fn on_background(&self) {
        self.handle.set_backgrounded(true);
        self.handle.clear_cached_frame();
        self.handle.compact_memory();
    }

    /// Marks this tab active again when brought back to the foreground and
    /// repopulates the broker-side RGBA cache from [`SharedFrameSlot`] if it
    /// was trimmed while backgrounded.
    pub fn wake(&self) {
        self.handle.set_sleeping(false);
        self.handle.set_backgrounded(false);
        if self.handle.latest_frame().is_none() {
            let _ = self.handle.restore_cached_frame_sync();
        }
    }

    pub fn navigate(&self, url: impl Into<String>, width: u32, height: u32, scale: f32) {
        self.handle.navigate(url, width, height, scale);
    }

    pub fn reload(&self) {
        self.handle.reload();
    }

    pub fn go_back(&self) {
        self.handle.go_back();
    }

    pub fn go_forward(&self) {
        self.handle.go_forward();
    }

    pub fn resize(&self, width: u32, height: u32, scale: f32) {
        self.handle.resize(width, height, scale);
    }

    pub fn pointer(&self, kind: PointerKind, x: f32, y: f32, button: u16, modifiers: Modifiers) {
        self.handle.pointer(kind, x, y, button, modifiers);
    }

    pub fn wheel(&self, x: f32, y: f32, delta_x: f32, delta_y: f32, modifiers: Modifiers) {
        self.handle.wheel(x, y, delta_x, delta_y, modifiers);
    }

    pub fn key(
        &self,
        down: bool,
        key: Option<String>,
        code: Option<String>,
        vk: u32,
        modifiers: Modifiers,
        repeat: bool,
    ) {
        self.handle.key(down, key, code, vk, modifiers, repeat);
    }

    pub fn text_input(&self, text: impl Into<String>) {
        self.handle.text_input(text);
    }

    pub fn tick(&self) {
        self.handle.tick();
    }

    fn shutdown_inner(&mut self) {
        self.handle.shared.intercept_hub.disable();
        if let Some(tx) = self.tx_shutdown.take() {
            let _ = tx.send(TabCmd::Shutdown);
        }
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
        self.handle.shared.pid.store(0, Ordering::Release);
    }
}

impl Drop for FeatherTab {
    fn drop(&mut self) {
        self.shutdown_inner();
    }
}

fn sanitize_scale(scale: f32) -> f32 {
    if scale.is_finite() {
        scale.clamp(0.25, 8.0)
    } else {
        1.0
    }
}

/// Clamps CSS viewport `(width, height)` at `scale` so the rendered device
/// bitmap fits strictly inside the tab's pre-allocated [`SharedFrameSlot`].
fn clamp_viewport_to_slot(
    width: u32,
    height: u32,
    scale: f32,
    max_width: u32,
    max_height: u32,
) -> (u32, u32, f32) {
    let scale = sanitize_scale(scale);
    let mut w = width.clamp(1, ((max_width as f32 / scale).floor() as u32).max(1));
    let mut h = height.clamp(1, ((max_height as f32 / scale).floor() as u32).max(1));
    while w > 1 && ((w as f32 * scale).ceil() as u32) > max_width {
        w -= 1;
    }
    while h > 1 && ((h as f32 * scale).ceil() as u32) > max_height {
        h -= 1;
    }
    (w, h, scale)
}

fn wakeup_deadline(ms: Option<u64>) -> Option<Instant> {
    ms.map(|m| Instant::now() + Duration::from_millis(m))
}

#[allow(clippy::too_many_arguments)]
fn run_tab_actor(
    tab_id: u32,
    mut sandboxed: SandboxedTab,
    rx: mpsc::Receiver<TabCmd>,
    shared: Arc<SharedTabState>,
    profile: Arc<FeatherProfile>,
    observer: Arc<dyn FeatherTabObserver>,
    max_width: u32,
    max_height: u32,
) {
    let mut queue: VecDeque<TabCmd> = VecDeque::new();
    let mut last_generation: u64 = 0;
    let mut next_wakeup: Option<Instant> = None;

    loop {
        if queue.is_empty() {
            if !shared.backgrounded.load(Ordering::Acquire)
                && let Some(deadline) = next_wakeup
            {
                let wait = deadline.saturating_duration_since(Instant::now());
                if wait.is_zero() {
                    queue.push_back(TabCmd::ScriptTick);
                } else {
                    match rx.recv_timeout(wait) {
                        Ok(cmd) => queue.push_back(cmd),
                        Err(mpsc::RecvTimeoutError::Timeout) => {
                            queue.push_back(TabCmd::ScriptTick);
                        }
                        Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    }
                }
            } else {
                match rx.recv() {
                    Ok(cmd) => queue.push_back(cmd),
                    Err(_) => break,
                }
            }
        }
        while let Ok(more) = rx.try_recv() {
            // Coalesce bursty fire-and-forget mouse moves and animation ticks so
            // input latency stays crisp under heavy movement.
            match (&more, queue.back()) {
                (
                    TabCmd::Pointer {
                        kind: PointerKind::Move,
                        reply: None,
                        ..
                    },
                    Some(TabCmd::Pointer {
                        kind: PointerKind::Move,
                        reply: None,
                        ..
                    }),
                ) => {
                    queue.pop_back();
                    queue.push_back(more);
                }
                (TabCmd::Tick, Some(TabCmd::Tick))
                | (TabCmd::ScriptTick, Some(TabCmd::ScriptTick | TabCmd::Tick)) => {}
                (TabCmd::Tick, Some(TabCmd::ScriptTick)) => {
                    queue.pop_back();
                    queue.push_back(more);
                }
                (TabCmd::Resize { reply: None, .. }, Some(TabCmd::Resize { reply: None, .. })) => {
                    queue.pop_back();
                    queue.push_back(more);
                }
                _ => queue.push_back(more),
            }
        }

        let Some(cmd) = queue.pop_front() else {
            continue;
        };

        let block_before = profile.blocklist().blocked_count();
        let mut crashed = false;

        match cmd {
            TabCmd::Navigate {
                url,
                width,
                height,
                scale,
                reply,
            } => {
                observer.on_loading(tab_id, true);
                let (w, h, s) = clamp_viewport_to_slot(width, height, scale, max_width, max_height);
                {
                    let mut snap = shared
                        .snapshot
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    snap.blocked_count = 0;
                    snap.width = w;
                    snap.height = h;
                    snap.scale = s;
                }
                let res = sandboxed.navigate(&url, w, h, s);
                observer.on_loading(tab_id, false);
                crashed = handle_frame_result(
                    tab_id,
                    &sandboxed,
                    &shared,
                    &profile,
                    &observer,
                    &mut last_generation,
                    &mut next_wakeup,
                    block_before,
                    res,
                    reply,
                );
            }
            TabCmd::SetDocumentContent { html, reply } => {
                let res = sandboxed.set_document_content(&html);
                crashed = handle_frame_result(
                    tab_id,
                    &sandboxed,
                    &shared,
                    &profile,
                    &observer,
                    &mut last_generation,
                    &mut next_wakeup,
                    block_before,
                    res,
                    Some(reply),
                );
            }
            TabCmd::Reload { reply } => {
                observer.on_loading(tab_id, true);
                {
                    let mut snap = shared
                        .snapshot
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    snap.blocked_count = 0;
                }
                let res = sandboxed.reload();
                observer.on_loading(tab_id, false);
                crashed = handle_frame_result(
                    tab_id,
                    &sandboxed,
                    &shared,
                    &profile,
                    &observer,
                    &mut last_generation,
                    &mut next_wakeup,
                    block_before,
                    res,
                    reply,
                );
            }
            TabCmd::Back { reply } => {
                observer.on_loading(tab_id, true);
                let res = sandboxed.go_back();
                observer.on_loading(tab_id, false);
                crashed = handle_frame_result(
                    tab_id,
                    &sandboxed,
                    &shared,
                    &profile,
                    &observer,
                    &mut last_generation,
                    &mut next_wakeup,
                    block_before,
                    res,
                    reply,
                );
            }
            TabCmd::Forward { reply } => {
                observer.on_loading(tab_id, true);
                let res = sandboxed.go_forward();
                observer.on_loading(tab_id, false);
                crashed = handle_frame_result(
                    tab_id,
                    &sandboxed,
                    &shared,
                    &profile,
                    &observer,
                    &mut last_generation,
                    &mut next_wakeup,
                    block_before,
                    res,
                    reply,
                );
            }
            TabCmd::GetNavigationHistory { reply } => {
                let res = sandboxed.navigation_history();
                if matches!(res, Err(BrokerError::WorkerCrashed)) {
                    crashed = true;
                }
                let _ = reply.send(res);
            }
            TabCmd::NavigateToHistoryEntry { entry_id, reply } => {
                observer.on_loading(tab_id, true);
                let res = sandboxed.navigate_to_history_entry(entry_id);
                observer.on_loading(tab_id, false);
                crashed = handle_frame_result(
                    tab_id,
                    &sandboxed,
                    &shared,
                    &profile,
                    &observer,
                    &mut last_generation,
                    &mut next_wakeup,
                    block_before,
                    res,
                    Some(reply),
                );
            }
            TabCmd::Resize {
                width,
                height,
                scale,
                reply,
            } => {
                let (w, h, s) = clamp_viewport_to_slot(width, height, scale, max_width, max_height);
                {
                    let mut snap = shared
                        .snapshot
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    snap.width = w;
                    snap.height = h;
                    snap.scale = s;
                }
                let res = sandboxed.resize(w, h, s);
                crashed = handle_frame_result(
                    tab_id,
                    &sandboxed,
                    &shared,
                    &profile,
                    &observer,
                    &mut last_generation,
                    &mut next_wakeup,
                    block_before,
                    res,
                    reply,
                );
            }
            TabCmd::Pointer {
                kind,
                x,
                y,
                button,
                modifiers,
                reply,
            } => {
                let res = sandboxed.pointer(kind, x, y, button, modifiers);
                crashed = handle_frame_result(
                    tab_id,
                    &sandboxed,
                    &shared,
                    &profile,
                    &observer,
                    &mut last_generation,
                    &mut next_wakeup,
                    block_before,
                    res,
                    reply,
                );
            }
            TabCmd::Wheel {
                x,
                y,
                delta_x,
                delta_y,
                modifiers,
                reply,
            } => {
                let res = sandboxed.wheel(x, y, delta_x, delta_y, modifiers);
                crashed = handle_frame_result(
                    tab_id,
                    &sandboxed,
                    &shared,
                    &profile,
                    &observer,
                    &mut last_generation,
                    &mut next_wakeup,
                    block_before,
                    res,
                    reply,
                );
            }
            TabCmd::Key {
                down,
                key,
                code,
                vk,
                modifiers,
                repeat,
                reply,
            } => {
                let res =
                    sandboxed.key(down, key.as_deref(), code.as_deref(), vk, modifiers, repeat);
                crashed = handle_frame_result(
                    tab_id,
                    &sandboxed,
                    &shared,
                    &profile,
                    &observer,
                    &mut last_generation,
                    &mut next_wakeup,
                    block_before,
                    res,
                    reply,
                );
            }
            TabCmd::TextInput { text, reply } => {
                let res = sandboxed.text_input(&text);
                crashed = handle_frame_result(
                    tab_id,
                    &sandboxed,
                    &shared,
                    &profile,
                    &observer,
                    &mut last_generation,
                    &mut next_wakeup,
                    block_before,
                    res,
                    reply,
                );
            }
            TabCmd::EvaluateJs { expression, reply } => {
                match sandboxed.evaluate_js_with_meta(&expression) {
                    Ok((eval, meta_opt)) => {
                        apply_optional_eval_meta(
                            tab_id,
                            &sandboxed,
                            &shared,
                            &profile,
                            &observer,
                            &mut last_generation,
                            &mut next_wakeup,
                            block_before,
                            meta_opt,
                        );
                        let _ = reply.send(Ok(eval));
                    }
                    Err(err) => {
                        if err == BrokerError::WorkerCrashed {
                            crashed = true;
                        }
                        let _ = reply.send(Err(err));
                    }
                }
            }
            TabCmd::EvaluateCdp {
                expression,
                options,
                reply,
            } => match sandboxed.evaluate_cdp_with_meta(&expression, options) {
                Ok((eval, meta_opt)) => {
                    apply_optional_eval_meta(
                        tab_id,
                        &sandboxed,
                        &shared,
                        &profile,
                        &observer,
                        &mut last_generation,
                        &mut next_wakeup,
                        block_before,
                        meta_opt,
                    );
                    let _ = reply.send(Ok(eval));
                }
                Err(err) => {
                    if err == BrokerError::WorkerCrashed {
                        crashed = true;
                    }
                    let _ = reply.send(Err(err));
                }
            },
            TabCmd::CallFunctionOn {
                function_declaration,
                object_id,
                arguments,
                options,
                reply,
            } => match sandboxed.call_function_on_with_meta(
                &function_declaration,
                object_id,
                arguments,
                options,
            ) {
                Ok((eval, meta_opt)) => {
                    apply_optional_eval_meta(
                        tab_id,
                        &sandboxed,
                        &shared,
                        &profile,
                        &observer,
                        &mut last_generation,
                        &mut next_wakeup,
                        block_before,
                        meta_opt,
                    );
                    let _ = reply.send(Ok(eval));
                }
                Err(err) => {
                    if err == BrokerError::WorkerCrashed {
                        crashed = true;
                    }
                    let _ = reply.send(Err(err));
                }
            },
            TabCmd::ReleaseObject { object_id, reply } => {
                let res = sandboxed.release_object(&object_id);
                if matches!(res, Err(BrokerError::WorkerCrashed)) {
                    crashed = true;
                }
                let _ = reply.send(res);
            }
            TabCmd::ReleaseObjectGroup {
                object_group,
                reply,
            } => {
                let res = sandboxed.release_object_group(&object_group);
                if matches!(res, Err(BrokerError::WorkerCrashed)) {
                    crashed = true;
                }
                let _ = reply.send(res);
            }
            TabCmd::CompactMemory { reply } => {
                // Drop any broker-side RGBA pixel duplicate immediately so
                // background/compacted tabs hold zero cached pixel bytes in
                // `feather.exe` (SharedFrameSlot still keeps the last frame).
                clear_cached_frame(&shared);
                last_generation = 0;
                next_wakeup = None;
                let res = sandboxed.compact_memory();
                match &res {
                    Ok(compact) => {
                        let mut snap = shared
                            .snapshot
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        snap.memory_bytes = compact.after_bytes;
                    }
                    Err(BrokerError::WorkerCrashed) => {
                        crashed = true;
                    }
                    Err(_) => {}
                }
                if let Some(tx) = reply {
                    let _ = tx.send(res);
                }
            }
            TabCmd::GetConsoleMessages { clear, reply } => {
                let res = sandboxed.console_messages(clear);
                if matches!(res, Err(BrokerError::WorkerCrashed)) {
                    crashed = true;
                }
                let _ = reply.send(res);
            }
            TabCmd::GetDialogs { clear, reply } => {
                let res = sandboxed.dialogs(clear);
                if matches!(res, Err(BrokerError::WorkerCrashed)) {
                    crashed = true;
                }
                let _ = reply.send(res);
            }
            TabCmd::SetDialogPolicy {
                accept,
                prompt_text,
                reply,
            } => {
                let res = sandboxed.set_dialog_policy(accept, prompt_text);
                if matches!(res, Err(BrokerError::WorkerCrashed)) {
                    crashed = true;
                }
                let _ = reply.send(res);
            }
            TabCmd::GetNetworkRequests { clear, reply } => {
                let _ = reply.send(sandboxed.network_requests(clear));
            }
            TabCmd::GetNetworkRequest { id, reply } => {
                let _ = reply.send(sandboxed.network_request_by_id(id));
            }
            TabCmd::GetResponseBody { id, reply } => {
                let _ = reply.send(sandboxed.network_response_body(id));
            }
            TabCmd::SetExtraHeaders { headers, reply } => {
                sandboxed.set_extra_headers(headers);
                let _ = reply.send(());
            }
            TabCmd::SetCacheDisabled { disabled, reply } => {
                sandboxed.set_cache_disabled(disabled);
                let _ = reply.send(());
            }
            TabCmd::SyncCookies { reply } => {
                let current_url = shared
                    .snapshot
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .url
                    .clone();
                let res = sandboxed.sync_cookies(&current_url);
                if matches!(res, Err(BrokerError::WorkerCrashed)) {
                    crashed = true;
                }
                let _ = reply.send(res);
            }
            TabCmd::SetUserAgentOverride {
                user_agent,
                accept_language,
                platform,
                reply,
            } => {
                let res = sandboxed.set_user_agent_override(user_agent, accept_language, platform);
                if matches!(res, Err(BrokerError::WorkerCrashed)) {
                    crashed = true;
                }
                let _ = reply.send(res);
            }
            TabCmd::SetEmulatedMedia {
                media,
                features,
                reply,
            } => {
                let res = sandboxed.set_emulated_media(media, features);
                crashed = handle_frame_result(
                    tab_id,
                    &sandboxed,
                    &shared,
                    &profile,
                    &observer,
                    &mut last_generation,
                    &mut next_wakeup,
                    block_before,
                    res,
                    Some(reply),
                );
            }
            TabCmd::SetScriptExecutionDisabled { disabled, reply } => {
                let res = sandboxed.set_script_execution_disabled(disabled);
                crashed = handle_frame_result(
                    tab_id,
                    &sandboxed,
                    &shared,
                    &profile,
                    &observer,
                    &mut last_generation,
                    &mut next_wakeup,
                    block_before,
                    res,
                    Some(reply),
                );
            }
            TabCmd::SetTimezoneOverride { timezone_id, reply } => {
                let res = sandboxed.set_timezone_override(timezone_id);
                if matches!(res, Err(BrokerError::WorkerCrashed)) {
                    crashed = true;
                }
                let _ = reply.send(res);
            }
            TabCmd::SetLocaleOverride { locale, reply } => {
                let res = sandboxed.set_locale_override(locale);
                if matches!(res, Err(BrokerError::WorkerCrashed)) {
                    crashed = true;
                }
                let _ = reply.send(res);
            }
            TabCmd::SetGeolocationOverride { geo, reply } => {
                let res = sandboxed.set_geolocation_override(geo);
                if matches!(res, Err(BrokerError::WorkerCrashed)) {
                    crashed = true;
                }
                let _ = reply.send(res);
            }
            TabCmd::Tick => {
                let res = sandboxed.tick();
                crashed = handle_frame_result(
                    tab_id,
                    &sandboxed,
                    &shared,
                    &profile,
                    &observer,
                    &mut last_generation,
                    &mut next_wakeup,
                    block_before,
                    res,
                    None,
                );
            }
            TabCmd::ScriptTick => {
                let res = sandboxed.script_tick();
                crashed = handle_frame_result(
                    tab_id,
                    &sandboxed,
                    &shared,
                    &profile,
                    &observer,
                    &mut last_generation,
                    &mut next_wakeup,
                    block_before,
                    res,
                    None,
                );
            }
            TabCmd::CapturePng { reply } => {
                let encoded = match sandboxed.read_frame() {
                    Ok((hdr, rgba)) => feather_canvas::encode_png(hdr.width, hdr.height, rgba)
                        .map_err(|err| format!("PNG encoding failed: {err}")),
                    Err(err) => {
                        let cached = shared
                            .latest_frame
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .clone();
                        match cached {
                            Some(frame) => {
                                feather_canvas::encode_png(frame.width, frame.height, &frame.rgba)
                                    .map_err(|enc| format!("PNG encoding failed: {enc}"))
                            }
                            None => Err(format!("no rendered frame available: {err}")),
                        }
                    }
                };
                let _ = reply.send(encoded);
            }
            TabCmd::PrintToPdf { options, reply } => {
                let res = sandboxed.print_to_pdf(options);
                if matches!(res, Err(BrokerError::WorkerCrashed)) {
                    crashed = true;
                }
                let _ = reply.send(res);
            }
            TabCmd::ReadFrame { reply } => {
                let frame = match sandboxed.read_frame() {
                    Ok((hdr, rgba)) => Ok(FramePixels {
                        generation: hdr.generation,
                        width: hdr.width,
                        height: hdr.height,
                        rgba: rgba.to_vec(),
                    }),
                    Err(err) => Err(format!("read_frame failed: {err}")),
                };
                let _ = reply.send(frame);
            }
            TabCmd::RestoreCachedFrame { reply } => {
                let restored = if shared.backgrounded.load(Ordering::Acquire) {
                    false
                } else if let Ok((hdr, rgba)) = sandboxed.read_frame() {
                    last_generation = hdr.generation;
                    store_latest_frame(&shared, hdr.generation, hdr.width, hdr.height, rgba);
                    true
                } else {
                    false
                };
                let _ = reply.send(restored);
            }
            TabCmd::Shutdown => break,
        }

        if crashed {
            shared.pid.store(0, Ordering::Release);
            clear_cached_frame(&shared);
            {
                let mut snap = shared
                    .snapshot
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                snap.crashed = true;
            }
            observer.on_crashed(tab_id);
            break;
        }
    }

    shared.pid.store(0, Ordering::Release);
    clear_cached_frame(&shared);
    sandboxed.shutdown();
}

#[allow(clippy::too_many_arguments)]
fn apply_optional_eval_meta(
    tab_id: u32,
    sandboxed: &SandboxedTab,
    shared: &Arc<SharedTabState>,
    profile: &Arc<FeatherProfile>,
    observer: &Arc<dyn FeatherTabObserver>,
    last_generation: &mut u64,
    next_wakeup: &mut Option<Instant>,
    block_before: u64,
    meta_opt: Option<TabFrameMeta>,
) {
    let blocked_delta = profile
        .blocklist()
        .blocked_count()
        .saturating_sub(block_before);
    if let Some(meta) = meta_opt {
        *next_wakeup = wakeup_deadline(meta.next_wakeup_ms);
        let frame_changed = meta.generation != *last_generation;
        if frame_changed
            && let Ok((hdr, rgba)) = sandboxed.read_frame()
        {
            *last_generation = hdr.generation;
            store_latest_frame(shared, hdr.generation, hdr.width, hdr.height, rgba);
        }
        let info_changed = {
            let mut snap = shared
                .snapshot
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let changed = snap.url != meta.url
                || snap.title != meta.title
                || snap.navigation_seq != meta.navigation_seq;
            snap.url = meta.url.clone();
            snap.title = meta.title.clone();
            snap.can_back = meta.can_go_back;
            snap.can_forward = meta.can_go_forward;
            snap.cursor = meta.cursor;
            snap.memory_bytes = meta.memory_bytes;
            snap.navigation_seq = meta.navigation_seq;
            if blocked_delta > 0 {
                snap.blocked_count = snap.blocked_count.saturating_add(blocked_delta as u32);
            }
            changed
        };
        if frame_changed || info_changed {
            observer.on_frame(tab_id, &meta);
        }
    } else if blocked_delta > 0 {
        let mut snap = shared
            .snapshot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        snap.blocked_count = snap.blocked_count.saturating_add(blocked_delta as u32);
    }
}

#[allow(clippy::too_many_arguments)]
fn handle_frame_result(
    tab_id: u32,
    sandboxed: &SandboxedTab,
    shared: &Arc<SharedTabState>,
    profile: &Arc<FeatherProfile>,
    observer: &Arc<dyn FeatherTabObserver>,
    last_generation: &mut u64,
    next_wakeup: &mut Option<Instant>,
    block_before: u64,
    res: Result<TabFrameMeta, BrokerError>,
    reply: Option<mpsc::SyncSender<Result<TabFrameMeta, BrokerError>>>,
) -> bool {
    let blocked_delta = profile
        .blocklist()
        .blocked_count()
        .saturating_sub(block_before);

    match res {
        Ok(meta) => {
            *next_wakeup = wakeup_deadline(meta.next_wakeup_ms);
            if meta.generation != *last_generation
                && let Ok((hdr, rgba)) = sandboxed.read_frame()
            {
                *last_generation = hdr.generation;
                store_latest_frame(shared, hdr.generation, hdr.width, hdr.height, rgba);
            }
            {
                let mut snap = shared
                    .snapshot
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                snap.url = meta.url.clone();
                snap.title = meta.title.clone();
                snap.can_back = meta.can_go_back;
                snap.can_forward = meta.can_go_forward;
                snap.cursor = meta.cursor;
                snap.memory_bytes = meta.memory_bytes;
                snap.navigation_seq = meta.navigation_seq;
                if blocked_delta > 0 {
                    snap.blocked_count = snap.blocked_count.saturating_add(blocked_delta as u32);
                }
            }
            observer.on_frame(tab_id, &meta);
            if let Some(tx) = reply {
                let _ = tx.send(Ok(meta));
            }
            false
        }
        Err(err) => {
            let crashed = err == BrokerError::WorkerCrashed;
            if crashed {
                *next_wakeup = None;
            }
            if let Some(tx) = reply {
                let _ = tx.send(Err(err));
            }
            crashed
        }
    }
}

fn clear_cached_frame(shared: &SharedTabState) {
    let dropped = {
        let mut guard = shared
            .latest_frame
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.take()
    };
    if let Some(arc) = dropped
        && let Ok(mut frame) = Arc::try_unwrap(arc)
    {
        frame.rgba.clear();
        frame.rgba.shrink_to_fit();
    }
}

fn store_latest_frame(
    shared: &Arc<SharedTabState>,
    generation: u64,
    width: u32,
    height: u32,
    rgba: &[u8],
) {
    if shared.backgrounded.load(Ordering::Acquire) {
        return;
    }
    let mut pixels = Vec::new();
    if pixels.try_reserve_exact(rgba.len()).is_err() {
        return;
    }
    pixels.extend_from_slice(rgba);
    let frame = Arc::new(FramePixels {
        generation,
        width,
        height,
        rgba: pixels,
    });
    let mut guard = shared
        .latest_frame
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    *guard = Some(frame);
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::atomic::AtomicUsize;

    use super::*;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(prefix: &str) -> Self {
            static SEQ: AtomicUsize = AtomicUsize::new(0);
            let id = SEQ.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "feather-shell-{prefix}-{}-{id}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).expect("create temp dir");
            Self(path)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn worker_exe_discovery_respects_priority_order() {
        let tmp = TempDir::new("worker-order");
        let bin_dir = tmp.0.join("bin");
        let env_dir = tmp.0.join("env");
        let repo = tmp.0.join("repo");
        std::fs::create_dir_all(&bin_dir).expect("bin dir");
        std::fs::create_dir_all(&env_dir).expect("env dir");

        let current_exe = bin_dir.join("feather.exe");
        let sibling = bin_dir.join("feather-viewer.exe");
        let env_exe = env_dir.join("custom-worker.exe");
        let viewer_rel = repo.join("engine/target/viewer/release/feather-viewer.exe");
        let viewer_dbg = repo.join("engine/target/viewer/debug/feather-viewer.exe");
        let root_rel = repo.join("engine/target/release/feather-viewer.exe");
        let root_dbg = repo.join("engine/target/debug/feather-viewer.exe");

        for file in [&viewer_rel, &viewer_dbg, &root_rel, &root_dbg] {
            std::fs::create_dir_all(file.parent().expect("parent")).expect("mkdir");
            std::fs::write(file, b"stub").expect("write stub");
        }
        std::fs::write(&env_exe, b"env").expect("write env");
        std::fs::write(&sibling, b"sibling").expect("write sibling");

        // 1. Sibling next to current_exe beats everything else.
        let found = discover_worker_exe_from(
            None,
            Some(&current_exe),
            Some(&env_exe),
            std::slice::from_ref(&repo),
        );
        assert_eq!(found, Some(sibling.clone()));

        // 2. FEATHER_WORKER_EXE beats engine/target/* when sibling is absent.
        std::fs::remove_file(&sibling).expect("rm sibling");
        let found = discover_worker_exe_from(
            None,
            Some(&current_exe),
            Some(&env_exe),
            std::slice::from_ref(&repo),
        );
        assert_eq!(found, Some(env_exe.clone()));

        // 3. engine/target/viewer/release beats debug and root release/debug.
        let found =
            discover_worker_exe_from(None, Some(&current_exe), None, std::slice::from_ref(&repo));
        assert_eq!(found, Some(viewer_rel.clone()));

        // 4. engine/target/viewer/debug next.
        std::fs::remove_file(&viewer_rel).expect("rm viewer_rel");
        let found =
            discover_worker_exe_from(None, Some(&current_exe), None, std::slice::from_ref(&repo));
        assert_eq!(found, Some(viewer_dbg.clone()));

        // 5. engine/target/release next.
        std::fs::remove_file(&viewer_dbg).expect("rm viewer_dbg");
        let found =
            discover_worker_exe_from(None, Some(&current_exe), None, std::slice::from_ref(&repo));
        assert_eq!(found, Some(root_rel.clone()));

        // 6. engine/target/debug last.
        std::fs::remove_file(&root_rel).expect("rm root_rel");
        let found =
            discover_worker_exe_from(None, Some(&current_exe), None, std::slice::from_ref(&repo));
        assert_eq!(found, Some(root_dbg));
    }

    #[test]
    fn feather_tab_e2e_sandbox_script_shadow_dom_blocker_compact_and_crash_isolation() {
        let worker_exe = discover_worker_exe(None).expect("locate built feather-viewer.exe");

        // Tiny loopback HTTP server serving an HTML page with:
        // - inline <script>,
        // - Declarative Shadow DOM,
        // - a known solid-color block so we can verify zero-copy pixels,
        // - a subresource referencing a blocked tracker domain (`doubleclick.net`).
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind test HTTP server");
        let addr = listener.local_addr().expect("local addr");
        let stop = Arc::new(AtomicBool::new(false));
        let stop_srv = Arc::clone(&stop);
        let server_thread = thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                if stop_srv.load(Ordering::Acquire) {
                    break;
                }
                let mut stream = stream;
                let mut buf = [0u8; 2048];
                let _ = stream.read(&mut buf);
                let html = r#"<!doctype html>
<html>
<head>
<meta charset="utf-8">
<title>Shell E2E</title>
<style>
  html, body { margin: 0; padding: 0; background: #103060; }
  #box { width: 120px; height: 60px; background: #00aa44; }
</style>
</head>
<body>
  <div id="box"></div>
  <div id="host"><template shadowrootmode="open"><span id="sd">shadow-ok</span></template></div>
  <img src="https://stats.g.doubleclick.net/pixel.png" width="2" height="2">
  <script>
    window.__shellVal = 20 + 22;
    document.title = 'Shell E2E Scripted';
  </script>
</body>
</html>"#;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nCache-Control: no-store\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    html.len(),
                    html
                );
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.flush();
            }
        });

        let profile_tmp = TempDir::new("feather-tab-e2e");
        let profile = FeatherProfile::open(
            profile_tmp.0.clone(),
            worker_exe,
            true,
            crate::BUILTIN_BLOCKLIST,
            None,
        )
        .expect("open FeatherProfile");
        assert!(profile.blocklist().len() >= 150);

        struct CrashTracker(Arc<AtomicBool>);
        impl FeatherTabObserver for CrashTracker {
            fn on_crashed(&self, _tab_id: u32) {
                self.0.store(true, Ordering::Release);
            }
        }
        let crashed_flag = Arc::new(AtomicBool::new(false));
        let tab = FeatherTab::spawn(
            1,
            &profile,
            (320, 240, 1.0),
            Arc::new(CrashTracker(Arc::clone(&crashed_flag))),
        )
        .expect("spawn sandboxed FeatherTab");

        let pid = tab.pid();
        assert!(pid > 0, "worker must report non-zero PID");

        let snap0 = tab.snapshot();
        assert!(snap0.security.is_app_container, "must run in AppContainer");
        assert!(snap0.security.is_low_integrity, "must run at Low IL");
        assert!(snap0.security.acg_enforced, "must enforce Kernel ACG");
        assert!(snap0.security.in_job, "must run inside Job Object");

        let url = format!("http://{addr}/");
        let meta = tab
            .handle()
            .navigate_sync(&url, 320, 240, 1.0)
            .expect("navigate to local page");
        assert_eq!(meta.title, "Shell E2E Scripted");
        assert_eq!(meta.width, 320);
        assert_eq!(meta.height, 240);

        // Verify zero-copy rendered pixels (#00aa44 green box at top-left, #103060 below).
        let frame = tab.latest_frame().expect("latest RGBA frame available");
        assert_eq!(frame.width, 320);
        assert_eq!(frame.height, 240);
        assert_eq!(frame.rgba.len(), 320 * 240 * 4);
        let px_box = |x: u32, y: u32| -> (u8, u8, u8, u8) {
            let i = ((y * frame.width + x) * 4) as usize;
            (
                frame.rgba[i],
                frame.rgba[i + 1],
                frame.rgba[i + 2],
                frame.rgba[i + 3],
            )
        };
        let (r, g, b, a) = px_box(20, 20);
        assert!(
            r < 25 && g > 140 && b < 90 && a == 255,
            "expected green #00aa44 at (20,20), got rgba=({r},{g},{b},{a})"
        );
        let (br, bg, bb, ba) = px_box(200, 150);
        assert!(
            br < 40 && bg < 75 && bb > 70 && ba == 255,
            "expected navy #103060 at (200,150), got rgba=({br},{bg},{bb},{ba})"
        );

        // Verify PNG screenshot encoding works directly from SharedFrameSlot.
        let png = tab.handle().capture_png_sync().expect("capture PNG");
        assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));

        // Verify tracker blocklist blocked `stats.g.doubleclick.net` and incremented counter!
        assert!(
            profile.blocklist().blocked_count() >= 1,
            "expected tracker blocklist to block stats.g.doubleclick.net"
        );
        assert!(
            tab.blocked_count() >= 1,
            "expected per-tab blocked counter to increment"
        );

        // Verify JS evaluation & Declarative Shadow DOM inside sandboxed worker.
        let js_val = tab
            .handle()
            .evaluate_js_sync("window.__shellVal")
            .expect("evaluate_js");
        assert!(js_val.ok);
        assert_eq!(js_val.value_json, "42");

        let sd_val = tab
            .handle()
            .evaluate_js_sync(
                "document.getElementById('host').shadowRoot.getElementById('sd').textContent",
            )
            .expect("evaluate shadow DOM");
        assert!(sd_val.ok);
        assert_eq!(sd_val.value_json, "\"shadow-ok\"");

        // Verify CompactMemory trims the broker-side RGBA copy while preserving
        // SharedFrameSlot screenshots, wake() restores the frame cache, and the
        // worker stays responsive.
        let compact = tab
            .handle()
            .compact_memory_sync()
            .expect("compact_memory_sync");
        assert!(compact.before_bytes > 0);
        assert!(compact.after_bytes > 0);
        assert!(
            tab.latest_frame().is_none(),
            "compact_memory must clear cached broker-side RGBA framebuffer copy"
        );
        let png_after_compact = tab
            .handle()
            .capture_png_sync()
            .expect("capture PNG from SharedFrameSlot after compaction");
        assert!(png_after_compact.starts_with(b"\x89PNG\r\n\x1a\n"));
        tab.wake();
        let restored_frame = tab
            .latest_frame()
            .expect("wake() must restore latest_frame directly from SharedFrameSlot");
        assert_eq!(restored_frame.width, 320);
        assert_eq!(restored_frame.height, 240);
        let post = tab
            .handle()
            .evaluate_js_sync("1 + 2")
            .expect("post-compact eval");
        assert!(post.ok);
        assert_eq!(post.value_json, "3");

        // Verify crash isolation: externally terminate the sandboxed worker PID and
        // confirm FeatherTab reports WorkerCrashed & notifies observer cleanly.
        let kill_ok = std::process::Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/F"])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .expect("taskkill")
            .success();
        assert!(kill_ok, "taskkill should terminate worker PID {pid}");

        let err = tab
            .handle()
            .evaluate_js_sync("1 + 1")
            .expect_err("command after crash must fail");
        assert_eq!(err, BrokerError::WorkerCrashed);
        assert!(
            crashed_flag.load(Ordering::Acquire),
            "observer must receive crash notification"
        );

        drop(tab);
        profile.save();
        assert!(profile_tmp.0.join("cookies.bin").is_file());

        stop.store(true, Ordering::Release);
        let _ = std::net::TcpStream::connect(addr);
        let _ = server_thread.join();
    }
}
