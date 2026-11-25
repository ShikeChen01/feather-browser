//! Requests against a small HTTP server running inside the test, so the
//! behaviour checked here does not depend on the internet.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::thread;

use feather_net::{Client, Error};

const GZIPPED: &[u8] = include_bytes!("data/hello.gz");
/// 16 MiB of text, gzipped.
const LARGE_GZIPPED: &[u8] = include_bytes!("data/large.gz");
const LARGE_BYTES: usize = 16 * 1024 * 1024;

/// Serves until the test process ends. Returns `http://127.0.0.1:<port>`.
fn serve() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            thread::spawn(move || answer(stream));
        }
    });
    origin
}

fn answer(mut stream: TcpStream) {
    let mut request = Vec::new();
    let mut buffer = [0u8; 1024];
    while !request.windows(4).any(|window| window == b"\r\n\r\n") {
        match stream.read(&mut buffer) {
            Ok(0) | Err(_) => return,
            Ok(read) => request.extend_from_slice(&buffer[..read]),
        }
    }
    let request = String::from_utf8_lossy(&request).into_owned();
    let path = request.split_whitespace().nth(1).unwrap_or("/");

    let mut head = String::from("HTTP/1.1 200 OK\r\n");
    let mut body: Vec<u8> = Vec::new();
    match path {
        // Answers after a while, to see requests overlap.
        "/slow" => {
            thread::sleep(std::time::Duration::from_millis(400));
            head.push_str("Content-Type: text/plain\r\n");
            body.extend_from_slice(b"slow");
        }
        "/hello" => {
            head.push_str("Content-Type: text/plain; charset=utf-8\r\nX-Test: one\r\n");
            body.extend_from_slice(b"hello");
        }
        "/redirect" => {
            head = String::from("HTTP/1.1 302 Found\r\nLocation: /hello?from=redirect\r\n");
        }
        "/hello?from=redirect" => body.extend_from_slice(b"hello after redirect"),
        "/gzip" => {
            head.push_str("Content-Encoding: gzip\r\nContent-Type: text/html\r\n");
            body.extend_from_slice(GZIPPED);
        }
        "/chunked" => {
            head.push_str("Transfer-Encoding: chunked\r\nConnection: close\r\n\r\n");
            let _ = stream.write_all(head.as_bytes());
            let _ = stream.write_all(b"5\r\nhello\r\n8\r\n chunked\r\n0\r\n\r\n");
            return;
        }
        "/big" => body.resize(200_000, b'x'),
        "/large" => body.resize(LARGE_BYTES, b'x'),
        "/large-gzip" => {
            head.push_str(
                "Content-Encoding: gzip
",
            );
            body.extend_from_slice(LARGE_GZIPPED);
        }
        "/echo" => body.extend_from_slice(request.as_bytes()),
        "/empty" => head = String::from("HTTP/1.1 204 No Content\r\n"),
        _ => {
            head = String::from("HTTP/1.1 404 Not Found\r\n");
            body.extend_from_slice(b"no such page");
        }
    }
    head.push_str(&format!(
        "Content-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    ));
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(&body);
}

fn client() -> Client {
    Client::new("FeatherNetTest/1.0").unwrap()
}

#[test]
fn plain_response_with_headers() {
    let origin = serve();
    let response = client().get(&format!("{origin}/hello")).unwrap();
    assert_eq!(response.status, 200);
    assert_eq!(response.body, b"hello");
    assert_eq!(response.url, format!("{origin}/hello"));
    assert_eq!(response.header("x-test"), Some("one"));
    assert_eq!(response.media_type().as_deref(), Some("text/plain"));
    assert_eq!(response.charset().as_deref(), Some("utf-8"));
}

#[test]
fn redirects_are_followed_and_the_final_address_reported() {
    let origin = serve();
    let response = client().get(&format!("{origin}/redirect")).unwrap();
    assert_eq!(response.status, 200);
    assert_eq!(response.text_lossy(), "hello after redirect");
    assert_eq!(response.url, format!("{origin}/hello?from=redirect"));
}

#[test]
fn gzip_bodies_arrive_decompressed() {
    let origin = serve();
    let response = client().get(&format!("{origin}/gzip")).unwrap();
    assert_eq!(response.text_lossy(), "hello gzip ".repeat(40));
}

#[test]
fn chunked_bodies_are_joined() {
    let origin = serve();
    let response = client().get(&format!("{origin}/chunked")).unwrap();
    assert_eq!(response.text_lossy(), "hello chunked");
}

#[test]
fn error_statuses_are_responses_not_errors() {
    let origin = serve();
    let missing = client().get(&format!("{origin}/nowhere")).unwrap();
    assert_eq!(missing.status, 404);
    assert_eq!(missing.text_lossy(), "no such page");

    let empty = client().get(&format!("{origin}/empty")).unwrap();
    assert_eq!(empty.status, 204);
    assert!(empty.body.is_empty());
}

#[test]
fn the_request_names_the_agent_and_drops_the_fragment() {
    let origin = serve();
    let response = client().get(&format!("{origin}/echo#section")).unwrap();
    let request = response.text_lossy().to_ascii_lowercase();
    assert!(request.starts_with("get /echo http/1.1"), "{request}");
    assert!(
        request.contains("user-agent: feathernettest/1.0"),
        "{request}"
    );
    assert!(request.contains("accept-encoding:"), "{request}");
}

#[test]
fn bodies_over_the_limit_are_refused() {
    let origin = serve();
    let small = client().with_max_body(1000);
    assert_eq!(
        small.get(&format!("{origin}/big")).unwrap_err(),
        Error::TooLarge
    );
    assert_eq!(
        small.get(&format!("{origin}/hello")).unwrap().body,
        b"hello"
    );
}

/// Large bodies must arrive at a sensible speed, compressed or not. The
/// bound is loose (a slow machine passes); the printed figures are the point.
#[test]
fn large_bodies_arrive_quickly() {
    let origin = serve();
    let client = client();
    for path in ["/large", "/large-gzip"] {
        let started = std::time::Instant::now();
        let response = client.get(&format!("{origin}{path}")).unwrap();
        let seconds = started.elapsed().as_secs_f64();
        assert_eq!(response.body.len(), LARGE_BYTES, "{path}");
        println!(
            "{path}: 16 MiB in {:.0} ms ({:.0} MiB/s)",
            seconds * 1000.0,
            16.0 / seconds
        );
        assert!(seconds < 10.0, "{path} took {seconds:.1} s");
    }
}

#[test]
fn bad_addresses_and_dead_servers_are_errors() {
    let client = client();
    for url in [
        "",
        "not a url",
        "ftp://example.com/",
        "file:///C:/x",
        "http://",
        "a\0b",
    ] {
        assert_eq!(client.get(url).unwrap_err(), Error::InvalidUrl, "{url:?}");
    }
    // A port nothing listens on.
    let free = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    assert!(matches!(
        client.get(&format!("http://{free}/")).unwrap_err(),
        Error::Connect { .. }
    ));
}

#[test]
fn one_client_serves_many_requests_from_several_threads() {
    let origin = serve();
    let client = std::sync::Arc::new(std::sync::Mutex::new(client()));
    let workers: Vec<_> = (0..4)
        .map(|_| {
            let (client, origin) = (client.clone(), origin.clone());
            thread::spawn(move || {
                for _ in 0..5 {
                    let response = client
                        .lock()
                        .unwrap()
                        .get(&format!("{origin}/hello"))
                        .unwrap();
                    assert_eq!(response.body, b"hello");
                }
            })
        })
        .collect();
    for worker in workers {
        worker.join().unwrap();
    }
}

#[test]
fn several_threads_fetch_through_one_client_at_once() {
    let origin = serve();
    let client = client();
    let started = std::time::Instant::now();
    thread::scope(|scope| {
        for _ in 0..6 {
            scope.spawn(|| {
                let response = client.get(&format!("{origin}/slow")).unwrap();
                assert_eq!(response.body, b"slow");
            });
        }
    });
    // One after another this takes 2.4 s.
    let took = started.elapsed();
    assert!(took < std::time::Duration::from_millis(1600), "{took:?}");
}

/// Needs the internet: `cargo test -p feather-net -- --ignored`.
#[test]
#[ignore]
fn https_through_the_system_proxy_and_certificates() {
    let response = client().get("https://example.com/").unwrap();
    assert_eq!(response.status, 200);
    assert!(response.text_lossy().contains("Example Domain"));
    assert_eq!(response.media_type().as_deref(), Some("text/html"));
}

/// Needs the internet. Certificates Windows rejects must never yield a page.
#[test]
#[ignore]
fn bad_certificates_are_refused() {
    for url in [
        "https://expired.badssl.com/",
        "https://self-signed.badssl.com/",
        "https://wrong.host.badssl.com/",
    ] {
        assert!(
            matches!(client().get(url), Err(Error::Insecure { .. })),
            "{url}"
        );
    }
}
