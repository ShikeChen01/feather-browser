//! Multi-threaded loopback TCP server for Chrome DevTools Protocol (CDP)
//! HTTP discovery and RFC 6455 WebSocket JSON-RPC multiplexing.

use std::collections::{HashMap, HashSet};
use std::io::{self, BufReader, Read, Write};
use std::net::{Ipv4Addr, Shutdown, SocketAddr, SocketAddrV4, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use crate::http::{
    HttpAction, HttpReadError, HttpResponse, HttpSideEffect, read_http_request,
    route_request_with_side_effects,
};
use crate::json::JsonValue;
use crate::protocol::{
    CdpBackend, CdpError, TargetInfo, encode_upper_hex, format_event, format_response_err,
    format_response_ok, parse_request, random_session_id,
};
use crate::ws::{
    DEFAULT_MAX_FRAME_BYTES, DEFAULT_MAX_MESSAGE_BYTES, WsError, WsMessage,
    format_handshake_response, read_message, write_close_frame, write_pong_frame,
    write_text_frame,
};

const SOCKET_READ_POLL_TIMEOUT: Duration = Duration::from_millis(50);
const SOCKET_WRITE_TIMEOUT: Duration = Duration::from_secs(5);
const DEFAULT_MAX_CONNECTIONS: usize = 64;

/// Configuration for [`CdpServer`].
#[derive(Debug, Clone)]
pub struct CdpServerConfig {
    /// Loopback port on `127.0.0.1` (`0` asks the OS for an ephemeral port).
    pub port: u16,
    /// Optional fixed browser UUID/token in `/devtools/browser/<browser_id>`.
    pub browser_id: Option<String>,
    /// Maximum concurrent HTTP/WebSocket connections (default: 64).
    pub max_connections: usize,
    /// Maximum payload size of a single WebSocket frame (default: 16 MiB).
    pub max_frame_bytes: usize,
    /// Maximum payload size of a reassembled WebSocket message (default: 16 MiB).
    pub max_message_bytes: usize,
    /// Origins whose requests are accepted, like Chrome's
    /// `--remote-allow-origins` (e.g. `"http://localhost:3000"`, or `"*"` for
    /// all). Requests without an `Origin` header are always accepted; any
    /// other `Origin` is refused with 403. Default: empty, so no web page can
    /// reach the server.
    pub allowed_origins: Vec<String>,
}

impl Default for CdpServerConfig {
    fn default() -> Self {
        Self {
            port: 0,
            browser_id: None,
            max_connections: DEFAULT_MAX_CONNECTIONS,
            max_frame_bytes: DEFAULT_MAX_FRAME_BYTES,
            max_message_bytes: DEFAULT_MAX_MESSAGE_BYTES,
            allowed_origins: Vec::new(),
        }
    }
}

impl CdpServerConfig {
    /// Creates a configuration bound to `127.0.0.1:<port>` with default limits.
    pub fn with_port(port: u16) -> Self {
        Self {
            port,
            ..Self::default()
        }
    }
}

enum ConnectionKind {
    Browser {
        /// Flattened session table: `sessionId -> targetId`.
        sessions: HashMap<String, String>,
        /// Whether `Target.setDiscoverTargets` is currently enabled on this socket.
        discover_targets: bool,
        /// Exposed target IDs already reported via `Target.targetCreated` on
        /// this connection (and not yet reported via `Target.targetDestroyed`).
        known_targets: HashSet<String>,
        /// Whether `Target.setAutoAttach` is currently enabled on this socket.
        auto_attach: bool,
    },
    Page {
        target_id: String,
    },
}

type SharedWriter = Arc<Mutex<TcpStream>>;

struct RegisteredConnection {
    writer: SharedWriter,
    kind: ConnectionKind,
}

struct ConnectionRegistry {
    connections: Mutex<HashMap<u64, RegisteredConnection>>,
    active_streams: Mutex<HashMap<u64, TcpStream>>,
    next_session_seq: AtomicU64,
    session_fallback_prefix: String,
}

fn is_target_attached_locked(
    connections: &HashMap<u64, RegisteredConnection>,
    target_id: &str,
) -> bool {
    connections.values().any(|conn| match &conn.kind {
        ConnectionKind::Page { target_id: ptid } => ptid == target_id,
        ConnectionKind::Browser { sessions, .. } => sessions.values().any(|tid| tid == target_id),
    })
}

fn send_deliveries(deliveries: Vec<(SharedWriter, String)>) -> usize {
    let mut delivered = 0usize;
    for (writer, payload) in deliveries {
        if let Ok(mut stream) = writer.lock()
            && write_text_frame(&mut *stream, &payload).is_ok()
        {
            delivered += 1;
        }
    }
    delivered
}

fn write_single_event(writer: &SharedWriter, payload: &str) {
    if let Ok(mut stream) = writer.lock() {
        let _ = write_text_frame(&mut *stream, payload);
    }
}

fn emit_detached_events(writer: &SharedWriter, detached: &[(String, String)]) {
    for (sid, tid) in detached {
        let params = JsonValue::obj([
            ("sessionId", JsonValue::from(sid.as_str())),
            ("targetId", JsonValue::from(tid.as_str())),
        ]);
        let payload = format_event("Target.detachedFromTarget", &params, None);
        write_single_event(writer, &payload);
    }
}

impl ConnectionRegistry {
    fn new() -> io::Result<Self> {
        let mut prefix_bytes = [0u8; 8];
        feather_wincrypto::random_bytes(&mut prefix_bytes)?;
        Ok(Self {
            connections: Mutex::new(HashMap::new()),
            active_streams: Mutex::new(HashMap::new()),
            next_session_seq: AtomicU64::new(1),
            session_fallback_prefix: encode_upper_hex(&prefix_bytes),
        })
    }

    fn new_session_id_infallible(&self) -> String {
        match random_session_id() {
            Ok(id) => id,
            Err(_) => {
                let seq = self.next_session_seq.fetch_add(1, Ordering::Relaxed);
                format!("{}{seq:016X}", self.session_fallback_prefix)
            }
        }
    }

    fn register_stream(&self, conn_id: u64, stream: TcpStream) {
        if let Ok(mut guard) = self.active_streams.lock() {
            guard.insert(conn_id, stream);
        }
    }

    fn register_ws(&self, conn_id: u64, writer: SharedWriter, kind: ConnectionKind) {
        if let Ok(mut guard) = self.connections.lock() {
            guard.insert(conn_id, RegisteredConnection { writer, kind });
        }
    }

    fn unregister(&self, conn_id: u64) {
        if let Ok(mut guard) = self.connections.lock() {
            guard.remove(&conn_id);
        }
        if let Ok(mut guard) = self.active_streams.lock() {
            guard.remove(&conn_id);
        }
    }

    fn attach_session(
        &self,
        conn_id: u64,
        target_id: &str,
    ) -> Result<Option<(String, SharedWriter)>, CdpError> {
        let mut sid = random_session_id()?;
        let mut guard = self
            .connections
            .lock()
            .map_err(|_| CdpError::internal_error("connection registry lock poisoned"))?;
        let Some(conn) = guard.get_mut(&conn_id) else {
            return Ok(None);
        };
        let ConnectionKind::Browser { sessions, .. } = &mut conn.kind else {
            return Ok(None);
        };
        while sessions.contains_key(&sid) {
            sid = random_session_id()?;
        }
        sessions.insert(sid.clone(), target_id.to_owned());
        Ok(Some((sid, Arc::clone(&conn.writer))))
    }

    fn resolve_session(&self, conn_id: u64, session_id: &str) -> Option<String> {
        let guard = self.connections.lock().ok()?;
        let conn = guard.get(&conn_id)?;
        if let ConnectionKind::Browser { sessions, .. } = &conn.kind {
            sessions.get(session_id).cloned()
        } else {
            None
        }
    }

    fn detach_session(
        &self,
        conn_id: u64,
        session_id: Option<&str>,
        target_id: Option<&str>,
    ) -> Option<(SharedWriter, Vec<(String, String)>)> {
        let mut guard = self.connections.lock().ok()?;
        let conn = guard.get_mut(&conn_id)?;
        let ConnectionKind::Browser { sessions, .. } = &mut conn.kind else {
            return None;
        };
        let mut detached = Vec::new();
        if let Some(sid) = session_id {
            if let Some(tid) = sessions.remove(sid) {
                detached.push((sid.to_owned(), tid));
            }
        } else if let Some(tid) = target_id {
            let matching: Vec<String> = sessions
                .iter()
                .filter(|(_, v)| v.as_str() == tid)
                .map(|(k, _)| k.clone())
                .collect();
            for sid in matching {
                if let Some(removed_tid) = sessions.remove(&sid) {
                    detached.push((sid, removed_tid));
                }
            }
        }
        if detached.is_empty() {
            None
        } else {
            Some((Arc::clone(&conn.writer), detached))
        }
    }

    fn set_discover_targets(
        &self,
        conn_id: u64,
        discover: bool,
        exposed_targets: &[TargetInfo],
    ) -> Option<(SharedWriter, Vec<String>)> {
        let mut guard = self.connections.lock().ok()?;
        let attached_flags: Vec<bool> = if discover {
            exposed_targets
                .iter()
                .map(|t| is_target_attached_locked(&guard, &t.target_id))
                .collect()
        } else {
            Vec::new()
        };

        let conn = guard.get_mut(&conn_id)?;
        let ConnectionKind::Browser {
            discover_targets,
            known_targets,
            ..
        } = &mut conn.kind
        else {
            return None;
        };

        let was_discovering = *discover_targets;
        *discover_targets = discover;
        if !discover {
            known_targets.clear();
            return Some((Arc::clone(&conn.writer), Vec::new()));
        }
        if was_discovering {
            return Some((Arc::clone(&conn.writer), Vec::new()));
        }

        let mut payloads = Vec::new();
        for (target, &attached) in exposed_targets.iter().zip(attached_flags.iter()) {
            if !target.is_exposed() {
                continue;
            }
            if known_targets.insert(target.target_id.clone()) {
                let params = JsonValue::obj([(
                    "targetInfo",
                    target.to_cdp_target_info_json(attached),
                )]);
                payloads.push(format_event("Target.targetCreated", &params, None));
            }
        }
        Some((Arc::clone(&conn.writer), payloads))
    }

    fn set_auto_attach(
        &self,
        conn_id: u64,
        enable: bool,
        exposed_targets: &[TargetInfo],
    ) -> Result<Option<(SharedWriter, Vec<String>)>, CdpError> {
        let mut guard = self
            .connections
            .lock()
            .map_err(|_| CdpError::internal_error("connection registry lock poisoned"))?;
        let Some(conn) = guard.get_mut(&conn_id) else {
            return Ok(None);
        };
        let ConnectionKind::Browser {
            sessions,
            auto_attach,
            ..
        } = &mut conn.kind
        else {
            return Ok(None);
        };

        if !enable {
            *auto_attach = false;
            return Ok(Some((Arc::clone(&conn.writer), Vec::new())));
        }

        // Pre-allocate all cryptographic session IDs before mutating state so
        // an RNG failure leaves the connection untouched.
        let mut pending: Vec<(String, &TargetInfo)> = Vec::new();
        for target in exposed_targets {
            if !target.is_exposed() {
                continue;
            }
            if sessions.values().any(|tid| tid == &target.target_id) {
                continue;
            }
            let mut sid = random_session_id()?;
            while sessions.contains_key(&sid) || pending.iter().any(|(p, _)| p == &sid) {
                sid = random_session_id()?;
            }
            pending.push((sid, target));
        }

        *auto_attach = true;
        let mut payloads = Vec::with_capacity(pending.len());
        for (sid, target) in pending {
            sessions.insert(sid.clone(), target.target_id.clone());
            let params = JsonValue::obj([
                ("sessionId", JsonValue::from(sid.as_str())),
                ("targetInfo", target.to_cdp_target_info_json(true)),
                ("waitingForDebugger", JsonValue::Bool(false)),
            ]);
            payloads.push(format_event("Target.attachedToTarget", &params, None));
        }
        Ok(Some((Arc::clone(&conn.writer), payloads)))
    }

    fn notify_target_created(&self, target: &TargetInfo) -> usize {
        if !target.is_exposed() {
            return 0;
        }
        let deliveries: Vec<(Arc<Mutex<TcpStream>>, String)> = {
            let Ok(mut guard) = self.connections.lock() else {
                return 0;
            };
            let attached_before = is_target_attached_locked(&guard, &target.target_id);
            let mut out = Vec::new();
            for conn in guard.values_mut() {
                let ConnectionKind::Browser {
                    sessions,
                    discover_targets,
                    known_targets,
                    auto_attach,
                } = &mut conn.kind
                else {
                    continue;
                };

                if *discover_targets && known_targets.insert(target.target_id.clone()) {
                    let params = JsonValue::obj([(
                        "targetInfo",
                        target.to_cdp_target_info_json(attached_before),
                    )]);
                    out.push((
                        Arc::clone(&conn.writer),
                        format_event("Target.targetCreated", &params, None),
                    ));
                }

                if *auto_attach && !sessions.values().any(|tid| tid == &target.target_id) {
                    let mut sid = self.new_session_id_infallible();
                    while sessions.contains_key(&sid) {
                        sid = self.new_session_id_infallible();
                    }
                    sessions.insert(sid.clone(), target.target_id.clone());
                    let params = JsonValue::obj([
                        ("sessionId", JsonValue::from(sid.as_str())),
                        ("targetInfo", target.to_cdp_target_info_json(true)),
                        ("waitingForDebugger", JsonValue::Bool(false)),
                    ]);
                    out.push((
                        Arc::clone(&conn.writer),
                        format_event("Target.attachedToTarget", &params, None),
                    ));
                }
            }
            out
        };
        send_deliveries(deliveries)
    }

    fn notify_target_destroyed(&self, target_id: &str) -> usize {
        let deliveries: Vec<(Arc<Mutex<TcpStream>>, String)> = {
            let Ok(mut guard) = self.connections.lock() else {
                return 0;
            };
            let mut out = Vec::new();
            for conn in guard.values_mut() {
                let ConnectionKind::Browser {
                    sessions,
                    discover_targets,
                    known_targets,
                    ..
                } = &mut conn.kind
                else {
                    continue;
                };

                let matching_sids: Vec<String> = sessions
                    .iter()
                    .filter(|(_, tid)| tid.as_str() == target_id)
                    .map(|(sid, _)| sid.clone())
                    .collect();
                for sid in matching_sids {
                    sessions.remove(&sid);
                    let params = JsonValue::obj([
                        ("sessionId", JsonValue::from(sid.as_str())),
                        ("targetId", JsonValue::from(target_id)),
                    ]);
                    out.push((
                        Arc::clone(&conn.writer),
                        format_event("Target.detachedFromTarget", &params, None),
                    ));
                }

                let was_known = known_targets.remove(target_id);
                if *discover_targets && was_known {
                    let params = JsonValue::obj([("targetId", JsonValue::from(target_id))]);
                    out.push((
                        Arc::clone(&conn.writer),
                        format_event("Target.targetDestroyed", &params, None),
                    ));
                }
            }
            out
        };
        send_deliveries(deliveries)
    }

    fn notify_target_info_changed(&self, target: &TargetInfo) -> usize {
        if !target.is_exposed() {
            return 0;
        }
        let deliveries: Vec<(Arc<Mutex<TcpStream>>, String)> = {
            let Ok(guard) = self.connections.lock() else {
                return 0;
            };
            let attached = is_target_attached_locked(&guard, &target.target_id);
            let params = JsonValue::obj([("targetInfo", target.to_cdp_target_info_json(attached))]);
            let payload = format_event("Target.targetInfoChanged", &params, None);
            let mut out = Vec::new();
            for conn in guard.values() {
                if let ConnectionKind::Browser {
                    discover_targets: true,
                    ..
                } = &conn.kind
                {
                    out.push((Arc::clone(&conn.writer), payload.clone()));
                }
            }
            out
        };
        send_deliveries(deliveries)
    }

    fn is_target_attached(&self, target_id: &str) -> bool {
        let Ok(guard) = self.connections.lock() else {
            return false;
        };
        is_target_attached_locked(&guard, target_id)
    }

    fn emit_event(&self, target_id: Option<&str>, method: &str, params: &JsonValue) -> usize {
        // Snapshot matching writers without holding the registry lock during network writes.
        let deliveries: Vec<(Arc<Mutex<TcpStream>>, Option<String>)> = {
            let Ok(guard) = self.connections.lock() else {
                return 0;
            };
            let mut out = Vec::new();
            match target_id {
                Some(tid) => {
                    for conn in guard.values() {
                        match &conn.kind {
                            ConnectionKind::Page { target_id: ptid } if ptid == tid => {
                                out.push((Arc::clone(&conn.writer), None));
                            }
                            ConnectionKind::Browser { sessions, .. } => {
                                for (sid, stid) in sessions {
                                    if stid == tid {
                                        out.push((Arc::clone(&conn.writer), Some(sid.clone())));
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                }
                None => {
                    for conn in guard.values() {
                        if matches!(conn.kind, ConnectionKind::Browser { .. }) {
                            out.push((Arc::clone(&conn.writer), None));
                        }
                    }
                }
            }
            out
        };

        let mut delivered = 0usize;
        for (writer, session_id) in deliveries {
            let payload = format_event(method, params, session_id.as_deref());
            if let Ok(mut stream) = writer.lock()
                && write_text_frame(&mut *stream, &payload).is_ok()
            {
                delivered += 1;
            }
        }
        delivered
    }

    fn shutdown_all_streams(&self) {
        let streams: Vec<TcpStream> = {
            let Ok(guard) = self.active_streams.lock() else {
                return;
            };
            guard
                .values()
                .filter_map(|s| s.try_clone().ok())
                .collect()
        };
        for stream in streams {
            let _ = stream.shutdown(Shutdown::Both);
        }
    }
}

/// Cloneable handle for pushing asynchronous CDP events from any thread (for
/// example, from inside a [`CdpBackend`] implementation).
#[derive(Clone)]
pub struct EventSink {
    registry: Arc<ConnectionRegistry>,
}

impl EventSink {
    /// Emits a CDP event to all subscribed WebSocket clients.
    ///
    /// - When `target_id` is `Some(tid)`: delivers `{ method, params }` to direct
    ///   `/devtools/page/<tid>` sockets and `{ method, params, sessionId }` to every
    ///   attached flattened session on `/devtools/browser/<id>` sockets.
    /// - When `target_id` is `None`: delivers `{ method, params }` to every
    ///   `/devtools/browser/<id>` socket.
    ///
    /// Returns the number of WebSocket frames successfully sent.
    pub fn emit_event(&self, target_id: Option<&str>, method: &str, params: JsonValue) -> usize {
        self.registry.emit_event(target_id, method, &params)
    }

    /// Notifies subscribed browser WebSocket clients that `target` was created:
    ///
    /// - Skips internal UI targets (`!target.is_exposed()`).
    /// - Emits `Target.targetCreated` to every browser WS with `discover_targets == true`.
    /// - Automatically attaches a new flattened session and emits `Target.attachedToTarget`
    ///   to every browser WS with `auto_attach == true`.
    ///
    /// Returns the number of WebSocket frames successfully sent.
    pub fn notify_target_created(&self, target: &TargetInfo) -> usize {
        self.registry.notify_target_created(target)
    }

    /// Notifies subscribed browser WebSocket clients that `target_id` was destroyed:
    ///
    /// - Detaches any attached flattened sessions for `target_id` across active
    ///   browser WebSockets and emits `Target.detachedFromTarget`.
    /// - Emits `Target.targetDestroyed` to browser WebSockets that had discovered
    ///   the target (internal UI targets are never discovered, so they are never leaked).
    ///
    /// Returns the number of WebSocket frames successfully sent.
    pub fn notify_target_destroyed(&self, target_id: &str) -> usize {
        self.registry.notify_target_destroyed(target_id)
    }

    /// Notifies discovering browser WebSocket clients that `target`'s metadata
    /// (title, URL, etc.) changed, emitting `Target.targetInfoChanged`.
    ///
    /// Skips internal UI targets (`!target.is_exposed()`). Returns the number of
    /// WebSocket frames successfully sent.
    pub fn notify_target_info_changed(&self, target: &TargetInfo) -> usize {
        self.registry.notify_target_info_changed(target)
    }
}

struct SharedState {
    backend: Arc<dyn CdpBackend>,
    port: u16,
    browser_id: String,
    allowed_origins: Vec<String>,
    max_connections: usize,
    max_frame_bytes: usize,
    max_message_bytes: usize,
    shutdown: AtomicBool,
    active_count: AtomicUsize,
    next_conn_id: AtomicU64,
    registry: Arc<ConnectionRegistry>,
    workers: Mutex<Vec<JoinHandle<()>>>,
}

struct ConnectionGuard {
    conn_id: u64,
    shared: Arc<SharedState>,
}

impl Drop for ConnectionGuard {
    fn drop(&mut self) {
        self.shared.registry.unregister(self.conn_id);
        self.shared.active_count.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Pure-Rust Chrome DevTools Protocol server builder / entry point.
pub struct CdpServer;

/// Convenient alias matching `Server::emit_event(...)` usage.
pub type Server = ServerHandle;

impl CdpServer {
    /// Starts a CDP HTTP + WebSocket server bound strictly to `127.0.0.1:<port>`.
    pub fn start(
        backend: Arc<dyn CdpBackend>,
        config: CdpServerConfig,
    ) -> io::Result<ServerHandle> {
        let bind_addr = SocketAddrV4::new(Ipv4Addr::LOCALHOST, config.port);
        let listener = TcpListener::bind(bind_addr)?;
        let local_addr = listener.local_addr()?;
        let port = local_addr.port();
        let browser_id = match config.browser_id {
            Some(id) => id,
            None => generate_browser_id()?,
        };
        let registry = Arc::new(ConnectionRegistry::new()?);

        let shared = Arc::new(SharedState {
            backend,
            port,
            browser_id,
            allowed_origins: config.allowed_origins,
            max_connections: config.max_connections.max(1),
            max_frame_bytes: config.max_frame_bytes.max(1024),
            max_message_bytes: config.max_message_bytes.max(1024),
            shutdown: AtomicBool::new(false),
            active_count: AtomicUsize::new(0),
            next_conn_id: AtomicU64::new(1),
            registry,
            workers: Mutex::new(Vec::new()),
        });

        let accept_shared = Arc::clone(&shared);
        let accept_thread = thread::Builder::new()
            .name(format!("feather-cdp-accept-{port}"))
            .spawn(move || accept_loop(listener, accept_shared))?;

        Ok(ServerHandle {
            addr: local_addr,
            shared,
            accept_thread: Some(accept_thread),
        })
    }
}

/// Live handle to a running [`CdpServer`].
///
/// Calling [`ServerHandle::shutdown`] (or dropping the handle) stops accepting
/// new connections, closes active sockets, and joins all server threads cleanly.
pub struct ServerHandle {
    addr: SocketAddr,
    shared: Arc<SharedState>,
    accept_thread: Option<JoinHandle<()>>,
}

impl ServerHandle {
    /// Returns the bound loopback socket address (`127.0.0.1:<port>`).
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// Returns the bound loopback TCP port.
    pub fn port(&self) -> u16 {
        self.addr.port()
    }

    /// Returns the server's unique browser ID path segment.
    pub fn browser_id(&self) -> &str {
        &self.shared.browser_id
    }

    /// Returns the HTTP discovery base URL (`http://127.0.0.1:<port>`).
    pub fn http_url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port())
    }

    /// Returns the browser-level WebSocket debugger URL.
    pub fn ws_browser_url(&self) -> String {
        format!(
            "ws://127.0.0.1:{}/devtools/browser/{}",
            self.port(),
            self.shared.browser_id
        )
    }

    /// Returns a cloneable [`EventSink`] for pushing asynchronous CDP events.
    pub fn event_sink(&self) -> EventSink {
        EventSink {
            registry: Arc::clone(&self.shared.registry),
        }
    }

    /// Pushes an asynchronous CDP event to matching subscribed WebSocket clients.
    pub fn emit_event(&self, target_id: Option<&str>, method: &str, params: JsonValue) -> usize {
        self.shared.registry.emit_event(target_id, method, &params)
    }

    /// Broadcasts `Target.targetCreated` / auto-attach `Target.attachedToTarget`
    /// for a newly created exposed target.
    pub fn notify_target_created(&self, target: &TargetInfo) -> usize {
        self.shared.registry.notify_target_created(target)
    }

    /// Detaches sessions and broadcasts `Target.detachedFromTarget` /
    /// `Target.targetDestroyed` for a closed target.
    pub fn notify_target_destroyed(&self, target_id: &str) -> usize {
        self.shared.registry.notify_target_destroyed(target_id)
    }

    /// Broadcasts `Target.targetInfoChanged` for an exposed target whose
    /// metadata changed.
    pub fn notify_target_info_changed(&self, target: &TargetInfo) -> usize {
        self.shared.registry.notify_target_info_changed(target)
    }

    /// Returns the current number of active client connections.
    pub fn active_connections(&self) -> usize {
        self.shared.active_count.load(Ordering::Acquire)
    }

    /// Gracefully shuts down the server and joins the accept and all client threads.
    pub fn shutdown(mut self) {
        self.shutdown_inner();
    }

    fn shutdown_inner(&mut self) {
        let already_shutting_down = self.shared.shutdown.swap(true, Ordering::AcqRel);
        if !already_shutting_down {
            // Wake the blocking `TcpListener::accept()` immediately.
            let _ = TcpStream::connect_timeout(&self.addr, Duration::from_millis(200));
        }

        if let Some(handle) = self.accept_thread.take() {
            let _ = handle.join();
        }

        // Unblock all active client reader threads immediately.
        self.shared.registry.shutdown_all_streams();

        let workers: Vec<JoinHandle<()>> = self
            .shared
            .workers
            .lock()
            .map(|mut guard| std::mem::take(&mut *guard))
            .unwrap_or_default();

        for worker in workers {
            let _ = worker.join();
        }
    }
}

impl Drop for ServerHandle {
    fn drop(&mut self) {
        self.shutdown_inner();
    }
}

/// A random version-4 UUID from the system RNG (Windows CNG), so the
/// `/devtools/browser/<id>` path cannot be guessed.
fn generate_browser_id() -> io::Result<String> {
    let mut b = [0u8; 16];
    feather_wincrypto::random_bytes(&mut b)?;
    b[6] = (b[6] & 0x0F) | 0x40;
    b[8] = (b[8] & 0x3F) | 0x80;
    let hex: String = b.iter().map(|x| format!("{x:02x}")).collect();
    Ok(format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    ))
}

fn accept_loop(listener: TcpListener, shared: Arc<SharedState>) {
    loop {
        if shared.shutdown.load(Ordering::Acquire) {
            break;
        }
        let (mut stream, _peer) = match listener.accept() {
            Ok(pair) => pair,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => {
                if shared.shutdown.load(Ordering::Acquire) {
                    break;
                }
                thread::sleep(Duration::from_millis(10));
                continue;
            }
        };

        if shared.shutdown.load(Ordering::Acquire) {
            let _ = stream.shutdown(Shutdown::Both);
            break;
        }

        // Enforce active connection cap without spawning unbounded threads.
        let prev = shared.active_count.fetch_add(1, Ordering::AcqRel);
        if prev >= shared.max_connections {
            shared.active_count.fetch_sub(1, Ordering::AcqRel);
            let _ = stream.set_write_timeout(Some(Duration::from_millis(200)));
            let resp = HttpResponse::text(
                503,
                "Service Unavailable",
                "Too many concurrent CDP connections",
            );
            let _ = resp.write_to(&mut stream);
            // Half-close write side first and drain any unread request bytes so
            // Windows does not emit a TCP RST that wipes out the 503 response.
            let _ = stream.shutdown(Shutdown::Write);
            let _ = stream.set_read_timeout(Some(Duration::from_millis(25)));
            let mut scratch = [0u8; 2048];
            let mut drained = 0usize;
            while drained < 8192 {
                match stream.read(&mut scratch) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => drained += n,
                }
            }
            continue;
        }

        let conn_id = shared.next_conn_id.fetch_add(1, Ordering::Relaxed);
        let conn_shared = Arc::clone(&shared);
        let spawn_res = thread::Builder::new()
            .name(format!("feather-cdp-conn-{conn_id}"))
            .spawn(move || handle_connection(conn_id, stream, conn_shared));

        match spawn_res {
            Ok(handle) => {
                if let Ok(mut workers) = shared.workers.lock() {
                    // Reap completed handles so short-lived HTTP requests never accumulate.
                    let mut still_running = Vec::with_capacity(workers.len() + 1);
                    for existing in workers.drain(..) {
                        if existing.is_finished() {
                            let _ = existing.join();
                        } else {
                            still_running.push(existing);
                        }
                    }
                    still_running.push(handle);
                    *workers = still_running;
                }
            }
            Err(_) => {
                shared.active_count.fetch_sub(1, Ordering::AcqRel);
            }
        }
    }
}

fn handle_connection(conn_id: u64, stream: TcpStream, shared: Arc<SharedState>) {
    let _guard = ConnectionGuard {
        conn_id,
        shared: Arc::clone(&shared),
    };

    let _ = stream.set_nodelay(true);
    let _ = stream.set_read_timeout(Some(SOCKET_READ_POLL_TIMEOUT));
    let _ = stream.set_write_timeout(Some(SOCKET_WRITE_TIMEOUT));

    let Ok(writer_stream) = stream.try_clone() else {
        return;
    };
    if let Ok(shutdown_clone) = stream.try_clone() {
        shared.registry.register_stream(conn_id, shutdown_clone);
    }

    let mut reader = BufReader::new(stream);
    let mut writer_stream = writer_stream;

    let req = match read_http_request(&mut reader, Some(&shared.shutdown)) {
        Ok(r) => r,
        Err(HttpReadError::Closed | HttpReadError::Shutdown | HttpReadError::Io(_)) => return,
        Err(HttpReadError::HeadersTooLarge | HttpReadError::TooManyHeaders) => {
            let resp = HttpResponse::text(
                431,
                "Request Header Fields Too Large",
                "HTTP headers exceed maximum allowed size",
            );
            let _ = resp.write_to(&mut writer_stream);
            return;
        }
        Err(HttpReadError::MalformedRequest(msg)) => {
            let resp = HttpResponse::text(400, "Bad Request", msg);
            let _ = resp.write_to(&mut writer_stream);
            return;
        }
        Err(HttpReadError::AllocationFailed) => {
            let resp = HttpResponse::text(500, "Internal Server Error", "Allocation failed");
            let _ = resp.write_to(&mut writer_stream);
            return;
        }
    };

    let (action, side_effect) = route_request_with_side_effects(
        &req,
        shared.port,
        &shared.browser_id,
        &*shared.backend,
        &shared.allowed_origins,
    );
    match action {
        HttpAction::Respond(resp) => {
            if let Some(effect) = side_effect {
                match effect {
                    HttpSideEffect::TargetCreated(target) => {
                        let _ = shared.registry.notify_target_created(&target);
                    }
                    HttpSideEffect::TargetClosed(target_id) => {
                        let _ = shared.registry.notify_target_destroyed(&target_id);
                    }
                }
            }
            let _ = resp.write_to(&mut writer_stream);
        }
        HttpAction::UpgradeBrowser { accept_key } => {
            let handshake = format_handshake_response(&accept_key);
            if writer_stream.write_all(handshake.as_bytes()).is_err()
                || writer_stream.flush().is_err()
            {
                return;
            }
            let writer = Arc::new(Mutex::new(writer_stream));
            shared.registry.register_ws(
                conn_id,
                Arc::clone(&writer),
                ConnectionKind::Browser {
                    sessions: HashMap::new(),
                    discover_targets: false,
                    known_targets: HashSet::new(),
                    auto_attach: false,
                },
            );
            run_ws_loop(conn_id, &mut reader, &writer, WsEndpoint::Browser, &shared);
        }
        HttpAction::UpgradePage {
            target_id,
            accept_key,
        } => {
            let handshake = format_handshake_response(&accept_key);
            if writer_stream.write_all(handshake.as_bytes()).is_err()
                || writer_stream.flush().is_err()
            {
                return;
            }
            let writer = Arc::new(Mutex::new(writer_stream));
            shared.registry.register_ws(
                conn_id,
                Arc::clone(&writer),
                ConnectionKind::Page {
                    target_id: target_id.clone(),
                },
            );
            run_ws_loop(
                conn_id,
                &mut reader,
                &writer,
                WsEndpoint::Page(target_id),
                &shared,
            );
        }
    }
}

#[derive(Clone)]
enum WsEndpoint {
    Browser,
    Page(String),
}

fn run_ws_loop(
    conn_id: u64,
    reader: &mut BufReader<TcpStream>,
    writer: &Arc<Mutex<TcpStream>>,
    endpoint: WsEndpoint,
    shared: &Arc<SharedState>,
) {
    loop {
        if shared.shutdown.load(Ordering::Acquire) {
            if let Ok(mut w) = writer.lock() {
                let _ = write_close_frame(&mut *w, Some((1001, "Server shutting down")));
            }
            break;
        }

        let msg = read_message(
            reader,
            true,
            shared.max_frame_bytes,
            shared.max_message_bytes,
            Some(&shared.shutdown),
            |ping_payload| {
                let mut w = writer
                    .lock()
                    .map_err(|_| io::Error::other("writer mutex poisoned"))?;
                write_pong_frame(&mut *w, ping_payload)
            },
        );

        match msg {
            Ok(WsMessage::Text(text)) => {
                let should_spawn = shared.backend.has_active_interception()
                    && JsonValue::parse(&text)
                        .ok()
                        .and_then(|v| {
                            v.get("method")
                                .and_then(JsonValue::as_str)
                                .map(str::to_owned)
                        })
                        .is_some_and(|m| {
                            matches!(
                                m.as_str(),
                                "Page.navigate"
                                    | "Page.reload"
                                    | "Page.navigateToHistoryEntry"
                                    | "Page.setDocumentContent"
                                    | "Runtime.evaluate"
                                    | "Runtime.callFunctionOn"
                            )
                        });
                if should_spawn {
                    let shared_bg = Arc::clone(shared);
                    let writer_bg = Arc::clone(writer);
                    let endpoint_bg = endpoint.clone();
                    let _ = thread::Builder::new()
                        .name("feather-cdp-rpc".into())
                        .spawn(move || {
                            let reply = match &endpoint_bg {
                                WsEndpoint::Browser => {
                                    handle_browser_rpc(conn_id, &text, &shared_bg)
                                }
                                WsEndpoint::Page(tid) => handle_page_rpc(tid, &text, &shared_bg),
                            };
                            if let Ok(mut w) = writer_bg.lock() {
                                let _ = write_text_frame(&mut *w, &reply);
                            }
                        });
                } else {
                    let reply = match &endpoint {
                        WsEndpoint::Browser => handle_browser_rpc(conn_id, &text, shared),
                        WsEndpoint::Page(tid) => handle_page_rpc(tid, &text, shared),
                    };
                    if let Ok(mut w) = writer.lock()
                        && write_text_frame(&mut *w, &reply).is_err()
                    {
                        break;
                    }
                }
            }
            Ok(WsMessage::Binary(_)) => {
                if let Ok(mut w) = writer.lock() {
                    let _ = write_close_frame(&mut *w, Some((1003, "CDP requires UTF-8 text frames")));
                }
                break;
            }
            Ok(WsMessage::Close(close_opt)) => {
                let code = close_opt.map(|c| c.code).unwrap_or(1000);
                if let Ok(mut w) = writer.lock() {
                    let _ = write_close_frame(&mut *w, Some((code, "")));
                }
                break;
            }
            Err(WsError::Shutdown) => {
                if let Ok(mut w) = writer.lock() {
                    let _ = write_close_frame(&mut *w, Some((1001, "Server shutting down")));
                }
                break;
            }
            Err(WsError::Closed | WsError::Io(_)) => break,
            Err(err) => {
                if let Some(code) = err.close_code()
                    && let Ok(mut w) = writer.lock()
                {
                    let _ = write_close_frame(&mut *w, Some((code, &err.to_string())));
                }
                break;
            }
        }
    }
}

fn parse_set_auto_attach_params(params: &JsonValue) -> Result<bool, CdpError> {
    let auto_attach = params
        .get("autoAttach")
        .and_then(JsonValue::as_bool)
        .ok_or_else(|| {
            CdpError::invalid_params("missing or invalid 'autoAttach' boolean parameter")
        })?;
    if let Some(val) = params.get("waitForDebuggerOnStart")
        && !val.is_null()
        && val.as_bool().is_none()
    {
        return Err(CdpError::invalid_params(
            "'waitForDebuggerOnStart' must be a boolean",
        ));
    }
    match params.get("flatten") {
        None | Some(JsonValue::Null) | Some(JsonValue::Bool(true)) => {}
        Some(JsonValue::Bool(false)) => {
            return Err(CdpError::invalid_params(
                "non-flattened auto-attach (flatten: false) is not supported",
            ));
        }
        Some(_) => {
            return Err(CdpError::invalid_params("'flatten' must be a boolean"));
        }
    }
    if let Some(val) = params.get("filter")
        && !val.is_null()
        && val.as_array().is_none()
    {
        return Err(CdpError::invalid_params("'filter' must be an array"));
    }
    Ok(auto_attach)
}

fn handle_get_target_info(
    params: &JsonValue,
    default_target_id: Option<&str>,
    shared: &SharedState,
) -> Result<JsonValue, CdpError> {
    let explicit_tid = match params.get("targetId") {
        None | Some(JsonValue::Null) => None,
        Some(JsonValue::String(s)) => Some(s.as_str()),
        Some(_) => {
            return Err(CdpError::invalid_params("'targetId' must be a string"));
        }
    };
    let Some(target_id) = explicit_tid.or(default_target_id) else {
        // Parameterless `Target.getTargetInfo` on a browser-level WebSocket
        // returns Chrome's standard browser target info (used by Playwright's
        // `CRBrowser.connect`).
        return Ok(JsonValue::obj([(
            "targetInfo",
            JsonValue::obj([
                ("targetId", JsonValue::from(shared.browser_id.as_str())),
                ("type", JsonValue::from("browser")),
                ("title", JsonValue::from("")),
                ("url", JsonValue::from("")),
                ("attached", JsonValue::Bool(true)),
                ("canAccessOpener", JsonValue::Bool(false)),
            ]),
        )]));
    };
    let target = shared
        .backend
        .list_targets()
        .into_iter()
        .find(|t| t.is_exposed() && t.target_id == target_id);
    match target {
        Some(t) => {
            let attached = shared.registry.is_target_attached(&t.target_id);
            Ok(JsonValue::obj([(
                "targetInfo",
                t.to_cdp_target_info_json(attached),
            )]))
        }
        None => Err(CdpError::server_error(format!(
            "No target with given id found: {target_id}"
        ))),
    }
}

fn handle_activate_target(params: &JsonValue, shared: &SharedState) -> Result<JsonValue, CdpError> {
    let target_id = match params.get("targetId").and_then(JsonValue::as_str) {
        Some(tid) if !tid.is_empty() => tid,
        _ => {
            return Err(CdpError::invalid_params(
                "missing or invalid 'targetId' string parameter",
            ));
        }
    };
    let exists_and_exposed = shared
        .backend
        .list_targets()
        .into_iter()
        .any(|t| t.is_exposed() && t.target_id == target_id);
    if !exists_and_exposed {
        return Err(CdpError::server_error(format!(
            "No target with given id found: {target_id}"
        )));
    }
    shared.backend.activate_target(target_id)?;
    Ok(JsonValue::empty_object())
}

fn handle_page_rpc(target_id: &str, raw: &str, shared: &SharedState) -> String {
    let req = match parse_request(raw) {
        Ok(r) => r,
        Err(e) => return format_response_err(e.id, &e.error, e.session_id.as_deref()),
    };

    if req.session_id.is_some() {
        let err = CdpError::invalid_request("sessionId is not valid on direct page WebSocket");
        return format_response_err(Some(req.id), &err, req.session_id.as_deref());
    }

    let result = match req.method.as_str() {
        "Browser.getVersion" => Ok(shared.backend.browser_version().to_browser_get_version_json()),
        "Target.setAutoAttach" => {
            parse_set_auto_attach_params(&req.params).map(|_| JsonValue::empty_object())
        }
        "Target.getTargetInfo" => handle_get_target_info(&req.params, Some(target_id), shared),
        "Target.activateTarget" => handle_activate_target(&req.params, shared),
        _ => shared
            .backend
            .dispatch_command(Some(target_id), &req.method, &req.params),
    };

    match result {
        Ok(val) => format_response_ok(req.id, val, None),
        Err(err) => format_response_err(Some(req.id), &err, None),
    }
}

fn handle_browser_rpc(conn_id: u64, raw: &str, shared: &SharedState) -> String {
    let req = match parse_request(raw) {
        Ok(r) => r,
        Err(e) => return format_response_err(e.id, &e.error, e.session_id.as_deref()),
    };

    // Flattened session routing (`{ id, method, params, sessionId }`).
    if let Some(sid) = req.session_id.as_deref() {
        if req.method == "Target.detachFromTarget" {
            if shared.registry.resolve_session(conn_id, sid).is_none() {
                return format_response_err(
                    Some(req.id),
                    &CdpError::server_error(format!("Session with given id not found: {sid}")),
                    Some(sid),
                );
            }
            let target_sid = match req.params.get("sessionId") {
                None | Some(JsonValue::Null) => sid,
                Some(JsonValue::String(s)) if !s.is_empty() => s.as_str(),
                Some(_) => {
                    return format_response_err(
                        Some(req.id),
                        &CdpError::invalid_params("'sessionId' must be a non-empty string"),
                        Some(sid),
                    );
                }
            };
            return match shared.registry.detach_session(conn_id, Some(target_sid), None) {
                Some((writer, detached)) => {
                    emit_detached_events(&writer, &detached);
                    format_response_ok(req.id, JsonValue::empty_object(), Some(sid))
                }
                None => format_response_err(
                    Some(req.id),
                    &CdpError::server_error(format!(
                        "Session with given id not found: {target_sid}"
                    )),
                    Some(sid),
                ),
            };
        }

        let Some(target_id) = shared.registry.resolve_session(conn_id, sid) else {
            return format_response_err(
                Some(req.id),
                &CdpError::server_error(format!("Session with given id not found: {sid}")),
                Some(sid),
            );
        };

        let result = match req.method.as_str() {
            "Browser.getVersion" => {
                Ok(shared.backend.browser_version().to_browser_get_version_json())
            }
            "Target.setAutoAttach" => {
                parse_set_auto_attach_params(&req.params).map(|_| JsonValue::empty_object())
            }
            "Target.getTargetInfo" => {
                handle_get_target_info(&req.params, Some(&target_id), shared)
            }
            "Target.activateTarget" => handle_activate_target(&req.params, shared),
            _ => shared
                .backend
                .dispatch_command(Some(&target_id), &req.method, &req.params),
        };

        return match result {
            Ok(val) => format_response_ok(req.id, val, Some(sid)),
            Err(err) => format_response_err(Some(req.id), &err, Some(sid)),
        };
    }

    // Browser-level commands (no `sessionId`).
    let result: Result<JsonValue, CdpError> = match req.method.as_str() {
        "Browser.getVersion" => Ok(shared.backend.browser_version().to_browser_get_version_json()),
        "Browser.close" => {
            shared.backend.on_browser_close();
            Ok(JsonValue::empty_object())
        }
        "Browser.setDownloadBehavior" => Ok(JsonValue::empty_object()),
        "Target.getBrowserContexts" => Ok(JsonValue::obj([(
            "browserContextIds",
            JsonValue::Array(Vec::new()),
        )])),
        "Target.getTargets" => {
            let infos: Vec<JsonValue> = shared
                .backend
                .list_targets()
                .into_iter()
                .filter(|t| t.is_exposed())
                .map(|t| {
                    let attached = shared.registry.is_target_attached(&t.target_id);
                    t.to_cdp_target_info_json(attached)
                })
                .collect();
            Ok(JsonValue::obj([("targetInfos", JsonValue::Array(infos))]))
        }
        "Target.getTargetInfo" => handle_get_target_info(&req.params, None, shared),
        "Target.activateTarget" => handle_activate_target(&req.params, shared),
        "Target.setDiscoverTargets" => {
            let discover = match req.params.get("discover").and_then(JsonValue::as_bool) {
                Some(v) => v,
                None => {
                    return format_response_err(
                        Some(req.id),
                        &CdpError::invalid_params(
                            "missing or invalid 'discover' boolean parameter",
                        ),
                        None,
                    );
                }
            };
            if let Some(filter) = req.params.get("filter")
                && !filter.is_null()
                && filter.as_array().is_none()
            {
                return format_response_err(
                    Some(req.id),
                    &CdpError::invalid_params("'filter' must be an array"),
                    None,
                );
            }
            let exposed: Vec<TargetInfo> = if discover {
                shared
                    .backend
                    .list_targets()
                    .into_iter()
                    .filter(|t| t.is_exposed())
                    .collect()
            } else {
                Vec::new()
            };
            if let Some((writer, payloads)) =
                shared.registry.set_discover_targets(conn_id, discover, &exposed)
            {
                for payload in payloads {
                    write_single_event(&writer, &payload);
                }
                Ok(JsonValue::empty_object())
            } else {
                Err(CdpError::internal_error(
                    "failed to update target discovery state",
                ))
            }
        }
        "Target.setAutoAttach" => match parse_set_auto_attach_params(&req.params) {
            Ok(enable) => {
                let exposed: Vec<TargetInfo> = if enable {
                    shared
                        .backend
                        .list_targets()
                        .into_iter()
                        .filter(|t| t.is_exposed())
                        .collect()
                } else {
                    Vec::new()
                };
                match shared.registry.set_auto_attach(conn_id, enable, &exposed) {
                    Ok(Some((writer, payloads))) => {
                        for payload in payloads {
                            write_single_event(&writer, &payload);
                        }
                        Ok(JsonValue::empty_object())
                    }
                    Ok(None) => Err(CdpError::internal_error(
                        "failed to update auto-attach state",
                    )),
                    Err(err) => Err(err),
                }
            }
            Err(err) => Err(err),
        },
        "Target.createTarget" => match req.params.get("url").and_then(JsonValue::as_str) {
            Some(url) => shared.backend.create_target(url).and_then(|target| {
                if !target.is_exposed() {
                    return Err(CdpError::server_error(
                        "internal targets cannot be exposed over CDP",
                    ));
                }
                let _ = shared.registry.notify_target_created(&target);
                Ok(JsonValue::obj([(
                    "targetId",
                    JsonValue::from(target.target_id),
                )]))
            }),
            None => Err(CdpError::invalid_params(
                "missing or invalid 'url' string parameter",
            )),
        },
        "Target.closeTarget" => match req.params.get("targetId").and_then(JsonValue::as_str) {
            Some(target_id) => {
                let is_hidden_internal = shared
                    .backend
                    .list_targets()
                    .into_iter()
                    .any(|t| t.target_id == target_id && !t.is_exposed());
                if is_hidden_internal {
                    Ok(JsonValue::obj([("success", JsonValue::Bool(false))]))
                } else {
                    shared.backend.close_target(target_id).map(|closed| {
                        if closed {
                            let _ = shared.registry.notify_target_destroyed(target_id);
                        }
                        JsonValue::obj([("success", JsonValue::Bool(closed))])
                    })
                }
            }
            None => Err(CdpError::invalid_params(
                "missing or invalid 'targetId' string parameter",
            )),
        },
        "Target.attachToTarget" => {
            let target_id = match req.params.get("targetId").and_then(JsonValue::as_str) {
                Some(tid) if !tid.is_empty() => tid,
                _ => {
                    return format_response_err(
                        Some(req.id),
                        &CdpError::invalid_params("missing or invalid 'targetId' string parameter"),
                        None,
                    );
                }
            };
            // Validate optional `flatten` boolean parameter.
            if let Some(flatten_val) = req.params.get("flatten")
                && !flatten_val.is_null()
                && flatten_val.as_bool().is_none()
            {
                return format_response_err(
                    Some(req.id),
                    &CdpError::invalid_params("'flatten' must be a boolean"),
                    None,
                );
            }
            let target = shared
                .backend
                .list_targets()
                .into_iter()
                .find(|t| t.is_exposed() && t.target_id == target_id);
            match target {
                None => Err(CdpError::server_error(format!(
                    "No target with given id found: {target_id}"
                ))),
                Some(t) => match shared.registry.attach_session(conn_id, &t.target_id) {
                    Ok(Some((sid, writer))) => {
                        let event_params = JsonValue::obj([
                            ("sessionId", JsonValue::from(sid.as_str())),
                            ("targetInfo", t.to_cdp_target_info_json(true)),
                            ("waitingForDebugger", JsonValue::Bool(false)),
                        ]);
                        let payload = format_event("Target.attachedToTarget", &event_params, None);
                        write_single_event(&writer, &payload);
                        Ok(JsonValue::obj([("sessionId", JsonValue::from(sid))]))
                    }
                    Ok(None) => Err(CdpError::internal_error("failed to attach target session")),
                    Err(err) => Err(err),
                },
            }
        }
        "Target.detachFromTarget" => {
            let sid = match req.params.get("sessionId") {
                None | Some(JsonValue::Null) => None,
                Some(JsonValue::String(s)) => Some(s.as_str()),
                Some(_) => {
                    return format_response_err(
                        Some(req.id),
                        &CdpError::invalid_params("'sessionId' must be a string"),
                        None,
                    );
                }
            };
            let tid = match req.params.get("targetId") {
                None | Some(JsonValue::Null) => None,
                Some(JsonValue::String(s)) => Some(s.as_str()),
                Some(_) => {
                    return format_response_err(
                        Some(req.id),
                        &CdpError::invalid_params("'targetId' must be a string"),
                        None,
                    );
                }
            };
            if sid.is_none() && tid.is_none() {
                Err(CdpError::invalid_params(
                    "expected 'sessionId' or 'targetId' parameter",
                ))
            } else if let Some((writer, detached)) =
                shared.registry.detach_session(conn_id, sid, tid)
            {
                emit_detached_events(&writer, &detached);
                Ok(JsonValue::empty_object())
            } else {
                Err(CdpError::server_error("No session with given id found"))
            }
        }
        _ => shared
            .backend
            .dispatch_command(None, &req.method, &req.params),
    };

    match result {
        Ok(val) => format_response_ok(req.id, val, None),
        Err(err) => format_response_err(Some(req.id), &err, None),
    }
}
