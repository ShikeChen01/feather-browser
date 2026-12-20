//! WebSockets against a small RFC 6455 echo server running inside the
//! test (the handshake, text and binary messages, both closing
//! handshakes).

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::thread;

use feather_net::{Message, WebSocket, WebSocketError};

fn sha1(data: &[u8]) -> [u8; 20] {
    let mut h: [u32; 5] = [0x67452301, 0xEFCDAB89, 0x98BADCFE, 0x10325476, 0xC3D2E1F0];
    let mut msg = data.to_vec();
    let bits = (data.len() as u64) * 8;
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bits.to_be_bytes());
    for block in msg.chunks(64) {
        let mut w = [0u32; 80];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                block[4 * i],
                block[4 * i + 1],
                block[4 * i + 2],
                block[4 * i + 3],
            ]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let [mut a, mut b, mut c, mut d, mut e] = h;
        for (i, wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | (!b & d), 0x5A827999),
                20..=39 => (b ^ c ^ d, 0x6ED9EBA1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1BBCDC),
                _ => (b ^ c ^ d, 0xCA62C1D6),
            };
            let t = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(*wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = t;
        }
        for (x, y) in h.iter_mut().zip([a, b, c, d, e]) {
            *x = x.wrapping_add(y);
        }
    }
    let mut out = [0u8; 20];
    for (i, v) in h.iter().enumerate() {
        out[4 * i..4 * i + 4].copy_from_slice(&v.to_be_bytes());
    }
    out
}

fn base64(data: &[u8]) -> String {
    const A: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for c in data.chunks(3) {
        let n = (u32::from(c[0]) << 16)
            | (u32::from(*c.get(1).unwrap_or(&0)) << 8)
            | u32::from(*c.get(2).unwrap_or(&0));
        out.push(A[(n >> 18) as usize & 63] as char);
        out.push(A[(n >> 12) as usize & 63] as char);
        out.push(if c.len() > 1 {
            A[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if c.len() > 2 {
            A[n as usize & 63] as char
        } else {
            '='
        });
    }
    out
}

fn read_frame(s: &mut TcpStream) -> Option<(u8, Vec<u8>)> {
    let mut head = [0u8; 2];
    s.read_exact(&mut head).ok()?;
    let op = head[0] & 0x0F;
    let mut len = u64::from(head[1] & 0x7F);
    if len == 126 {
        let mut b = [0u8; 2];
        s.read_exact(&mut b).ok()?;
        len = u64::from(u16::from_be_bytes(b));
    } else if len == 127 {
        let mut b = [0u8; 8];
        s.read_exact(&mut b).ok()?;
        len = u64::from_be_bytes(b);
    }
    let mut mask = [0u8; 4];
    if head[1] & 0x80 != 0 {
        s.read_exact(&mut mask).ok()?;
    }
    let mut payload = vec![0u8; len as usize];
    s.read_exact(&mut payload).ok()?;
    for (i, b) in payload.iter_mut().enumerate() {
        *b ^= mask[i % 4];
    }
    Some((op, payload))
}

fn write_frame_raw(s: &mut TcpStream, fin: bool, op: u8, payload: &[u8]) {
    let mut out = vec![(if fin { 0x80 } else { 0 }) | (op & 0x0F)];
    if payload.len() < 126 {
        out.push(payload.len() as u8);
    } else if payload.len() <= 0xFFFF {
        out.push(126);
        out.extend_from_slice(&(payload.len() as u16).to_be_bytes());
    } else {
        out.push(127);
        out.extend_from_slice(&(payload.len() as u64).to_be_bytes());
    }
    out.extend_from_slice(payload);
    let _ = s.write_all(&out);
}

fn write_frame(s: &mut TcpStream, op: u8, payload: &[u8]) {
    write_frame_raw(s, true, op, payload);
}

/// Echoes messages; `/close` closes at once with code 4000.
fn serve() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let origin = format!("ws://{}", listener.local_addr().unwrap());
    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            thread::spawn(move || handle(stream));
        }
    });
    origin
}

fn handle(mut stream: TcpStream) {
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut path = String::new();
    let mut key = String::new();
    let mut protocol = String::new();
    let mut line = String::new();
    while reader.read_line(&mut line).is_ok_and(|n| n > 0) {
        let l = line.trim_end().to_string();
        line.clear();
        if l.is_empty() {
            break;
        }
        if let Some(p) = l.strip_prefix("GET ") {
            path = p.split(' ').next().unwrap_or("").to_string();
        }
        if let Some((k, v)) = l.split_once(':') {
            if k.eq_ignore_ascii_case("sec-websocket-key") {
                key = v.trim().to_string();
            }
            if k.eq_ignore_ascii_case("sec-websocket-protocol") {
                protocol = v.split(',').next().unwrap_or("").trim().to_string();
            }
        }
    }
    if path == "/reject" {
        let _ = stream.write_all(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n");
        return;
    }
    let accept = base64(&sha1(
        format!("{key}258EAFA5-E914-47DA-95CA-C5AB0DC85B11").as_bytes(),
    ));
    let mut response = format!(
        "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n"
    );
    if !protocol.is_empty() {
        response.push_str(&format!("Sec-WebSocket-Protocol: {protocol}\r\n"));
    }
    response.push_str("\r\n");
    let _ = stream.write_all(response.as_bytes());
    if path == "/close" {
        let mut p = 4000u16.to_be_bytes().to_vec();
        p.extend_from_slice(b"bye");
        write_frame(&mut stream, 8, &p);
        let _ = read_frame(&mut stream);
        return;
    }
    if path == "/frag-ping" {
        write_frame_raw(&mut stream, false, 1, b"hello ");
        write_frame(&mut stream, 9, b"ping-data");
        if let Some((op, pong)) = read_frame(&mut stream)
            && op == 10
            && pong == b"ping-data"
        {
            write_frame_raw(&mut stream, true, 0, b"world");
        }
        let _ = read_frame(&mut stream);
        return;
    }
    if path == "/bad-utf8" {
        write_frame(&mut stream, 1, &[0xFF, 0xFE, 0xFD]);
        return;
    }
    while let Some((op, payload)) = read_frame(&mut stream) {
        match op {
            1 | 2 => write_frame(&mut stream, op, &payload),
            8 => {
                write_frame(&mut stream, 8, &payload);
                return;
            }
            9 => write_frame(&mut stream, 10, &payload),
            _ => {}
        }
    }
}

#[test]
fn sha1_is_right() {
    assert_eq!(
        base64(&sha1(
            b"dGhlIHNhbXBsZSBub25jZQ==258EAFA5-E914-47DA-95CA-C5AB0DC85B11"
        )),
        "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
    );
}

#[test]
fn echoes_and_closes() {
    let base = serve();
    let socket = WebSocket::connect(
        &format!("{base}/echo"),
        &["chat".into()],
        "http://127.0.0.1",
        "feather-test",
    )
    .expect("connect");
    assert_eq!(socket.protocol(), "chat");
    assert!(socket.send_text("hello"));
    assert_eq!(socket.receive(), Ok(Message::Text("hello".into())));
    let big = vec![7u8; 70_000];
    assert!(socket.send_binary(&big));
    assert_eq!(socket.receive(), Ok(Message::Binary(big)));
    assert!(socket.close(1000, "done"));
    assert_eq!(
        socket.receive(),
        Ok(Message::Close {
            code: 1000,
            reason: "done".into()
        })
    );
}

#[test]
fn the_server_closes() {
    let base = serve();
    let socket =
        WebSocket::connect(&format!("{base}/close"), &[], "", "feather-test").expect("connect");
    assert_eq!(
        socket.receive(),
        Ok(Message::Close {
            code: 4000,
            reason: "bye".into()
        })
    );
}

#[test]
fn abort_ends_a_receive() {
    let base = serve();
    let socket = std::sync::Arc::new(
        WebSocket::connect(&format!("{base}/echo"), &[], "", "feather-test").expect("connect"),
    );
    let reader = std::sync::Arc::clone(&socket);
    let t = thread::spawn(move || reader.receive());
    thread::sleep(std::time::Duration::from_millis(100));
    socket.abort();
    assert!(t.join().unwrap().is_err());
}

#[test]
fn bad_urls_and_refused_connections_fail() {
    assert_eq!(
        WebSocket::connect("http://example.com/", &[], "", "x").err(),
        Some(WebSocketError::InvalidUrl)
    );
    let port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    assert!(WebSocket::connect(&format!("ws://127.0.0.1:{port}/"), &[], "", "x").is_err());
}

#[test]
fn fragmented_message_with_interleaved_ping_and_concurrent_send() {
    let base = serve();

    // Fragmented text with a Ping frame interleaved between fragments.
    let frag =
        WebSocket::connect(&format!("{base}/frag-ping"), &[], "", "feather-test").expect("connect");
    assert_eq!(frag.receive(), Ok(Message::Text("hello world".into())));
    frag.abort();

    // Concurrent send from one thread while another is blocked in receive().
    let socket = std::sync::Arc::new(
        WebSocket::connect(&format!("{base}/echo"), &[], "", "feather-test").expect("connect"),
    );
    let reader = std::sync::Arc::clone(&socket);
    let recv_thread = thread::spawn(move || {
        let mut got = Vec::new();
        for _ in 0..5 {
            got.push(reader.receive().expect("receive"));
        }
        got
    });
    thread::sleep(std::time::Duration::from_millis(50));
    for i in 0..5 {
        assert!(socket.send_text(&format!("msg-{i}")));
    }
    let received = recv_thread.join().unwrap();
    let expected: Vec<Message> = (0..5).map(|i| Message::Text(format!("msg-{i}"))).collect();
    assert_eq!(received, expected);
    socket.abort();
}

#[test]
fn rejected_handshake_and_invalid_utf8_report_typed_errors() {
    let base = serve();
    assert!(matches!(
        WebSocket::connect(&format!("{base}/reject"), &[], "", "feather-test"),
        Err(WebSocketError::Handshake { status: 403, .. })
    ));

    let bad =
        WebSocket::connect(&format!("{base}/bad-utf8"), &[], "", "feather-test").expect("connect");
    let err = bad.receive().unwrap_err();
    #[cfg(unix)]
    assert_eq!(err, WebSocketError::BadMessage);
    #[cfg(windows)]
    assert!(matches!(
        err,
        WebSocketError::BadMessage | WebSocketError::Connection { .. }
    ));
}
