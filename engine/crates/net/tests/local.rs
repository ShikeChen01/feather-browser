//! Requests against a small HTTP server running inside the test, so the
//! behaviour checked here does not depend on the internet.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use feather_net::{CancelToken, Client, Error, Redirects, Request};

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
            head.push_str(
                "Content-Type: text/plain\r\nContent-Length: 12345\r\nConnection: close\r\n\r\n",
            );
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
    assert!(
        lower.contains("content-type: application/json\r\n"),
        "{echoed}"
    );
    assert!(lower.contains("x-custom: alpha\tbeta\r\n"), "{echoed}");
    assert!(lower.contains("x-empty:"), "{echoed}");
    assert!(lower.contains("content-length: 17\r\n"), "{echoed}");
    assert!(
        echoed.ends_with("\r\n\r\n{\"hello\":\"world\"}"),
        "{echoed}"
    );

    // Binary payload with NUL and non-UTF-8 bytes arrives intact.
    let binary = [0u8, 1, 2, 0x7F, 0x80, 0xFE, 0xFF, b'z'];
    let bin_url = format!("{origin}/echo-body");
    let bin_resp = client.send(&Request::post(&bin_url).body(&binary)).unwrap();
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

    let hello = client
        .send(&Request::head(&format!("{origin}/hello")))
        .unwrap();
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
    assert!(
        del_text.starts_with("delete /echo http/1.1\r\n"),
        "{del_text}"
    );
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

/// Reads the HTTP request head (up to `\r\n\r\n`) from `stream`.
fn read_request_head(stream: &mut TcpStream) -> bool {
    let mut raw = Vec::new();
    let mut buf = [0u8; 1024];
    loop {
        if raw.windows(4).any(|w| w == b"\r\n\r\n") {
            return true;
        }
        match stream.read(&mut buf) {
            Ok(0) | Err(_) => return false,
            Ok(n) => raw.extend_from_slice(&buf[..n]),
        }
    }
}

/// Proves true incremental streaming: headers and chunk 1 arrive at the caller
/// BEFORE the server ever writes chunk 2 or finishes the response.
#[test]
fn streaming_chunked_delivers_chunk_before_eof() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/events", listener.local_addr().unwrap());
    let (allow_chunk2_tx, allow_chunk2_rx) = mpsc::channel::<()>();

    let server = thread::spawn(move || {
        let (mut sock, _) = listener.accept().unwrap();
        assert!(read_request_head(&mut sock));
        sock.write_all(
            b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream; charset=UTF-8\r\nX-Stream: yes\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n",
        )
        .unwrap();
        sock.write_all(b"8\r\nchunk-1\n\r\n").unwrap();
        sock.flush().unwrap();

        // Wait until the client proves it received headers AND chunk 1!
        allow_chunk2_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("client must read chunk-1 before server sends chunk-2");

        sock.write_all(b"8\r\nchunk-2\n\r\n0\r\n\r\n").unwrap();
        sock.flush().unwrap();
    });

    let mut stream = client()
        .send_stream(&Request::get(&url), Redirects::Follow, None)
        .unwrap();

    // Headers arrived before chunk-2 was sent.
    assert_eq!(stream.status(), 200);
    assert_eq!(stream.status_text(), "OK");
    assert_eq!(stream.url(), url);
    assert_eq!(stream.header("x-stream"), Some("yes"));
    assert!(
        stream
            .headers()
            .iter()
            .any(|(k, v)| k.eq_ignore_ascii_case("x-stream") && v == "yes")
    );
    assert_eq!(stream.media_type(), Some("text/event-stream"));
    assert_eq!(stream.charset(), Some("utf-8"));
    assert_eq!(stream.content_length(), None);
    assert_eq!(stream.bytes_read(), 0);

    // Read chunk 1 BEFORE releasing the server to send chunk 2.
    let mut got = Vec::new();
    let mut buf = [0u8; 4096];
    while got.len() < 8 {
        let n = stream.read_chunk(&mut buf).unwrap();
        assert!(n > 0);
        got.extend_from_slice(&buf[..n]);
    }
    assert_eq!(got, b"chunk-1\n");
    assert_eq!(stream.bytes_read(), 8);

    // Now let the server send chunk 2 and EOF.
    allow_chunk2_tx.send(()).unwrap();

    let mut got2 = Vec::new();
    loop {
        let n = stream.read_chunk(&mut buf).unwrap();
        if n == 0 {
            break;
        }
        got2.extend_from_slice(&buf[..n]);
    }
    assert_eq!(got2, b"chunk-2\n");
    assert_eq!(stream.bytes_read(), 16);
    // Subsequent reads after EOF keep returning Ok(0).
    assert_eq!(stream.read_chunk(&mut buf).unwrap(), 0);

    server.join().unwrap();
}

#[test]
fn streaming_io_read_gzip_read_all_and_outliving_client() {
    let origin = serve();

    // StreamingResponse implements std::io::Read and works with BufReader.
    let stream = client()
        .send_stream(
            &Request::get(&format!("{origin}/chunked")),
            Redirects::Follow,
            None,
        )
        .unwrap();
    let mut reader = BufReader::new(stream);
    let mut text = String::new();
    reader.read_line(&mut text).unwrap();
    assert_eq!(text, "hello chunked");

    // Gzip responses decompress transparently while streaming.
    let mut gz = client()
        .send_stream(
            &Request::get(&format!("{origin}/gzip")),
            Redirects::Follow,
            None,
        )
        .unwrap();
    assert_eq!(gz.media_type(), Some("text/html"));
    let mut gz_body = Vec::new();
    gz.read_to_end(&mut gz_body).unwrap();
    assert_eq!(
        String::from_utf8(gz_body).unwrap(),
        "hello gzip ".repeat(40)
    );

    // Large gzipped stream via read_all matches full size.
    let large_gz = client()
        .send_stream(
            &Request::get(&format!("{origin}/large-gzip")),
            Redirects::Follow,
            None,
        )
        .unwrap()
        .read_all()
        .unwrap();
    assert_eq!(large_gz.body.len(), LARGE_BYTES);

    // Partial read_chunk followed by read_all returns remaining bytes.
    let mut partial = client()
        .send_stream(
            &Request::get(&format!("{origin}/hello")),
            Redirects::Follow,
            None,
        )
        .unwrap();
    assert_eq!(partial.content_length(), Some(5));
    let mut first2 = [0u8; 2];
    assert_eq!(partial.read_chunk(&mut first2).unwrap(), 2);
    assert_eq!(&first2, b"he");
    assert_eq!(partial.bytes_read(), 2);
    let rest = partial.read_all().unwrap();
    assert_eq!(rest.status, 200);
    assert_eq!(rest.body, b"llo");

    // Redirects::Manual works on send_stream.
    let manual = client()
        .send_stream(
            &Request::get(&format!("{origin}/status/302")),
            Redirects::Manual,
            None,
        )
        .unwrap();
    assert_eq!(manual.status(), 302);
    assert!(manual.is_redirect());
    assert_eq!(manual.location(), Some("/hello?from=redirect"));
    assert_eq!(manual.read_all().unwrap().body, b"redirect body");

    // StreamingResponse safely outlives the Client that created it.
    let orphan_stream = {
        let ephemeral = client();
        ephemeral
            .send_stream(
                &Request::get(&format!("{origin}/hello")),
                Redirects::Follow,
                None,
            )
            .unwrap()
    };
    let resp = orphan_stream.read_all().unwrap();
    assert_eq!(resp.body, b"hello");
}

#[test]
fn streaming_max_body_head_204_zero_buf_and_midstream_drop() {
    let origin = serve();

    // HEAD with large Content-Length and 204 both return Ok(0) immediately even under max_body(0).
    let zero_limit = client().with_max_body(0);
    let mut head = zero_limit
        .send_stream(
            &Request::head(&format!("{origin}/head-sized")),
            Redirects::Follow,
            None,
        )
        .unwrap();
    assert_eq!(head.status(), 200);
    assert_eq!(head.content_length(), Some(12345));
    let mut buf = [0u8; 64];
    assert_eq!(head.read_chunk(&mut buf).unwrap(), 0);

    for path in ["/empty", "/empty-204"] {
        let mut s = zero_limit
            .send_stream(
                &Request::get(&format!("{origin}{path}")),
                Redirects::Follow,
                None,
            )
            .unwrap();
        assert_eq!(s.status(), 204);
        assert_eq!(s.read_chunk(&mut buf).unwrap(), 0);
    }

    // Non-empty body fails under max_body(0).
    let mut over_zero = zero_limit
        .send_stream(
            &Request::get(&format!("{origin}/hello")),
            Redirects::Follow,
            None,
        )
        .unwrap();
    assert_eq!(over_zero.read_chunk(&mut buf).unwrap_err(), Error::TooLarge);
    // Repeated reads after TooLarge stay TooLarge (never falsely report EOF).
    assert_eq!(over_zero.read_chunk(&mut buf).unwrap_err(), Error::TooLarge);

    // Exact boundary (5 bytes) succeeds; 4 bytes fails with TooLarge.
    let exact = client()
        .with_max_body(5)
        .send_stream(
            &Request::get(&format!("{origin}/hello")),
            Redirects::Follow,
            None,
        )
        .unwrap();
    assert_eq!(exact.read_all().unwrap().body, b"hello");

    let too_small = client()
        .with_max_body(4)
        .send_stream(
            &Request::get(&format!("{origin}/hello")),
            Redirects::Follow,
            None,
        )
        .unwrap();
    assert_eq!(too_small.read_all().unwrap_err(), Error::TooLarge);

    // Zero-length buffer returns Ok(0) without marking EOF.
    let mut zero_buf = client()
        .send_stream(
            &Request::get(&format!("{origin}/hello")),
            Redirects::Follow,
            None,
        )
        .unwrap();
    assert_eq!(zero_buf.read_chunk(&mut []).unwrap(), 0);
    assert_eq!(zero_buf.bytes_read(), 0);
    assert_eq!(zero_buf.read_all().unwrap().body, b"hello");

    // Dropping a StreamingResponse mid-stream cleanly closes the TCP connection.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let mid_url = format!("http://{}/infinite", listener.local_addr().unwrap());
    let (closed_tx, closed_rx) = mpsc::channel::<bool>();
    let server = thread::spawn(move || {
        let (mut sock, _) = listener.accept().unwrap();
        assert!(read_request_head(&mut sock));
        let _ = sock.write_all(
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n",
        );
        let chunk = format!("{:x}\r\n{}\r\n", 4096, "a".repeat(4096));
        let mut saw_close = false;
        for _ in 0..2000 {
            if sock.write_all(chunk.as_bytes()).is_err() {
                saw_close = true;
                break;
            }
            thread::sleep(Duration::from_millis(1));
        }
        let _ = closed_tx.send(saw_close);
    });

    {
        let mut stream = client()
            .send_stream(&Request::get(&mid_url), Redirects::Follow, None)
            .unwrap();
        let mut small = [0u8; 16];
        let n = stream.read_chunk(&mut small).unwrap();
        assert!(n > 0);
        // Drop `stream` mid-stream here.
    }
    assert!(
        closed_rx
            .recv_timeout(Duration::from_secs(3))
            .unwrap_or(false),
        "dropping StreamingResponse mid-stream should close the connection"
    );
    server.join().unwrap();
}

#[test]
fn cancel_stalled_headers_send_cancellable_completes_quickly() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/stall-headers", listener.local_addr().unwrap());
    let (connected_tx, connected_rx) = mpsc::channel::<()>();
    let (release_server_tx, release_server_rx) = mpsc::channel::<()>();

    let server = thread::spawn(move || {
        let (mut sock, _) = listener.accept().unwrap();
        if read_request_head(&mut sock) {
            let _ = connected_tx.send(());
            // Hold the connection open without ever sending response headers.
            let _ = release_server_rx.recv_timeout(Duration::from_secs(5));
        }
    });

    let token = CancelToken::new();
    let worker_token = token.clone();
    let worker_url = url.clone();
    let worker = thread::spawn(move || {
        client().send_cancellable(&Request::get(&worker_url), Redirects::Follow, &worker_token)
    });

    connected_rx
        .recv_timeout(Duration::from_secs(3))
        .expect("server should receive request");
    thread::sleep(Duration::from_millis(20));

    let started = Instant::now();
    token.cancel();
    let res = worker.join().unwrap();
    let elapsed = started.elapsed();

    let _ = release_server_tx.send(());
    server.join().unwrap();

    assert_eq!(res.unwrap_err(), Error::Canceled);
    assert!(
        elapsed < Duration::from_millis(250),
        "canceling stalled send_cancellable took {elapsed:?} (limit 250ms)"
    );
}

#[test]
fn cancel_blocked_stream_read_completes_quickly() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/stall-body", listener.local_addr().unwrap());
    let (release_server_tx, release_server_rx) = mpsc::channel::<()>();

    let server = thread::spawn(move || {
        let (mut sock, _) = listener.accept().unwrap();
        if read_request_head(&mut sock) {
            let _ = sock.write_all(
                b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n8\r\nchunk-1\n\r\n",
            );
            let _ = sock.flush();
            // Stall forever before chunk 2.
            let _ = release_server_rx.recv_timeout(Duration::from_secs(5));
        }
    });

    let token = CancelToken::new();
    let mut stream = client()
        .send_stream(&Request::get(&url), Redirects::Follow, Some(&token))
        .unwrap();

    let mut first = [0u8; 64];
    let n = stream.read_chunk(&mut first).unwrap();
    assert_eq!(&first[..n], b"chunk-1\n");

    let (reading_tx, reading_rx) = mpsc::channel::<()>();
    let worker = thread::spawn(move || {
        let _ = reading_tx.send(());
        let mut buf = [0u8; 64];
        let err = stream.read_chunk(&mut buf).unwrap_err();
        // Also ensure std::io::Read does not loop on a canceled stream.
        let mut sink = Vec::new();
        let io_err = stream.read_to_end(&mut sink).unwrap_err();
        (err, io_err)
    });

    reading_rx.recv_timeout(Duration::from_secs(2)).unwrap();
    thread::sleep(Duration::from_millis(30));

    let started = Instant::now();
    token.cancel();
    let (err, io_err) = worker.join().unwrap();
    let elapsed = started.elapsed();

    let _ = release_server_tx.send(());
    server.join().unwrap();

    assert_eq!(err, Error::Canceled);
    assert_eq!(io_err.kind(), std::io::ErrorKind::ConnectionAborted);
    assert_eq!(
        io_err.get_ref().and_then(|e| e.downcast_ref::<Error>()),
        Some(&Error::Canceled)
    );
    assert!(
        elapsed < Duration::from_millis(250),
        "canceling blocked stream read took {elapsed:?} (limit 250ms)"
    );
}

#[test]
fn cancel_pre_canceled_shared_multi_request_and_isolation() {
    let origin = serve();
    let client = client();

    // Pre-canceled token fails immediately without touching the network.
    let pre = CancelToken::new();
    pre.cancel();
    assert_eq!(
        client
            .send_cancellable(
                &Request::get(&format!("{origin}/hello")),
                Redirects::Follow,
                &pre
            )
            .unwrap_err(),
        Error::Canceled
    );
    assert_eq!(
        client
            .send_stream(
                &Request::get(&format!("{origin}/hello")),
                Redirects::Follow,
                Some(&pre),
            )
            .unwrap_err(),
        Error::Canceled
    );

    // One shared CancelToken cancels 4 concurrent stalled requests at once while
    // leaving an independent request on the same Client unaffected.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let stall_url = format!("http://{}/stall", listener.local_addr().unwrap());
    let (accepted_tx, accepted_rx) = mpsc::channel::<()>();
    let (done_tx, done_rx) = mpsc::channel::<()>();
    let server = thread::spawn(move || {
        let mut held = Vec::new();
        for _ in 0..4 {
            let (mut sock, _) = listener.accept().unwrap();
            if read_request_head(&mut sock) {
                let _ = accepted_tx.send(());
                held.push(sock);
            }
        }
        let _ = done_rx.recv_timeout(Duration::from_secs(5));
        drop(held);
    });

    let shared = CancelToken::new();
    let mut results = Vec::new();
    thread::scope(|scope| {
        let mut handles = Vec::new();
        for i in 0..4 {
            let tok = shared.clone();
            let c = &client;
            let u = &stall_url;
            handles.push(scope.spawn(move || {
                if i % 2 == 0 {
                    c.send_cancellable(&Request::get(u), Redirects::Follow, &tok)
                        .map(|_| ())
                } else {
                    c.send_stream(&Request::get(u), Redirects::Follow, Some(&tok))
                        .map(|_| ())
                }
            }));
        }

        for _ in 0..4 {
            accepted_rx.recv_timeout(Duration::from_secs(3)).unwrap();
        }
        thread::sleep(Duration::from_millis(20));

        // Independent request on the same Client succeeds concurrently before & after cancel.
        assert_eq!(
            client.get(&format!("{origin}/hello")).unwrap().body,
            b"hello"
        );

        let started = Instant::now();
        shared.cancel();
        for h in handles {
            results.push(h.join().unwrap());
        }
        let elapsed = started.elapsed();
        assert!(
            elapsed < Duration::from_millis(250),
            "canceling 4 shared requests took {elapsed:?}"
        );
    });

    let _ = done_tx.send(());
    server.join().unwrap();

    for res in results {
        assert_eq!(res.unwrap_err(), Error::Canceled);
    }

    // Client remains completely healthy after cancellation.
    assert_eq!(
        client.get(&format!("{origin}/hello")).unwrap().body,
        b"hello"
    );

    // Dropping an uncanceled CancelToken does NOT cancel an active stream.
    let stream = {
        let tok = CancelToken::new();
        client
            .send_stream(
                &Request::get(&format!("{origin}/chunked")),
                Redirects::Follow,
                Some(&tok),
            )
            .unwrap()
    };
    assert_eq!(stream.read_all().unwrap().text_lossy(), "hello chunked");
}

#[test]
fn streaming_gzip_exact_max_body_and_one_byte_chunks() {
    let origin = serve();
    let expected = "hello gzip ".repeat(40);
    assert_eq!(expected.len(), 440);

    // Exact decompressed max_body boundary on a gzipped response succeeds.
    let exact_gz = client()
        .with_max_body(expected.len())
        .send_stream(
            &Request::get(&format!("{origin}/gzip")),
            Redirects::Follow,
            None,
        )
        .unwrap()
        .read_all()
        .unwrap();
    assert_eq!(exact_gz.text_lossy(), expected);

    // One byte below decompressed size fails with TooLarge.
    let under_gz = client()
        .with_max_body(expected.len() - 1)
        .send_stream(
            &Request::get(&format!("{origin}/gzip")),
            Redirects::Follow,
            None,
        )
        .unwrap()
        .read_all();
    assert_eq!(under_gz.unwrap_err(), Error::TooLarge);

    // Cumulative multi-chunk cap enforcement on chunked body ("hello chunked" = 13 bytes).
    let mut capped_chunked = client()
        .with_max_body(10)
        .send_stream(
            &Request::get(&format!("{origin}/chunked")),
            Redirects::Follow,
            None,
        )
        .unwrap();
    let mut small = [0u8; 4];
    let mut total = Vec::new();
    let mut saw_too_large = false;
    loop {
        match capped_chunked.read_chunk(&mut small) {
            Ok(0) => break,
            Ok(n) => total.extend_from_slice(&small[..n]),
            Err(Error::TooLarge) => {
                saw_too_large = true;
                break;
            }
            Err(other) => panic!("unexpected error: {other:?}"),
        }
    }
    assert!(saw_too_large, "expected TooLarge after reading {total:?}");
    assert!(total.len() <= 10);

    // Tiny 1-byte buffer reads all chunks intact without dropping bytes.
    let mut one_byte = client()
        .send_stream(
            &Request::get(&format!("{origin}/chunked")),
            Redirects::Follow,
            None,
        )
        .unwrap();
    let mut collected = Vec::new();
    let mut byte = [0u8; 1];
    loop {
        let n = one_byte.read_chunk(&mut byte).unwrap();
        if n == 0 {
            break;
        }
        assert_eq!(n, 1);
        collected.push(byte[0]);
    }
    assert_eq!(collected, b"hello chunked");
    assert_eq!(one_byte.bytes_read(), 13);
}

#[test]
fn cancel_stalled_body_send_cancellable_and_race_stress() {
    // 1. Cancel `send_cancellable` while blocked mid-body (after headers + chunk 1 arrived).
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let stall_url = format!("http://{}/stall-mid-body", listener.local_addr().unwrap());
    let (sent_chunk1_tx, sent_chunk1_rx) = mpsc::channel::<()>();
    let (release_tx, release_rx) = mpsc::channel::<()>();

    let server = thread::spawn(move || {
        let (mut sock, _) = listener.accept().unwrap();
        if read_request_head(&mut sock) {
            let _ = sock.write_all(
                b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n8\r\nchunk-1\n\r\n",
            );
            let _ = sock.flush();
            let _ = sent_chunk1_tx.send(());
            let _ = release_rx.recv_timeout(Duration::from_secs(5));
        }
    });

    let token = CancelToken::new();
    let worker_tok = token.clone();
    let worker_url = stall_url.clone();
    let worker = thread::spawn(move || {
        client().send_cancellable(&Request::get(&worker_url), Redirects::Follow, &worker_tok)
    });

    sent_chunk1_rx.recv_timeout(Duration::from_secs(3)).unwrap();
    thread::sleep(Duration::from_millis(30));

    let started = Instant::now();
    token.cancel();
    let res = worker.join().unwrap();
    let elapsed = started.elapsed();

    let _ = release_tx.send(());
    server.join().unwrap();

    assert_eq!(res.unwrap_err(), Error::Canceled);
    assert!(
        elapsed < Duration::from_millis(250),
        "canceling stalled mid-body send_cancellable took {elapsed:?} (limit 250ms)"
    );

    // 2. Concurrent cancel-vs-complete stress test: must never panic, deadlock, or double-close.
    let origin = serve();
    let shared_client = client();
    for iter in 0..20u64 {
        let tok = CancelToken::new();
        let cancel_tok = tok.clone();
        let url = format!("{origin}/hello");
        thread::scope(|scope| {
            let canceller = scope.spawn(move || {
                if iter % 3 == 1 {
                    thread::sleep(Duration::from_micros(iter * 50));
                }
                cancel_tok.cancel();
            });
            let res = if iter % 2 == 0 {
                shared_client
                    .send_cancellable(&Request::get(&url), Redirects::Follow, &tok)
                    .map(|r| r.body)
            } else {
                shared_client
                    .send_stream(&Request::get(&url), Redirects::Follow, Some(&tok))
                    .and_then(|s| s.read_all())
                    .map(|r| r.body)
            };
            canceller.join().unwrap();
            match res {
                Ok(body) => assert_eq!(body, b"hello"),
                Err(Error::Canceled) => {}
                Err(other) => panic!("unexpected error on race iter {iter}: {other:?}"),
            }
        });
    }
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
