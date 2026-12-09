//! Opt-in loopback-only (`127.0.0.1`) HTTP JSON control server for automated
//! multi-tab benchmarking and side-by-side demo recording across both
//! **Feather Lite** (`--engine feather --native-ui`) and **Feather Full**
//! (`--engine webview2`).
//!
//! Disabled by default (`--control-port 0`). When enabled, accepts simple
//! loopback requests (`GET /state`, `POST /open?url=...`, `POST /select?index=N`,
//! `POST /close?index=N`, `POST /unload_others`, `POST /quit`) and routes them
//! cleanly onto the main `tao` event loop.

use std::io::{BufRead, BufReader, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use tao::event_loop::EventLoopProxy;

use crate::Ev;

#[derive(Debug)]
pub enum ControlRequest {
    State {
        reply: mpsc::SyncSender<String>,
    },
    Open {
        url: String,
        reply: mpsc::SyncSender<String>,
    },
    Select {
        index: usize,
        reply: mpsc::SyncSender<String>,
    },
    Close {
        index: usize,
        reply: mpsc::SyncSender<String>,
    },
    UnloadOthers {
        reply: mpsc::SyncSender<String>,
    },
    Quit {
        reply: mpsc::SyncSender<String>,
    },
}

pub fn start_control_server(port: u16, proxy: EventLoopProxy<Ev>) -> Result<SocketAddr, String> {
    let listener = TcpListener::bind(("127.0.0.1", port))
        .map_err(|e| format!("failed to bind --control-port 127.0.0.1:{port}: {e}"))?;
    let local_addr = listener
        .local_addr()
        .map_err(|e| format!("failed to read control server local addr: {e}"))?;

    thread::Builder::new()
        .name("feather-control".to_owned())
        .spawn(move || {
            for stream in listener.incoming().flatten() {
                let _ = handle_connection(stream, &proxy);
            }
        })
        .map_err(|e| format!("failed to spawn control server thread: {e}"))?;

    Ok(local_addr)
}

fn percent_decode(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3])
                && let Ok(val) = u8::from_str_radix(hex, 16)
            {
                out.push(val);
                i += 3;
                continue;
            }
        } else if bytes[i] == b'+' {
            out.push(b' ');
            i += 1;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn query_param(query: &str, key: &str) -> Option<String> {
    for pair in query.split('&') {
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        if k == key {
            return Some(percent_decode(v));
        }
    }
    None
}

fn send_http(mut stream: TcpStream, status: &str, body: &str) -> std::io::Result<()> {
    let header = format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(header.as_bytes())?;
    stream.write_all(body.as_bytes())?;
    stream.flush()
}

fn dispatch(
    proxy: &EventLoopProxy<Ev>,
    build: impl FnOnce(mpsc::SyncSender<String>) -> ControlRequest,
) -> Result<String, &'static str> {
    let (tx, rx) = mpsc::sync_channel(1);
    proxy
        .send_event(Ev::Control(build(tx)))
        .map_err(|_| "event loop closed")?;
    rx.recv_timeout(Duration::from_secs(20))
        .map_err(|_| "request timed out")
}

fn handle_connection(stream: TcpStream, proxy: &EventLoopProxy<Ev>) -> std::io::Result<()> {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut req_line = String::new();
    if reader.read_line(&mut req_line)? == 0 {
        return Ok(());
    }
    // Drain headers cleanly
    loop {
        let mut h = String::new();
        if reader.read_line(&mut h)? == 0 || h == "\r\n" || h == "\n" {
            break;
        }
    }

    let mut parts = req_line.split_whitespace();
    let _method = parts.next().unwrap_or("");
    let target = parts.next().unwrap_or("/");
    let (path, query) = target.split_once('?').unwrap_or((target, ""));

    let res = match path {
        "/state" => dispatch(proxy, |reply| ControlRequest::State { reply }),
        "/open" => {
            let url = query_param(query, "url").unwrap_or_else(|| "about:blank".to_owned());
            dispatch(proxy, |reply| ControlRequest::Open { url, reply })
        }
        "/select" => {
            let idx = query_param(query, "index")
                .and_then(|s| s.parse::<usize>().ok())
                .unwrap_or(0);
            dispatch(proxy, |reply| ControlRequest::Select { index: idx, reply })
        }
        "/close" => {
            let idx = query_param(query, "index")
                .and_then(|s| s.parse::<usize>().ok())
                .unwrap_or(0);
            dispatch(proxy, |reply| ControlRequest::Close { index: idx, reply })
        }
        "/unload_others" => dispatch(proxy, |reply| ControlRequest::UnloadOthers { reply }),
        "/quit" => dispatch(proxy, |reply| ControlRequest::Quit { reply }),
        _ => return send_http(stream, "404 Not Found", r#"{"error":"not found"}"#),
    };

    match res {
        Ok(body) => send_http(stream, "200 OK", &body),
        Err(err) => send_http(
            stream,
            "500 Internal Server Error",
            &format!(r#"{{"error":"{err}"}}"#),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_percent_encoded_urls() {
        let q = "url=https%3A%2F%2Fhtml.duckduckgo.com%2Fhtml%2F%3Fq%3Drust+browser&extra=1";
        assert_eq!(
            query_param(q, "url").as_deref(),
            Some("https://html.duckduckgo.com/html/?q=rust browser")
        );
        assert_eq!(query_param(q, "extra").as_deref(), Some("1"));
        assert_eq!(query_param(q, "missing"), None);
    }
}
