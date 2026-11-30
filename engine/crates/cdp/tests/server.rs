#![forbid(unsafe_code)]

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::Arc;
use std::time::{Duration, Instant};

use feather_cdp::ws::{
    Opcode, WsFrame, WsMessage, compute_accept_key, read_frame, read_message, write_frame,
};
use feather_cdp::{
    CdpServer, CdpServerConfig, JsonValue, MockBackend, TargetInfo, error_code,
};

struct RawHttpReply {
    status: u16,
    headers: Vec<(String, String)>,
    body: String,
}

impl RawHttpReply {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

fn http_request(addr: SocketAddr, method: &str, target: &str, host: &str) -> RawHttpReply {
    http_request_with(addr, method, target, host, "")
}

/// Like [`http_request`], with `extra` (CRLF-terminated header lines) added.
fn http_request_with(
    addr: SocketAddr,
    method: &str,
    target: &str,
    host: &str,
    extra: &str,
) -> RawHttpReply {
    let mut stream = TcpStream::connect(addr).expect("connect loopback");
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .expect("set read timeout");
    let raw = format!(
        "{method} {target} HTTP/1.1\r\nHost: {host}\r\n{extra}Connection: close\r\n\r\n"
    );
    stream.write_all(raw.as_bytes()).expect("write request");
    stream.flush().expect("flush");

    let mut resp_bytes = Vec::new();
    stream.read_to_end(&mut resp_bytes).expect("read response");
    let resp_str = String::from_utf8(resp_bytes).expect("utf8 response");
    let (head, body) = resp_str.split_once("\r\n\r\n").expect("http header split");
    let mut lines = head.split("\r\n");
    let status_line = lines.next().expect("status line");
    let status: u16 = status_line
        .split_whitespace()
        .nth(1)
        .expect("status code")
        .parse()
        .expect("numeric status");

    let mut headers = Vec::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            headers.push((k.trim().to_owned(), v.trim().to_owned()));
        }
    }

    RawHttpReply {
        status,
        headers,
        body: body.to_owned(),
    }
}

struct TestWsClient {
    reader: BufReader<TcpStream>,
    writer: TcpStream,
    next_id: i64,
}

impl TestWsClient {
    fn connect(addr: SocketAddr, path: &str) -> Self {
        let stream = TcpStream::connect(addr).expect("connect ws");
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .expect("read timeout");
        stream
            .set_write_timeout(Some(Duration::from_secs(5)))
            .expect("write timeout");
        let mut writer = stream.try_clone().expect("clone stream");
        let mut reader = BufReader::new(stream);

        let key = "dGhlIHNhbXBsZSBub25jZQ==";
        let req = format!(
            "GET {path} HTTP/1.1\r\n\
             Host: 127.0.0.1:{}\r\n\
             Upgrade: websocket\r\n\
             Connection: Upgrade\r\n\
             Sec-WebSocket-Key: {key}\r\n\
             Sec-WebSocket-Version: 13\r\n\
             \r\n",
            addr.port()
        );
        writer.write_all(req.as_bytes()).expect("write ws upgrade");
        writer.flush().expect("flush ws upgrade");

        let mut status_line = String::new();
        reader.read_line(&mut status_line).expect("read 101 status");
        assert!(
            status_line.starts_with("HTTP/1.1 101 "),
            "expected 101 Switching Protocols, got: {status_line:?}"
        );

        let mut accept_header = None;
        loop {
            let mut line = String::new();
            reader.read_line(&mut line).expect("read header line");
            if line == "\r\n" || line.is_empty() {
                break;
            }
            if let Some((k, v)) = line.trim_end_matches("\r\n").split_once(':')
                && k.eq_ignore_ascii_case("Sec-WebSocket-Accept")
            {
                accept_header = Some(v.trim().to_owned());
            }
        }
        assert_eq!(
            accept_header.as_deref(),
            Some(compute_accept_key(key).as_str()),
            "Sec-WebSocket-Accept mismatch"
        );

        Self {
            reader,
            writer,
            next_id: 1,
        }
    }

    fn send_raw_text(&mut self, text: &str) {
        let mask = [0x12, 0x34, 0x56, 0x78];
        write_frame(
            &mut self.writer,
            Opcode::Text,
            true,
            text.as_bytes(),
            Some(mask),
        )
        .expect("write ws text");
    }

    fn send_command(
        &mut self,
        method: &str,
        params: JsonValue,
        session_id: Option<&str>,
    ) -> (i64, JsonValue) {
        let id = self.next_id;
        self.next_id += 1;
        let mut msg = JsonValue::obj([
            ("id", JsonValue::from(id)),
            ("method", JsonValue::from(method)),
            ("params", params),
        ]);
        if let Some(sid) = session_id {
            msg.set("sessionId", JsonValue::from(sid));
        }
        self.send_raw_text(&msg.to_json_string());
        let reply = self.recv_json();
        (id, reply)
    }

    fn recv_json(&mut self) -> JsonValue {
        let msg = read_message(&mut self.reader, false, 1024 * 1024, 1024 * 1024, None, |_| {
            Ok(())
        })
        .expect("read ws message");
        match msg {
            WsMessage::Text(text) => JsonValue::parse(&text).expect("valid json from server"),
            other => panic!("expected text message, got {other:?}"),
        }
    }

    fn recv_frame(&mut self) -> WsFrame {
        read_frame(&mut self.reader, false, 1024 * 1024, None).expect("read raw ws frame")
    }
}

#[test]
fn http_discovery_endpoints_and_security_filters() {
    let backend = Arc::new(MockBackend::with_targets(vec![
        TargetInfo::page("page-1", "Home", "https://example.com/"),
        TargetInfo::internal_ui("toolbar-1", "Feather Toolbar", "feather://toolbar"),
    ]));
    let server = CdpServer::start(backend, CdpServerConfig::default()).expect("start cdp server");
    let addr = server.addr();
    let host = format!("127.0.0.1:{}", server.port());

    // 1. GET /json/version
    let ver_resp = http_request(addr, "GET", "/json/version", &host);
    assert_eq!(ver_resp.status, 200);
    assert_eq!(
        ver_resp.header("Content-Type"),
        Some("application/json; charset=UTF-8")
    );
    assert_eq!(ver_resp.header("Cache-Control"), Some("no-cache"));
    let ver = JsonValue::parse(&ver_resp.body).expect("version json");
    assert_eq!(
        ver.get("Protocol-Version").and_then(JsonValue::as_str),
        Some("1.3")
    );
    assert_eq!(
        ver.get("webSocketDebuggerUrl").and_then(JsonValue::as_str),
        Some(server.ws_browser_url().as_str())
    );
    assert!(ver.get("Browser").and_then(JsonValue::as_str).is_some());
    assert!(ver.get("User-Agent").and_then(JsonValue::as_str).is_some());
    assert!(ver.get("V8-Version").and_then(JsonValue::as_str).is_some());
    assert!(
        ver.get("WebKit-Version")
            .and_then(JsonValue::as_str)
            .is_some()
    );

    // 2. GET /json and GET /json/list must hide internal toolbar target
    for endpoint in ["/json", "/json/list"] {
        let resp = http_request(addr, "GET", endpoint, &host);
        assert_eq!(resp.status, 200);
        let list = JsonValue::parse(&resp.body).expect("list json");
        let items = list.as_array().expect("json array");
        assert_eq!(items.len(), 1);
        assert_eq!(
            items[0].get("id").and_then(JsonValue::as_str),
            Some("page-1")
        );
        assert_eq!(
            items[0]
                .get("webSocketDebuggerUrl")
                .and_then(JsonValue::as_str),
            Some(format!("ws://127.0.0.1:{}/devtools/page/page-1", server.port()).as_str())
        );
    }

    // 3. /json/new opens a target, so only PUT is accepted (as in Chrome):
    //    a cross-site page can make a GET without an Origin header.
    for method in ["GET", "POST"] {
        let refused = http_request(addr, method, "/json/new?https://feather.test/evil", &host);
        assert_eq!(refused.status, 405, "{method} /json/new must be refused");
        assert_eq!(refused.header("Allow"), Some("PUT"));
    }
    let list_now = JsonValue::parse(&http_request(addr, "GET", "/json/list", &host).body)
        .expect("list json");
    assert_eq!(list_now.as_array().map(<[JsonValue]>::len), Some(1), "GET must not open a target");

    let new_get = http_request(addr, "PUT", "/json/new?https://feather.test/a", &host);
    assert_eq!(new_get.status, 200);
    let created_get = JsonValue::parse(&new_get.body).expect("created json");
    let created_get_id = created_get
        .get("id")
        .and_then(JsonValue::as_str)
        .expect("id")
        .to_owned();
    assert_eq!(
        created_get.get("url").and_then(JsonValue::as_str),
        Some("https://feather.test/a")
    );

    let new_put = http_request(
        addr,
        "PUT",
        "/json/new?http://127.0.0.1:8080/?created-over-http",
        &host,
    );
    assert_eq!(new_put.status, 200);
    let created_put = JsonValue::parse(&new_put.body).expect("created put json");
    let created_put_id = created_put
        .get("id")
        .and_then(JsonValue::as_str)
        .expect("id")
        .to_owned();
    assert_eq!(
        created_put.get("url").and_then(JsonValue::as_str),
        Some("http://127.0.0.1:8080/?created-over-http")
    );

    // 4. GET /json/close/<id>
    let close_ok = http_request(addr, "GET", &format!("/json/close/{created_get_id}"), &host);
    assert_eq!(close_ok.status, 200);
    let close_again = http_request(addr, "GET", &format!("/json/close/{created_get_id}"), &host);
    assert_eq!(close_again.status, 404);
    // Attempting to close internal UI target must fail with 404.
    let close_internal = http_request(addr, "GET", "/json/close/toolbar-1", &host);
    assert_eq!(close_internal.status, 404);

    // Verify list now has page-1 + created_put_id.
    let list_after = JsonValue::parse(&http_request(addr, "GET", "/json/list", &host).body)
        .expect("list after");
    let ids: Vec<&str> = list_after
        .as_array()
        .expect("array")
        .iter()
        .filter_map(|t| t.get("id").and_then(JsonValue::as_str))
        .collect();
    assert_eq!(ids, vec!["page-1", created_put_id.as_str()]);

    // 5. GET /json/protocol
    let proto_resp = http_request(addr, "GET", "/json/protocol", &host);
    assert_eq!(proto_resp.status, 200);
    let proto = JsonValue::parse(&proto_resp.body).expect("protocol json");
    assert_eq!(
        proto
            .get("version")
            .and_then(|v| v.get("major"))
            .and_then(JsonValue::as_str),
        Some("1")
    );
    assert!(
        !proto
            .get("domains")
            .and_then(JsonValue::as_array)
            .expect("domains")
            .is_empty()
    );

    // 6. DNS rebinding attack with non-loopback Host header rejected with 403.
    let rebind = http_request(
        addr,
        "GET",
        "/json/version",
        &format!("evil.example:{}", server.port()),
    );
    assert_eq!(rebind.status, 403);

    server.shutdown();
}

#[test]
fn browser_ws_flattened_sessions_events_and_errors() {
    let backend = Arc::new(MockBackend::with_targets(vec![
        TargetInfo::page("page-1", "Initial", "about:blank"),
        TargetInfo::internal_ui("ui-1", "Toolbar", "feather://toolbar"),
    ]));
    let server =
        CdpServer::start(Arc::clone(&backend) as Arc<_>, CdpServerConfig::default())
            .expect("start server");

    let ws_path = format!("/devtools/browser/{}", server.browser_id());
    let mut ws = TestWsClient::connect(server.addr(), &ws_path);

    // Browser.getVersion
    let (id, reply) = ws.send_command("Browser.getVersion", JsonValue::empty_object(), None);
    assert_eq!(reply.get("id").and_then(JsonValue::as_i64), Some(id));
    assert_eq!(
        reply
            .get("result")
            .and_then(|r| r.get("protocolVersion"))
            .and_then(JsonValue::as_str),
        Some("1.3")
    );

    // Target.getTargets hides ui-1
    let (_, targets_reply) = ws.send_command("Target.getTargets", JsonValue::empty_object(), None);
    let infos = targets_reply
        .get("result")
        .and_then(|r| r.get("targetInfos"))
        .and_then(JsonValue::as_array)
        .expect("targetInfos");
    assert_eq!(infos.len(), 1);
    assert_eq!(
        infos[0].get("targetId").and_then(JsonValue::as_str),
        Some("page-1")
    );

    // Target.createTarget
    let (_, create_reply) = ws.send_command(
        "Target.createTarget",
        JsonValue::obj([("url", JsonValue::from("https://example.test/start"))]),
        None,
    );
    let target_id = create_reply
        .get("result")
        .and_then(|r| r.get("targetId"))
        .and_then(JsonValue::as_str)
        .expect("targetId")
        .to_owned();

    // Target.attachToTarget { flatten: true }
    let (_, attach_reply) = ws.send_command(
        "Target.attachToTarget",
        JsonValue::obj([
            ("targetId", JsonValue::from(target_id.as_str())),
            ("flatten", JsonValue::Bool(true)),
        ]),
        None,
    );
    let session_id = attach_reply
        .get("result")
        .and_then(|r| r.get("sessionId"))
        .and_then(JsonValue::as_str)
        .expect("sessionId")
        .to_owned();

    // Attaching to hidden internal target must fail with -32000.
    let (_, bad_attach) = ws.send_command(
        "Target.attachToTarget",
        JsonValue::obj([
            ("targetId", JsonValue::from("ui-1")),
            ("flatten", JsonValue::Bool(true)),
        ]),
        None,
    );
    assert_eq!(
        bad_attach
            .get("error")
            .and_then(|e| e.get("code"))
            .and_then(JsonValue::as_i64),
        Some(error_code::SERVER_ERROR)
    );

    // Route Page.navigate with sessionId
    let (nav_id, nav_reply) = ws.send_command(
        "Page.navigate",
        JsonValue::obj([("url", JsonValue::from("https://example.test/navigated"))]),
        Some(&session_id),
    );
    assert_eq!(nav_reply.get("id").and_then(JsonValue::as_i64), Some(nav_id));
    assert_eq!(
        nav_reply.get("sessionId").and_then(JsonValue::as_str),
        Some(session_id.as_str())
    );
    assert_eq!(
        nav_reply
            .get("result")
            .and_then(|r| r.get("frameId"))
            .and_then(JsonValue::as_str),
        Some(target_id.as_str())
    );

    // Route Runtime.evaluate with sessionId
    let (_, eval_reply) = ws.send_command(
        "Runtime.evaluate",
        JsonValue::obj([("expression", JsonValue::from("location.href"))]),
        Some(&session_id),
    );
    assert_eq!(
        eval_reply
            .get("result")
            .and_then(|r| r.get("result"))
            .and_then(|r| r.get("value"))
            .and_then(JsonValue::as_str),
        Some("https://example.test/navigated")
    );

    // Push asynchronous Page.loadEventFired and verify matching sessionId
    let sent = server.emit_event(
        Some(&target_id),
        "Page.loadEventFired",
        JsonValue::obj([("timestamp", JsonValue::Number(42.25))]),
    );
    assert_eq!(sent, 1);
    let event = ws.recv_json();
    assert!(event.get("id").is_none(), "events must not carry an id");
    assert_eq!(
        event.get("method").and_then(JsonValue::as_str),
        Some("Page.loadEventFired")
    );
    assert_eq!(
        event.get("sessionId").and_then(JsonValue::as_str),
        Some(session_id.as_str())
    );
    assert_eq!(
        event
            .get("params")
            .and_then(|p| p.get("timestamp"))
            .and_then(JsonValue::as_f64),
        Some(42.25)
    );

    // Unknown method returns -32601
    let (_, unknown) = ws.send_command(
        "NonExistent.method",
        JsonValue::empty_object(),
        Some(&session_id),
    );
    assert_eq!(
        unknown
            .get("error")
            .and_then(|e| e.get("code"))
            .and_then(JsonValue::as_i64),
        Some(error_code::METHOD_NOT_FOUND)
    );
    assert_eq!(
        unknown.get("sessionId").and_then(JsonValue::as_str),
        Some(session_id.as_str())
    );

    // Fragmented client text frame + interleaved Ping->Pong over live TCP
    let mask = [0xDE, 0xAD, 0xBE, 0xEF];
    write_frame(
        &mut ws.writer,
        Opcode::Text,
        false,
        br#"{"id":999,"method":"#,
        Some(mask),
    )
    .expect("frag 1");
    write_frame(&mut ws.writer, Opcode::Ping, true, b"alive?", Some(mask)).expect("ping");
    write_frame(
        &mut ws.writer,
        Opcode::Continuation,
        true,
        br#""Browser.getVersion","params":{}}"#,
        Some(mask),
    )
    .expect("frag 2");

    let pong = ws.recv_frame();
    assert_eq!(pong.opcode, Opcode::Pong);
    assert_eq!(pong.payload, b"alive?");

    let frag_reply = ws.recv_json();
    assert_eq!(frag_reply.get("id").and_then(JsonValue::as_i64), Some(999));

    // Target.detachFromTarget + Target.closeTarget
    let (_, detach) = ws.send_command(
        "Target.detachFromTarget",
        JsonValue::obj([("sessionId", JsonValue::from(session_id.as_str()))]),
        None,
    );
    assert!(detach.get("result").is_some());

    // After detaching, command on old sessionId fails with -32000.
    let (_, stale) = ws.send_command(
        "Page.reload",
        JsonValue::empty_object(),
        Some(&session_id),
    );
    assert_eq!(
        stale
            .get("error")
            .and_then(|e| e.get("code"))
            .and_then(JsonValue::as_i64),
        Some(error_code::SERVER_ERROR)
    );

    let (_, close_target) = ws.send_command(
        "Target.closeTarget",
        JsonValue::obj([("targetId", JsonValue::from(target_id.as_str()))]),
        None,
    );
    assert_eq!(
        close_target
            .get("result")
            .and_then(|r| r.get("success"))
            .and_then(JsonValue::as_bool),
        Some(true)
    );

    // Browser.close notifies backend
    let (_, close_browser) = ws.send_command("Browser.close", JsonValue::empty_object(), None);
    assert!(close_browser.get("result").is_some());
    assert!(backend.browser_closed());

    // RFC 6455 Close handshake echoes Close frame
    write_frame(
        &mut ws.writer,
        Opcode::Close,
        true,
        &1000u16.to_be_bytes(),
        Some(mask),
    )
    .expect("send close");
    let echoed_close = ws.recv_frame();
    assert_eq!(echoed_close.opcode, Opcode::Close);
    assert_eq!(&echoed_close.payload[..2], &1000u16.to_be_bytes());

    server.shutdown();
}

#[test]
fn direct_page_ws_commands_and_event_push() {
    let backend = Arc::new(MockBackend::with_targets(vec![TargetInfo::page(
        "tab-42",
        "Test Tab",
        "https://feather.dev/",
    )]));
    let server = CdpServer::start(backend, CdpServerConfig::default()).expect("start server");

    let mut page_ws = TestWsClient::connect(server.addr(), "/devtools/page/tab-42");

    let (id, eval) = page_ws.send_command(
        "Runtime.evaluate",
        JsonValue::obj([("expression", JsonValue::from("1 + 1"))]),
        None,
    );
    assert_eq!(eval.get("id").and_then(JsonValue::as_i64), Some(id));
    assert!(eval.get("sessionId").is_none());
    assert_eq!(
        eval.get("result")
            .and_then(|r| r.get("result"))
            .and_then(|r| r.get("value"))
            .and_then(JsonValue::as_i64),
        Some(2)
    );

    // Push event via EventSink directly to page socket (no sessionId)
    let sink = server.event_sink();
    let count = sink.emit_event(
        Some("tab-42"),
        "Page.loadEventFired",
        JsonValue::obj([("timestamp", JsonValue::Number(9.5))]),
    );
    assert_eq!(count, 1);

    let event = page_ws.recv_json();
    assert!(event.get("id").is_none());
    assert!(event.get("sessionId").is_none());
    assert_eq!(
        event.get("method").and_then(JsonValue::as_str),
        Some("Page.loadEventFired")
    );

    server.shutdown();
}

#[test]
fn oversize_ws_frame_rejected_with_1009_and_graceful_shutdown_joins_idle_clients() {
    let backend = Arc::new(MockBackend::new());
    let config = CdpServerConfig {
        max_frame_bytes: 2048,
        max_message_bytes: 2048,
        ..CdpServerConfig::default()
    };
    let server = CdpServer::start(backend, config).expect("start server");
    let addr = server.addr();

    // Client 1: sends an oversize frame header claiming 100 KiB.
    let mut hostile = TestWsClient::connect(addr, "/devtools/page/page-1");
    let mut bad_hdr = vec![0x81, 0x80 | 127];
    bad_hdr.extend_from_slice(&(100_000u64).to_be_bytes());
    bad_hdr.extend_from_slice(&[1, 2, 3, 4]);
    hostile.writer.write_all(&bad_hdr).expect("write hostile");
    hostile.writer.flush().expect("flush");
    let close_frame = hostile.recv_frame();
    assert_eq!(close_frame.opcode, Opcode::Close);
    assert_eq!(
        u16::from_be_bytes([close_frame.payload[0], close_frame.payload[1]]),
        1009
    );
    drop(hostile);

    // Clients 2 & 3: stay open & completely idle while server shuts down.
    let _idle_browser = TestWsClient::connect(addr, &format!("/devtools/browser/{}", server.browser_id()));
    let _idle_page = TestWsClient::connect(addr, "/devtools/page/page-1");

    let start = Instant::now();
    server.shutdown();
    let elapsed = start.elapsed();
    assert!(
        elapsed < Duration::from_secs(2),
        "shutdown took too long with idle WS clients: {elapsed:?}"
    );

    // Listener must be closed after shutdown.
    assert!(
        TcpStream::connect_timeout(&addr, Duration::from_millis(200)).is_err(),
        "expected TCP listener to be closed after shutdown"
    );
}

#[test]
fn multiplexed_sessions_and_broadcast_to_page_and_browser_sockets() {
    let backend = Arc::new(MockBackend::with_targets(vec![
        TargetInfo::page("tab-a", "A", "https://a.test/"),
        TargetInfo::page("tab-b", "B", "https://b.test/"),
    ]));
    let server = CdpServer::start(backend, CdpServerConfig::default()).expect("start server");

    let mut browser_ws =
        TestWsClient::connect(server.addr(), &format!("/devtools/browser/{}", server.browser_id()));
    let mut page_a_ws = TestWsClient::connect(server.addr(), "/devtools/page/tab-a");

    // Attach both targets as flattened sessions on the same browser socket.
    let (_, a_att) = browser_ws.send_command(
        "Target.attachToTarget",
        JsonValue::obj([
            ("targetId", JsonValue::from("tab-a")),
            ("flatten", JsonValue::Bool(true)),
        ]),
        None,
    );
    let sess_a = a_att
        .get("result")
        .and_then(|r| r.get("sessionId"))
        .and_then(JsonValue::as_str)
        .expect("sess_a")
        .to_owned();

    let (_, b_att) = browser_ws.send_command(
        "Target.attachToTarget",
        JsonValue::obj([
            ("targetId", JsonValue::from("tab-b")),
            ("flatten", JsonValue::Bool(true)),
        ]),
        None,
    );
    let sess_b = b_att
        .get("result")
        .and_then(|r| r.get("sessionId"))
        .and_then(JsonValue::as_str)
        .expect("sess_b")
        .to_owned();
    assert_ne!(sess_a, sess_b);

    // Commands route to each target independently.
    let (_, eval_a) = browser_ws.send_command(
        "Runtime.evaluate",
        JsonValue::obj([("expression", JsonValue::from("location.href"))]),
        Some(&sess_a),
    );
    let (_, eval_b) = browser_ws.send_command(
        "Runtime.evaluate",
        JsonValue::obj([("expression", JsonValue::from("location.href"))]),
        Some(&sess_b),
    );
    assert_eq!(
        eval_a
            .get("result")
            .and_then(|r| r.get("result"))
            .and_then(|r| r.get("value"))
            .and_then(JsonValue::as_str),
        Some("https://a.test/")
    );
    assert_eq!(
        eval_b
            .get("result")
            .and_then(|r| r.get("result"))
            .and_then(|r| r.get("value"))
            .and_then(JsonValue::as_str),
        Some("https://b.test/")
    );

    // Event emitted for tab-a reaches BOTH direct page socket (no sessionId)
    // AND browser socket (with sess_a only).
    let delivered = server.emit_event(
        Some("tab-a"),
        "Page.loadEventFired",
        JsonValue::obj([("timestamp", JsonValue::Number(7.0))]),
    );
    assert_eq!(delivered, 2);

    let ev_browser = browser_ws.recv_json();
    assert_eq!(
        ev_browser.get("sessionId").and_then(JsonValue::as_str),
        Some(sess_a.as_str())
    );
    assert_eq!(
        ev_browser.get("method").and_then(JsonValue::as_str),
        Some("Page.loadEventFired")
    );

    let ev_page = page_a_ws.recv_json();
    assert!(ev_page.get("sessionId").is_none());
    assert_eq!(
        ev_page.get("method").and_then(JsonValue::as_str),
        Some("Page.loadEventFired")
    );

    server.shutdown();
}

#[test]
fn ws_upgrade_rejects_dns_rebinding_and_enforces_connection_cap() {
    let backend = Arc::new(MockBackend::new());
    let config = CdpServerConfig {
        max_connections: 2,
        ..CdpServerConfig::default()
    };
    let server = CdpServer::start(backend, config).expect("start server");
    let addr = server.addr();

    // Non-loopback Host header on WebSocket upgrade rejected with 403.
    let mut s = TcpStream::connect(addr).expect("connect");
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let req = format!(
        "GET /devtools/browser/{} HTTP/1.1\r\n\
         Host: evil.attacker:{}\r\n\
         Upgrade: websocket\r\n\
         Connection: Upgrade\r\n\
         Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\
         Sec-WebSocket-Version: 13\r\n\r\n",
        server.browser_id(),
        server.port()
    );
    s.write_all(req.as_bytes()).unwrap();
    let mut raw = String::new();
    s.read_to_string(&mut raw).unwrap();
    assert!(
        raw.starts_with("HTTP/1.1 403 "),
        "expected 403 on evil WS Host, got: {raw:?}"
    );
    drop(s);

    // Fill max_connections = 2 with live WebSocket clients.
    let _c1 = TestWsClient::connect(addr, "/devtools/page/page-1");
    let _c2 = TestWsClient::connect(addr, "/devtools/page/page-1");

    // 3rd concurrent connection must receive 503 Service Unavailable.
    let host = format!("127.0.0.1:{}", server.port());
    let capped = http_request(addr, "GET", "/json/version", &host);
    assert_eq!(capped.status, 503);

    server.shutdown();
}

/// Sends a WebSocket upgrade for `path` with `extra` header lines and returns
/// the response's status code.
fn ws_upgrade_status(addr: SocketAddr, path: &str, extra: &str) -> u16 {
    let mut s = TcpStream::connect(addr).expect("connect");
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let req = format!(
        "GET {path} HTTP/1.1\r\n\
         Host: 127.0.0.1:{}\r\n\
         Upgrade: websocket\r\n\
         Connection: Upgrade\r\n\
         Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\
         Sec-WebSocket-Version: 13\r\n\
         {extra}\r\n",
        addr.port()
    );
    s.write_all(req.as_bytes()).unwrap();
    let mut status_line = String::new();
    BufReader::new(s).read_line(&mut status_line).unwrap();
    status_line
        .split_whitespace()
        .nth(1)
        .and_then(|code| code.parse().ok())
        .expect("status code")
}

#[test]
fn foreign_origin_refused_on_ws_upgrade_and_json_endpoints() {
    let page = || {
        Arc::new(MockBackend::with_targets(vec![TargetInfo::page(
            "page-1",
            "Home",
            "https://example.com/",
        )]))
    };
    let server = CdpServer::start(page(), CdpServerConfig::default()).expect("start server");
    let addr = server.addr();
    let host = format!("127.0.0.1:{}", server.port());
    let browser_path = format!("/devtools/browser/{}", server.browser_id());

    // A web page always sends Origin; with the default empty allow-list every
    // such request is refused, HTTP and WebSocket alike.
    for origin in ["https://evil.example", "http://127.0.0.1:8000", "null"] {
        let extra = format!("Origin: {origin}\r\n");
        for endpoint in ["/json/version", "/json", "/json/list", "/json/protocol"] {
            let resp = http_request_with(addr, "GET", endpoint, &host, &extra);
            assert_eq!(resp.status, 403, "{endpoint} from {origin}");
        }
        let resp = http_request_with(addr, "PUT", "/json/new?about:blank", &host, &extra);
        assert_eq!(resp.status, 403, "/json/new from {origin}");
        let resp = http_request_with(addr, "GET", "/json/close/page-1", &host, &extra);
        assert_eq!(resp.status, 403, "/json/close from {origin}");
        assert_eq!(ws_upgrade_status(addr, "/devtools/page/page-1", &extra), 403);
        assert_eq!(ws_upgrade_status(addr, &browser_path, &extra), 403);
    }
    // Two Origin headers are refused as malformed.
    let twice = "Origin: http://a.example\r\nOrigin: http://b.example\r\n";
    assert_eq!(http_request_with(addr, "GET", "/json/version", &host, twice).status, 400);

    // Nothing was opened or closed, and clients without Origin still work.
    let list = JsonValue::parse(&http_request(addr, "GET", "/json/list", &host).body)
        .expect("list json");
    assert_eq!(list.as_array().map(<[JsonValue]>::len), Some(1));
    assert_eq!(ws_upgrade_status(addr, "/devtools/page/page-1", ""), 101);
    assert_eq!(ws_upgrade_status(addr, &browser_path, ""), 101);
    server.shutdown();

    // An allow-listed origin is accepted (case-insensitively, a trailing '/'
    // in the configuration ignored); others still are not.
    let config = CdpServerConfig {
        allowed_origins: vec!["http://localhost:3000/".to_owned()],
        ..CdpServerConfig::default()
    };
    let server = CdpServer::start(page(), config).expect("start server");
    let addr = server.addr();
    let host = format!("127.0.0.1:{}", server.port());
    let good = "Origin: http://LOCALHOST:3000\r\n";
    let bad = "Origin: http://localhost:3001\r\n";
    assert_eq!(http_request_with(addr, "GET", "/json/version", &host, good).status, 200);
    assert_eq!(http_request_with(addr, "GET", "/json/version", &host, bad).status, 403);
    assert_eq!(ws_upgrade_status(addr, "/devtools/page/page-1", good), 101);
    assert_eq!(ws_upgrade_status(addr, "/devtools/page/page-1", bad), 403);
    server.shutdown();

    // "*" allows every origin, as `--remote-allow-origins=*` does.
    let config = CdpServerConfig {
        allowed_origins: vec!["*".to_owned()],
        ..CdpServerConfig::default()
    };
    let server = CdpServer::start(page(), config).expect("start server");
    let host = format!("127.0.0.1:{}", server.port());
    let any = "Origin: https://anything.example\r\n";
    assert_eq!(
        http_request_with(server.addr(), "GET", "/json/version", &host, any).status,
        200
    );
    server.shutdown();
}

#[test]
fn browser_ids_are_random_uuid_v4() {
    let a = CdpServer::start(Arc::new(MockBackend::new()), CdpServerConfig::default())
        .expect("start server");
    let b = CdpServer::start(Arc::new(MockBackend::new()), CdpServerConfig::default())
        .expect("start server");
    for id in [a.browser_id(), b.browser_id()] {
        let bytes = id.as_bytes();
        assert_eq!(bytes.len(), 36, "{id}");
        for (i, &c) in bytes.iter().enumerate() {
            if matches!(i, 8 | 13 | 18 | 23) {
                assert_eq!(c, b'-', "{id}");
            } else {
                assert!(c.is_ascii_digit() || (b'a'..=b'f').contains(&c), "{id}");
            }
        }
        assert_eq!(bytes[14], b'4', "version nibble in {id}");
        assert!(matches!(bytes[19], b'8' | b'9' | b'a' | b'b'), "variant in {id}");
    }
    assert_ne!(a.browser_id(), b.browser_id());
    a.shutdown();
    b.shutdown();
}

#[test]
fn malformed_json_rpc_returns_standard_errors_without_closing_socket() {
    let backend = Arc::new(MockBackend::new());
    let server = CdpServer::start(backend, CdpServerConfig::default()).expect("start server");
    let mut ws = TestWsClient::connect(server.addr(), "/devtools/page/page-1");

    // 1. Parse error (-32700)
    ws.send_raw_text("{not valid json");
    let e1 = ws.recv_json();
    assert_eq!(
        e1.get("error")
            .and_then(|e| e.get("code"))
            .and_then(JsonValue::as_i64),
        Some(error_code::PARSE_ERROR)
    );

    // 2. Invalid request (-32600): missing method
    ws.send_raw_text(r#"{"id":10}"#);
    let e2 = ws.recv_json();
    assert_eq!(e2.get("id").and_then(JsonValue::as_i64), Some(10));
    assert_eq!(
        e2.get("error")
            .and_then(|e| e.get("code"))
            .and_then(JsonValue::as_i64),
        Some(error_code::INVALID_REQUEST)
    );

    // 3. Invalid params (-32602): params is an array instead of an object
    ws.send_raw_text(r#"{"id":11,"method":"Page.enable","params":[1,2,3]}"#);
    let e3 = ws.recv_json();
    assert_eq!(e3.get("id").and_then(JsonValue::as_i64), Some(11));
    assert_eq!(
        e3.get("error")
            .and_then(|e| e.get("code"))
            .and_then(JsonValue::as_i64),
        Some(error_code::INVALID_PARAMS)
    );

    // 4. Socket remains healthy for subsequent valid commands!
    let (id, ok) = ws.send_command("Page.enable", JsonValue::empty_object(), None);
    assert_eq!(ok.get("id").and_then(JsonValue::as_i64), Some(id));
    assert!(ok.get("result").is_some());

    server.shutdown();
}
