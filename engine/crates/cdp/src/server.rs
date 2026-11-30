//! Multi-threaded loopback TCP server for Chrome DevTools Protocol (CDP)
//! HTTP discovery and RFC 6455 WebSocket JSON-RPC multiplexing.

use std::collections::HashMap;
use std::io::{self, BufReader, Read, Write};
use std::net::{Ipv4Addr, Shutdown, SocketAddr, SocketAddrV4, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use crate::http::{
    HttpAction, HttpReadError, HttpResponse, read_http_request, route_request_with_origins,
};
use crate::json::JsonValue;
use crate::protocol::{
    CdpBackend, CdpError, format_event, format_response_err, format_response_ok, parse_request,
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
    },
    Page {
        target_id: String,
    },
}

struct RegisteredConnection {
    writer: Arc<Mutex<TcpStream>>,
    kind: ConnectionKind,
}

struct ConnectionRegistry {
    connections: Mutex<HashMap<u64, RegisteredConnection>>,
    active_streams: Mutex<HashMap<u64, TcpStream>>,
    next_session_id: AtomicU64,
}

impl ConnectionRegistry {
    fn new() -> Self {
        Self {
            connections: Mutex::new(HashMap::new()),
            active_streams: Mutex::new(HashMap::new()),
            next_session_id: AtomicU64::new(1),
        }
    }

    fn register_stream(&self, conn_id: u64, stream: TcpStream) {
        if let Ok(mut guard) = self.active_streams.lock() {
            guard.insert(conn_id, stream);
        }
    }

    fn register_ws(&self, conn_id: u64, writer: Arc<Mutex<TcpStream>>, kind: ConnectionKind) {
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

    fn attach_session(&self, conn_id: u64, target_id: &str) -> Option<String> {
        let sid = format!(
            "session-{}",
            self.next_session_id.fetch_add(1, Ordering::Relaxed)
        );
        let mut guard = self.connections.lock().ok()?;
        let conn = guard.get_mut(&conn_id)?;
        if let ConnectionKind::Browser { sessions } = &mut conn.kind {
            sessions.insert(sid.clone(), target_id.to_owned());
            Some(sid)
        } else {
            None
        }
    }

    fn resolve_session(&self, conn_id: u64, session_id: &str) -> Option<String> {
        let guard = self.connections.lock().ok()?;
        let conn = guard.get(&conn_id)?;
        if let ConnectionKind::Browser { sessions } = &conn.kind {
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
    ) -> bool {
        let Ok(mut guard) = self.connections.lock() else {
            return false;
        };
        let Some(conn) = guard.get_mut(&conn_id) else {
            return false;
        };
        let ConnectionKind::Browser { sessions } = &mut conn.kind else {
            return false;
        };
        if let Some(sid) = session_id {
            return sessions.remove(sid).is_some();
        }
        if let Some(tid) = target_id {
            let before = sessions.len();
            sessions.retain(|_, v| v != tid);
            return sessions.len() != before;
        }
        false
    }

    fn detach_target_globally(&self, target_id: &str) {
        if let Ok(mut guard) = self.connections.lock() {
            for conn in guard.values_mut() {
                if let ConnectionKind::Browser { sessions } = &mut conn.kind {
                    sessions.retain(|_, tid| tid != target_id);
                }
            }
        }
    }

    fn is_target_attached(&self, target_id: &str) -> bool {
        let Ok(guard) = self.connections.lock() else {
            return false;
        };
        guard.values().any(|conn| match &conn.kind {
            ConnectionKind::Page { target_id: ptid } => ptid == target_id,
            ConnectionKind::Browser { sessions } => sessions.values().any(|tid| tid == target_id),
        })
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
                            ConnectionKind::Browser { sessions } => {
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
            registry: Arc::new(ConnectionRegistry::new()),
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

    let action = route_request_with_origins(
        &req,
        shared.port,
        &shared.browser_id,
        &*shared.backend,
        &shared.allowed_origins,
    );
    match action {
        HttpAction::Respond(resp) => {
            // If HTTP `/json/close/<id>` succeeded, detach any WS sessions pointing to it.
            if resp.status == 200
                && let Some(target_id) = req.path.strip_prefix("/json/close/")
            {
                shared.registry.detach_target_globally(target_id);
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

enum WsEndpoint {
    Browser,
    Page(String),
}

fn run_ws_loop(
    conn_id: u64,
    reader: &mut BufReader<TcpStream>,
    writer: &Arc<Mutex<TcpStream>>,
    endpoint: WsEndpoint,
    shared: &SharedState,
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
            let detached = shared.registry.detach_session(conn_id, Some(sid), None);
            return if detached {
                format_response_ok(req.id, JsonValue::empty_object(), Some(sid))
            } else {
                format_response_err(
                    Some(req.id),
                    &CdpError::server_error(format!("Session with given id not found: {sid}")),
                    Some(sid),
                )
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
        "Target.createTarget" => match req.params.get("url").and_then(JsonValue::as_str) {
            Some(url) => shared.backend.create_target(url).and_then(|target| {
                if !target.is_exposed() {
                    return Err(CdpError::server_error(
                        "internal targets cannot be exposed over CDP",
                    ));
                }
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
                            shared.registry.detach_target_globally(target_id);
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
            let exists_and_exposed = shared
                .backend
                .list_targets()
                .into_iter()
                .any(|t| t.is_exposed() && t.target_id == target_id);
            if !exists_and_exposed {
                Err(CdpError::server_error(format!(
                    "No target with given id found: {target_id}"
                )))
            } else if let Some(sid) = shared.registry.attach_session(conn_id, target_id) {
                Ok(JsonValue::obj([("sessionId", JsonValue::from(sid))]))
            } else {
                Err(CdpError::internal_error("failed to attach target session"))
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
            } else if shared.registry.detach_session(conn_id, sid, tid) {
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
