//! What pages' scripts share across the viewer: WebSockets over
//! feather-net's WinHTTP sockets (each read on a thread of its own), and
//! one `localStorage` for every page of the process.

use std::sync::{Arc, Mutex, OnceLock};

use feather_net::{Message, WebSocket};
use feather_runtime::{SharedStorage, Socket, SocketConnector, SocketEvent, SocketEvents};

/// The most sockets open at once in the process.
const MAX_SOCKETS: usize = 64;

static OPEN: Mutex<usize> = Mutex::new(0);

/// `localStorage`, by origin, for every page (kept in memory with
/// feather-webcore's quotas).
pub(crate) fn local_storage() -> SharedStorage {
    static STORE: OnceLock<SharedStorage> = OnceLock::new();
    Arc::clone(STORE.get_or_init(|| Arc::new(Mutex::new(feather_webcore::StorageManager::new()))))
}

/// Opens pages' WebSockets.
pub(crate) struct Connector;

/// A socket whose connection is still being made (on its thread).
struct Pending {
    socket: Arc<Mutex<Option<Arc<WebSocket>>>>,
    closed: Arc<Mutex<Option<(u16, String)>>>,
}

impl Socket for Pending {
    fn send_text(&mut self, text: &str) {
        if let Some(s) = self.socket.lock().ok().and_then(|g| g.clone()) {
            s.send_text(text);
        }
    }

    fn send_binary(&mut self, bytes: &[u8]) {
        if let Some(s) = self.socket.lock().ok().and_then(|g| g.clone()) {
            s.send_binary(bytes);
        }
    }

    fn close(&mut self, code: u16, reason: &str) {
        match self.socket.lock().ok().and_then(|g| g.clone()) {
            Some(s) => {
                if !s.close(code, reason) {
                    s.abort();
                }
            }
            None => {
                if let Ok(mut c) = self.closed.lock() {
                    *c = Some((code, reason.to_string()));
                }
            }
        }
    }
}

impl Drop for Pending {
    fn drop(&mut self) {
        if let Some(s) = self.socket.lock().ok().and_then(|g| g.clone()) {
            s.abort();
        }
        if let Ok(mut c) = self.closed.lock() {
            *c = Some((1001, String::new()));
        }
    }
}

impl SocketConnector for Connector {
    fn connect(&self, url: &str, protocols: &[String], origin: &str, events: SocketEvents) -> Result<Box<dyn Socket>, String> {
        {
            let mut open = OPEN.lock().map_err(|_| "busy".to_string())?;
            if *open >= MAX_SOCKETS {
                return Err("too many WebSockets".into());
            }
            *open += 1;
        }
        let slot: Arc<Mutex<Option<Arc<WebSocket>>>> = Arc::new(Mutex::new(None));
        let closed: Arc<Mutex<Option<(u16, String)>>> = Arc::new(Mutex::new(None));
        let (url, protocols, origin) = (url.to_string(), protocols.to_vec(), origin.to_string());
        let (thread_slot, thread_closed) = (Arc::clone(&slot), Arc::clone(&closed));
        let spawned = std::thread::Builder::new()
            .name("feather-websocket".into())
            .stack_size(256 * 1024)
            .spawn(move || {
                run(&url, &protocols, &origin, &events, &thread_slot, &thread_closed);
                if let Ok(mut open) = OPEN.lock() {
                    *open = open.saturating_sub(1);
                }
            });
        if spawned.is_err() {
            if let Ok(mut open) = OPEN.lock() {
                *open = open.saturating_sub(1);
            }
            return Err("cannot start a thread".into());
        }
        Ok(Box::new(Pending { socket: slot, closed }))
    }
}

fn run(
    url: &str,
    protocols: &[String],
    origin: &str,
    events: &SocketEvents,
    slot: &Mutex<Option<Arc<WebSocket>>>,
    closed: &Mutex<Option<(u16, String)>>,
) {
    let socket = match WebSocket::connect(url, protocols, origin, &crate::Scripting::default().user_agent) {
        Ok(s) => Arc::new(s),
        Err(e) => {
            events.push(SocketEvent::Error(e.to_string()));
            events.push(SocketEvent::Close { code: 1006, reason: String::new(), clean: false });
            return;
        }
    };
    // The page closed (or went away) during the handshake.
    if closed.lock().ok().and_then(|c| c.clone()).is_some() {
        socket.abort();
        events.push(SocketEvent::Close { code: 1006, reason: String::new(), clean: false });
        return;
    }
    if !socket.protocol().is_empty() && !protocols.iter().any(|p| p == socket.protocol()) {
        socket.abort();
        events.push(SocketEvent::Error("the server chose a protocol not offered".into()));
        events.push(SocketEvent::Close { code: 1006, reason: String::new(), clean: false });
        return;
    }
    if let Ok(mut s) = slot.lock() {
        *s = Some(Arc::clone(&socket));
    }
    events.push(SocketEvent::Open { protocol: socket.protocol().to_string(), extensions: String::new() });
    loop {
        match socket.receive() {
            Ok(Message::Text(t)) => events.push(SocketEvent::Text(t)),
            Ok(Message::Binary(b)) => events.push(SocketEvent::Binary(b)),
            Ok(Message::Close { code, reason }) => {
                // Answer the server's close, then report it.
                socket.close(if code == 1005 { 0 } else { code }, &reason);
                events.push(SocketEvent::Close { code, reason, clean: true });
                break;
            }
            Err(e) => {
                events.push(SocketEvent::Error(e.to_string()));
                events.push(SocketEvent::Close { code: 1006, reason: String::new(), clean: false });
                break;
            }
        }
    }
    socket.abort();
    if let Ok(mut s) = slot.lock() {
        *s = None;
    }
}
