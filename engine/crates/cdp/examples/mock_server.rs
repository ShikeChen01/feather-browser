#![forbid(unsafe_code)]
//! Starts a loopback CDP server backed by [`MockBackend`] for manual or Node.js
//! `WebSocket` verification. Exits cleanly when stdin reaches EOF.

use std::io::{self, Read};
use std::sync::Arc;

use feather_cdp::{CdpServer, CdpServerConfig, JsonValue, MockBackend, TargetInfo};

fn main() -> io::Result<()> {
    let port: u16 = std::env::args()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);

    let backend = Arc::new(MockBackend::with_targets(vec![
        TargetInfo::page("page-1", "Mock Page", "http://127.0.0.1/"),
        TargetInfo::internal_ui("ui-toolbar", "Feather Toolbar", "feather://toolbar"),
    ]));

    let server = CdpServer::start(backend, CdpServerConfig::with_port(port))?;
    println!("PORT={}", server.port());
    println!("WS_URL={}", server.ws_browser_url());

    // Emit a synthetic event if any line arrives on stdin; exit cleanly on EOF.
    let mut buf = [0u8; 64];
    loop {
        match io::stdin().read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                let cmd = String::from_utf8_lossy(&buf[..n]);
                if let Some(target_id) = cmd.trim().strip_prefix("emit:") {
                    let _ = server.emit_event(
                        Some(target_id.trim()),
                        "Page.loadEventFired",
                        JsonValue::obj([("timestamp", JsonValue::Number(1.0))]),
                    );
                }
            }
            Err(_) => break,
        }
    }

    server.shutdown();
    Ok(())
}
