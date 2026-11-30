//! Requests against a small HTTP server running inside the test, so the
//! behaviour checked here does not depend on the internet.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::thread;

use feather_net::{Client, Error, Redirects, Request};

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

/// Like [`serve`], but named `localhost` and listening on `[::1]` and
/// `127.0.0.1` alike, so the name connects at once whichever address
/// Windows tries first. Returns `http://localhost:<port>`.
fn serve_localhost() -> String {
    loop {
        let v6 = TcpListener::bind("[::1]:0").unwrap();
        let port = v6.local_addr().unwrap().port();
        let Ok(v4) = TcpListener::bind(("127.0.0.1", port)) else {
            continue;
        };
        for listener in [v6, v4] {
            thread::spawn(move || {
                for stream in listener.incoming().flatten() {
                    thread::spawn(move || answer(stream));
                }
            });
        }
        return format!("http://localhost:{port}");
    }
}

fn answer(mut stream: TcpStream) {
    let mut raw = Vec::new();
    let mut buffer = [0u8; 4096];
    let header_end = loop {
        if let Some(pos) = raw.windows(4).position(|window| window == b"\r\n\r\n") {
            break pos + 4;
        }
        match stream.read(&mut buffer) {
            Ok(0) | Err(_) => return,
            Ok(read) => raw.extend_from_slice(&buffer[..read]),
        }
    };

    let request_head = String::from_utf8_lossy(&raw[..header_end]).into_owned();
    let mut request_line = request_head.lines().next().unwrap_or("").split_whitespace();
    let method = request_line.next().unwrap_or("GET");
    let path = request_line.next().unwrap_or("/");

    let content_length: usize = request_head
        .split("\r\n")
        .skip(1)
        .find_map(|line| {
            let (name, value) = line.split_once(':')?;
            if name.trim().eq_ignore_ascii_case("content-length") {
                value.trim().parse().ok()
            } else {
                None
            }
        })
        .unwrap_or(0);

    let mut req_body = raw[header_end..].to_vec();
    while req_body.len() < content_length {
        let to_read = (content_length - req_body.len()).min(buffer.len());
        match stream.read(&mut buffer[..to_read]) {
            Ok(0) | Err(_) => return,
            Ok(read) => req_body.extend_from_slice(&buffer[..read]),
        }
    }
    req_body.truncate(content_length);

    let mut head = String::from("HTTP/1.1 200 OK\r\n");
    let mut body: Vec<u8> = Vec::new();
    match path {
        // `/status/301` answers 301 with `Location: /hello?from=redirect`.
        _ if path.starts_with("/status/") => {
            let code = &path["/status/".len()..];
            head = format!(
                "HTTP/1.1 {code} Moved\r\nLocation: /hello?from=redirect\r\nContent-Type: text/plain\r\n"
            );
            body.extend_from_slice(b"redirect body");
        }
        // `/away?http://...` answers 302 to the URL after `?`.
        _ if path.starts_with("/away?") => {
            let target = &path["/away?".len()..];
            head = format!("HTTP/1.1 302 Found\r\nLocation: {target}\r\n");
        }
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
        "/head-sized" => {
            head.push_str("Content-Type: text/plain\r\nContent-Length: 12345\r\nConnection: close\r\n\r\n");
            let _ = stream.write_all(head.as_bytes());
            return;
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
            head.push_str("Content-Encoding: gzip\r\n");
            body.extend_from_slice(LARGE_GZIPPED);
        }
        "/echo" => {
            body.extend_from_slice(request_head.as_bytes());
            body.extend_from_slice(&req_body);
        }
        "/echo-body" => {
            head.push_str(&format!("X-Echo-Method: {method}\r\n"));
            body.extend_from_slice(&req_body);
        }
        "/set-cookie" => {
            head.push_str("Set-Cookie: leaked=secret; Path=/\r\nContent-Type: text/plain\r\n");
            body.extend_from_slice(b"cookie-set");
        }
        "/empty" => head = String::from("HTTP/1.1 204 No Content\r\n"),
        "/empty-204" => {
            let _ = stream.write_all(b"HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n");
            return;
        }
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
    if method != "HEAD" {
        let _ = stream.write_all(&body);
    }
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
fn manual_redirects_return_each_3xx_with_its_location() {
    let origin = serve();
    let client = client();
    for code in [301u16, 302, 303, 307, 308] {
        let url = format!("{origin}/status/{code}");
        let response = client
            .send_with_redirects(&Request::get(&url), Redirects::Manual)
            .unwrap();
        assert_eq!(response.status, code);
        assert!(response.is_redirect());
        assert_eq!(response.location(), Some("/hello?from=redirect"));
        assert_eq!(response.url, url);
        assert_eq!(response.body, b"redirect body");

        // A POST is not turned into a GET or re-sent anywhere either.
        let posted = client
            .send_with_redirects(&Request::post(&url).body(b"payload"), Redirects::Manual)
            .unwrap();
        assert_eq!(posted.status, code);

        // The default still follows.
        let followed = client.get(&url).unwrap();
        assert_eq!(followed.status, 200, "{code}");
        assert_eq!(followed.text_lossy(), "hello after redirect");
        assert!(!followed.is_redirect());
        assert_eq!(followed.location(), None);
    }
}

/// WinHTTP re-sends the caller's extra headers to every hop it follows,
/// whatever the origin. This is why feather-fetch follows redirects itself.
#[test]
fn followed_redirects_resend_caller_headers_to_other_origins() {
    let first = serve();
    // Another host name: cross-site, not just cross-origin.
    let second = serve_localhost();
    let url = format!("{first}/away?{second}/echo");
    let request = Request::get(&url)
        .header("Cookie", "session=for-the-first-origin-only")
        .header("Authorization", "Bearer first");
    let followed = client().send(&request).unwrap();
    assert_eq!(followed.url, format!("{second}/echo"));
    let seen = followed.text_lossy();
    assert!(
        seen.contains("session=for-the-first-origin-only"),
        "WinHTTP no longer re-sends Cookie on redirects: {seen}"
    );

    let manual = client()
        .send_with_redirects(&request, Redirects::Manual)
        .unwrap();
    assert_eq!(manual.status, 302);
    assert_eq!(manual.location(), Some(format!("{second}/echo").as_str()));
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

#[test]
fn post_with_body_and_custom_headers_is_echoed_back() {
    let origin = serve();
    let client = client();

    let url = format!("{origin}/echo");
    let request = Request::post(&url)
        .header("Content-Type", "application/json")
        .header("X-Custom", "alpha\tbeta")
        .header("X-Empty", "")
        .body(br#"{"hello":"world"}"#);
    let response = client.send(&request).unwrap();
    assert_eq!(response.status, 200);
    let echoed = response.text_lossy();
    let lower = echoed.to_ascii_lowercase();
    assert!(lower.starts_with("post /echo http/1.1\r\n"), "{echoed}");
    assert!(lower.contains("content-type: application/json\r\n"), "{echoed}");
    assert!(lower.contains("x-custom: alpha\tbeta\r\n"), "{echoed}");
    assert!(lower.contains("x-empty:"), "{echoed}");
    assert!(lower.contains("content-length: 17\r\n"), "{echoed}");
    assert!(echoed.ends_with("\r\n\r\n{\"hello\":\"world\"}"), "{echoed}");

    // Binary payload with NUL and non-UTF-8 bytes arrives intact.
    let binary = [0u8, 1, 2, 0x7F, 0x80, 0xFE, 0xFF, b'z'];
    let bin_url = format!("{origin}/echo-body");
    let bin_resp = client
        .send(&Request::post(&bin_url).body(&binary))
        .unwrap();
    assert_eq!(bin_resp.status, 200);
    assert_eq!(bin_resp.header("x-echo-method"), Some("POST"));
    assert_eq!(bin_resp.body, binary);

    // Multi-megabyte upload (> 1 MiB inline threshold) streams through WinHttpWriteData.
    let big_upload: Vec<u8> = (0..(2 * 1024 * 1024 + 137))
        .map(|i| (i % 251) as u8)
        .collect();
    let big_resp = client
        .send(
            &Request::post(&bin_url)
                .header("Content-Type", "application/octet-stream")
                .body(&big_upload),
        )
        .unwrap();
    assert_eq!(big_resp.status, 200);
    assert_eq!(big_resp.body.len(), big_upload.len());
    assert_eq!(big_resp.body, big_upload);

    // Empty POST bodies (both None and Some(b"")) succeed cleanly.
    let empty_none = client.send(&Request::post(&bin_url)).unwrap();
    assert_eq!(empty_none.status, 200);
    assert_eq!(empty_none.header("x-echo-method"), Some("POST"));
    assert!(empty_none.body.is_empty());

    let empty_slice = client.send(&Request::post(&bin_url).body(b"")).unwrap();
    assert_eq!(empty_slice.status, 200);
    assert!(empty_slice.body.is_empty());
}

#[test]
fn set_cookie_is_not_stored_or_leaked_across_requests() {
    let origin = serve();
    let client = client();

    // Request #1 receives a Set-Cookie response header.
    let first = client.get(&format!("{origin}/set-cookie")).unwrap();
    assert_eq!(first.status, 200);
    assert_eq!(first.header("set-cookie"), Some("leaked=secret; Path=/"));

    // Request #2 on the exact same Client must NOT automatically send Cookie.
    let second = client.get(&format!("{origin}/echo")).unwrap();
    let echoed = second.text_lossy().to_ascii_lowercase();
    assert!(
        !echoed.contains("\r\ncookie:"),
        "WinHTTP must not leak Set-Cookie across requests: {echoed}"
    );
    assert!(
        !echoed.contains("leaked=secret"),
        "WinHTTP must not resend Set-Cookie value: {echoed}"
    );

    // Explicit caller-supplied Cookie headers still pass through cleanly.
    let explicit = client
        .send(&Request::get(&format!("{origin}/echo")).header("Cookie", "explicit=1"))
        .unwrap()
        .text_lossy()
        .to_ascii_lowercase();
    assert!(
        explicit.contains("\r\ncookie: explicit=1\r\n"),
        "explicit Cookie header should still be sent: {explicit}"
    );
    assert!(
        !explicit.contains("leaked=secret"),
        "explicit Cookie header must not be merged with implicit cookies: {explicit}"
    );
}

#[test]
fn custom_accept_header_replaces_default_without_duplicating() {
    let origin = serve();
    let client = client();
    let url = format!("{origin}/echo");

    // Default GET includes the default Accept header once.
    let default_resp = client.get(&url).unwrap().text_lossy().to_ascii_lowercase();
    let default_accepts: Vec<_> = default_resp
        .lines()
        .filter(|line| line.starts_with("accept:"))
        .collect();
    assert_eq!(default_accepts.len(), 1, "{default_resp}");
    assert!(default_accepts[0].contains("text/html"), "{default_resp}");

    // Explicit Accept (including lowercase) replaces the default rather than duplicating it.
    for (name, value) in [
        ("Accept", "application/json"),
        ("accept", "image/png, */*;q=0.1"),
    ] {
        let resp = client
            .send(&Request::get(&url).header(name, value))
            .unwrap()
            .text_lossy()
            .to_ascii_lowercase();
        let accepts: Vec<_> = resp
            .lines()
            .filter(|line| line.starts_with("accept:"))
            .collect();
        assert_eq!(accepts, vec![format!("accept: {value}")], "{resp}");
    }
}

#[test]
fn head_request_reads_headers_with_empty_body() {
    let origin = serve();
    let client = client();

    let hello = client.send(&Request::head(&format!("{origin}/hello"))).unwrap();
    assert_eq!(hello.status, 200);
    assert_eq!(hello.header("x-test"), Some("one"));
    assert_eq!(hello.header("content-length"), Some("5"));
    assert!(hello.body.is_empty());

    // Even with a large declared Content-Length, HEAD must finish immediately with an empty body.
    let sized = client
        .send(&Request::head(&format!("{origin}/head-sized")))
        .unwrap();
    assert_eq!(sized.status, 200);
    assert_eq!(sized.header("content-length"), Some("12345"));
    assert!(sized.body.is_empty());
}

#[test]
fn put_delete_patch_options_and_custom_methods() {
    let origin = serve();
    let client = client();
    let echo_url = format!("{origin}/echo");
    let body_url = format!("{origin}/echo-body");

    let put = client
        .send(&Request::put(&body_url).body(b"updated state"))
        .unwrap();
    assert_eq!(put.status, 200);
    assert_eq!(put.header("x-echo-method"), Some("PUT"));
    assert_eq!(put.body, b"updated state");

    let del = client
        .send(&Request::delete(&echo_url).header("X-Reason", "cleanup"))
        .unwrap();
    let del_text = del.text_lossy().to_ascii_lowercase();
    assert!(del_text.starts_with("delete /echo http/1.1\r\n"), "{del_text}");
    assert!(del_text.contains("x-reason: cleanup\r\n"), "{del_text}");

    let patch = client
        .send(&Request::patch(&body_url).body(b"delta"))
        .unwrap();
    assert_eq!(patch.header("x-echo-method"), Some("PATCH"));
    assert_eq!(patch.body, b"delta");

    let opts = client.send(&Request::options(&echo_url)).unwrap();
    assert!(
        opts.text_lossy()
            .to_ascii_lowercase()
            .starts_with("options /echo http/1.1\r\n")
    );

    let custom = client
        .send(&Request::new("PROPFIND", &echo_url).headers([("Depth", "1")]))
        .unwrap();
    let custom_text = custom.text_lossy().to_ascii_lowercase();
    assert!(
        custom_text.starts_with("propfind /echo http/1.1\r\n"),
        "{custom_text}"
    );
    assert!(custom_text.contains("depth: 1\r\n"), "{custom_text}");
}

#[test]
fn empty_204_response_and_exact_max_body_boundaries() {
    let origin = serve();

    // 204 without Content-Length and with Content-Length: 0 both produce empty bodies.
    let zero_limit = client().with_max_body(0);
    let empty_no_cl = zero_limit
        .send(&Request::delete(&format!("{origin}/empty-204")))
        .unwrap();
    assert_eq!(empty_no_cl.status, 204);
    assert!(empty_no_cl.body.is_empty());

    let empty_cl = zero_limit.get(&format!("{origin}/empty")).unwrap();
    assert_eq!(empty_cl.status, 204);
    assert!(empty_cl.body.is_empty());

    let head_ok = zero_limit
        .send(&Request::head(&format!("{origin}/hello")))
        .unwrap();
    assert_eq!(head_ok.status, 200);
    assert!(head_ok.body.is_empty());

    // Any non-empty body fails under max_body(0).
    assert_eq!(
        zero_limit.get(&format!("{origin}/hello")).unwrap_err(),
        Error::TooLarge
    );

    // Exact boundary: "hello" is 5 bytes.
    assert_eq!(
        client()
            .with_max_body(5)
            .get(&format!("{origin}/hello"))
            .unwrap()
            .body,
        b"hello"
    );
    assert_eq!(
        client()
            .with_max_body(4)
            .get(&format!("{origin}/hello"))
            .unwrap_err(),
        Error::TooLarge
    );
}

#[test]
fn invalid_methods_headers_and_urls_are_rejected() {
    let origin = serve();
    let client = client();
    let url = format!("{origin}/echo");

    for bad_method in [
        "",
        "GET ",
        " GET",
        "GET / HTTP/1.1",
        "GET\r\nX-Injected: 1",
        "PO\rST",
        "PO\nST",
        "PO\0ST",
        "G:ET",
        "GÉT",
    ] {
        assert_eq!(
            client.send(&Request::new(bad_method, &url)).unwrap_err(),
            Error::InvalidRequest,
            "method {bad_method:?}"
        );
    }

    for bad_name in [
        "",
        "Bad Name",
        " X-Lead",
        "X-Trail ",
        "X-Colon:Inject",
        "X-Cr\r",
        "X-Lf\n",
        "X-CrLf\r\nInjected",
        "X-Nul\0",
    ] {
        assert_eq!(
            client
                .send(&Request::get(&url).header(bad_name, "ok"))
                .unwrap_err(),
            Error::InvalidRequest,
            "header name {bad_name:?}"
        );
    }

    for bad_value in [
        "ok\r\nX-Injected: yes",
        "line\rbreak",
        "line\nbreak",
        "has\0nul",
        "ctrl\x01char",
        "del\x7fchar",
    ] {
        assert_eq!(
            client
                .send(&Request::get(&url).header("X-Test", bad_value))
                .unwrap_err(),
            Error::InvalidRequest,
            "header value {bad_value:?}"
        );
    }

    for bad_url in [
        format!("{origin}/echo\r\nX-Injected: 1"),
        format!("{origin}/echo\n"),
        format!("{origin}/echo\0"),
    ] {
        assert_eq!(
            client.send(&Request::get(&bad_url)).unwrap_err(),
            Error::InvalidUrl,
            "url {bad_url:?}"
        );
    }

    for bad_agent in ["Bad\r\nAgent", "Bad\nAgent", "Bad\0Agent"] {
        assert_eq!(
            Client::new(bad_agent).err(),
            Some(Error::InvalidRequest),
            "user-agent {bad_agent:?}"
        );
    }
}

#[test]
fn large_streamed_body_does_not_over_allocate_past_max_body() {
    let origin = serve();
    let capped = client().with_max_body(LARGE_BYTES);
    let response = capped.get(&format!("{origin}/large")).unwrap();
    assert_eq!(response.body.len(), LARGE_BYTES);
    assert_eq!(response.body.capacity(), LARGE_BYTES);
    assert!(response.body.iter().all(|&b| b == b'x'));
}

#[test]
fn several_threads_post_through_one_client_at_once() {
    let origin = serve();
    let client = client();
    let url = format!("{origin}/echo-body");
    thread::scope(|scope| {
        for id in 0..6u8 {
            let url = &url;
            let client = &client;
            scope.spawn(move || {
                let payload = vec![b'a' + id; 32 * 1024];
                let response = client
                    .send(&Request::post(url).header("X-Worker", "ok").body(&payload))
                    .unwrap();
                assert_eq!(response.status, 200);
                assert_eq!(response.header("x-echo-method"), Some("POST"));
                assert_eq!(response.body, payload);
            });
        }
    });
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
