//! End-to-end integration tests exercising `Fetcher` over real local HTTP servers
//! via `feather_net::Client`.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;

use feather_fetch::{
    CacheMode, CorsError, CredentialsMode, FetchError, FetchRequest, Fetcher, Origin, RequestMode,
};
use feather_url::Url;

#[derive(Debug, Clone)]
struct RecordedRequest {
    method: String,
    path: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl RecordedRequest {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

struct TestServer {
    origin: String,
    hits: Arc<AtomicUsize>,
    requests: Arc<Mutex<Vec<RecordedRequest>>>,
}

impl TestServer {
    fn start<F>(handler: F) -> Self
    where
        F: Fn(&RecordedRequest) -> Vec<u8> + Send + Sync + 'static,
    {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let hits = Arc::new(AtomicUsize::new(0));
        let requests = Arc::new(Mutex::new(Vec::new()));
        let handler = Arc::new(handler);

        let hits_clone = Arc::clone(&hits);
        let reqs_clone = Arc::clone(&requests);
        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let hits = Arc::clone(&hits_clone);
                let reqs = Arc::clone(&reqs_clone);
                let handler = Arc::clone(&handler);
                thread::spawn(move || {
                    handle_connection(stream, &hits, &reqs, &*handler);
                });
            }
        });

        Self {
            origin,
            hits,
            requests,
        }
    }

    fn hits(&self) -> usize {
        self.hits.load(Ordering::SeqCst)
    }

    fn recorded(&self) -> Vec<RecordedRequest> {
        self.requests.lock().unwrap().clone()
    }
}

fn handle_connection<F>(
    mut stream: TcpStream,
    hits: &AtomicUsize,
    requests: &Mutex<Vec<RecordedRequest>>,
    handler: &F,
) where
    F: Fn(&RecordedRequest) -> Vec<u8>,
{
    let mut raw = Vec::new();
    let mut buf = [0u8; 4096];
    let header_end = loop {
        if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos + 4;
        }
        match stream.read(&mut buf) {
            Ok(0) | Err(_) => return,
            Ok(n) => raw.extend_from_slice(&buf[..n]),
        }
    };

    let head = String::from_utf8_lossy(&raw[..header_end]).into_owned();
    let mut lines = head.split("\r\n");
    let first_line = lines.next().unwrap_or("");
    let mut parts = first_line.split_whitespace();
    let method = parts.next().unwrap_or("GET").to_owned();
    let path = parts.next().unwrap_or("/").to_owned();

    let mut headers = Vec::new();
    let mut content_length = 0usize;
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            let k = k.trim().to_owned();
            let v = v.trim().to_owned();
            if k.eq_ignore_ascii_case("content-length") {
                content_length = v.parse().unwrap_or(0);
            }
            headers.push((k, v));
        }
    }

    let mut body = raw[header_end..].to_vec();
    while body.len() < content_length {
        let to_read = (content_length - body.len()).min(buf.len());
        match stream.read(&mut buf[..to_read]) {
            Ok(0) | Err(_) => return,
            Ok(n) => body.extend_from_slice(&buf[..n]),
        }
    }
    body.truncate(content_length);

    let recorded = RecordedRequest {
        method,
        path,
        headers,
        body,
    };
    hits.fetch_add(1, Ordering::SeqCst);
    requests.lock().unwrap().push(recorded.clone());

    let raw_response = handler(&recorded);
    let _ = stream.write_all(&raw_response);
}

fn http_response(status_line: &str, extra_headers: &[(&str, &str)], body: &[u8]) -> Vec<u8> {
    let mut out = format!("HTTP/1.1 {status_line}\r\n");
    for (k, v) in extra_headers {
        out.push_str(k);
        out.push_str(": ");
        out.push_str(v);
        out.push_str("\r\n");
    }
    out.push_str(&format!(
        "Content-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    ));
    let mut bytes = out.into_bytes();
    bytes.extend_from_slice(body);
    bytes
}

#[test]
fn cookie_roundtrip_httponly_and_prefixes_over_http() {
    let server = TestServer::start(|req| match req.path.as_str() {
        "/login" => http_response(
            "200 OK",
            &[
                ("Set-Cookie", "sid=secret123; HttpOnly; Path=/"),
                ("Set-Cookie", "theme=dark; Path=/"),
                ("Set-Cookie", "__Host-token=hostval; Secure; Path=/"),
            ],
            b"logged-in",
        ),
        "/whoami" => {
            let cookie = req.header("cookie").unwrap_or("");
            http_response("200 OK", &[("Content-Type", "text/plain")], cookie.as_bytes())
        }
        "/logout" => http_response(
            "200 OK",
            &[("Set-Cookie", "sid=; Path=/; Max-Age=0")],
            b"logged-out",
        ),
        _ => http_response("404 Not Found", &[], b"not found"),
    });

    let mut fetcher = Fetcher::new("FeatherFetchIntegration/1.0").unwrap();
    let t0 = 1_700_000_000u64;

    // 1. Login receives Set-Cookie headers and populates CookieJar.
    let login = fetcher
        .fetch_at(&FetchRequest::get(format!("{}/login", server.origin)), t0)
        .unwrap();
    assert_eq!(login.status, 200);
    assert_eq!(login.text_lossy(), "logged-in");

    // 2. document.cookie exposes non-HttpOnly cookies and hides/protects HttpOnly `sid`.
    let base_url = Url::parse(&format!("{}/whoami", server.origin), None).unwrap();
    let doc_cookies = fetcher.cookies_mut().document_cookie(&base_url, t0 + 1);
    assert!(doc_cookies.contains("theme=dark"), "{doc_cookies}");
    assert!(doc_cookies.contains("__Host-token=hostval"), "{doc_cookies}");
    assert!(!doc_cookies.contains("sid="), "{doc_cookies}");
    assert!(!fetcher
        .cookies_mut()
        .set_document_cookie(&base_url, "sid=hijacked; Path=/", t0 + 1));

    // 3. Subsequent HTTP request sends all 3 cookies (including HttpOnly `sid`) with NO duplicates.
    let who = fetcher
        .fetch_at(
            &FetchRequest::get(format!("{}/whoami", server.origin)),
            t0 + 2,
        )
        .unwrap();
    let sent = who.text_lossy();
    assert_eq!(
        sent, "sid=secret123; theme=dark; __Host-token=hostval",
        "{sent}"
    );

    // 4. CredentialsMode::Omit sends NO Cookie header.
    let omitted = fetcher
        .fetch_at(
            &FetchRequest::get(format!("{}/whoami", server.origin))
                .credentials(CredentialsMode::Omit),
            t0 + 3,
        )
        .unwrap();
    assert_eq!(omitted.text_lossy(), "");

    // 5. Logout expires `sid` with Max-Age=0; subsequent request no longer sends `sid`.
    let logout = fetcher
        .fetch_at(
            &FetchRequest::get(format!("{}/logout", server.origin)),
            t0 + 4,
        )
        .unwrap();
    assert_eq!(logout.status, 200);

    let after = fetcher
        .fetch_at(
            &FetchRequest::get(format!("{}/whoami", server.origin)),
            t0 + 5,
        )
        .unwrap();
    let after_cookies = after.text_lossy();
    assert_eq!(after_cookies, "theme=dark; __Host-token=hostval");

    // 6. `Fetcher::from_client` also keeps strict cookie isolation without rotating sessions.
    let raw_client = feather_net::Client::new("FeatherFetchFromClient/1.0").unwrap();
    let mut from_client = Fetcher::from_client(raw_client);
    from_client
        .fetch_at(&FetchRequest::get(format!("{}/login", server.origin)), t0)
        .unwrap();
    let omitted_fc = from_client
        .fetch_at(
            &FetchRequest::get(format!("{}/whoami", server.origin))
                .credentials(CredentialsMode::Omit),
            t0 + 1,
        )
        .unwrap();
    assert_eq!(omitted_fc.text_lossy(), "");
}

#[test]
fn http_cache_fresh_hit_304_revalidation_and_post_invalidation() {
    let server = TestServer::start(|req| match (req.method.as_str(), req.path.as_str()) {
        ("GET", "/data") => {
            if req.header("if-none-match") == Some("\"v1\"") {
                // 304 Not Modified carries NO message body.
                b"HTTP/1.1 304 Not Modified\r\nETag: \"v1\"\r\nCache-Control: max-age=60\r\nX-Revalidated: yes\r\nConnection: close\r\n\r\n"
                    .to_vec()
            } else {
                http_response(
                    "200 OK",
                    &[
                        ("Content-Type", "text/plain"),
                        ("ETag", "\"v1\""),
                        ("Cache-Control", "max-age=60"),
                        ("X-Original", "keep"),
                    ],
                    b"cached-payload-12345",
                )
            }
        }
        ("POST", "/data") => http_response("200 OK", &[], b"mutated"),
        _ => http_response("404 Not Found", &[], b"not found"),
    });

    let mut fetcher = Fetcher::new("FeatherFetchIntegration/1.0").unwrap();
    let t0 = 1_700_000_000u64;
    let data_url = format!("{}/data", server.origin);

    // 1. Initial GET populates cache (network hit #1).
    let r1 = fetcher.fetch_at(&FetchRequest::get(&data_url), t0).unwrap();
    assert_eq!(r1.status, 200);
    assert_eq!(r1.text_lossy(), "cached-payload-12345");
    assert!(!r1.from_cache);
    assert!(!r1.revalidated);
    assert_eq!(server.hits(), 1);

    // 2. Fresh hit 30s later (even with URL fragment): 0 network requests!
    let r2 = fetcher
        .fetch_at(&FetchRequest::get(format!("{data_url}#section")), t0 + 30)
        .unwrap();
    assert_eq!(r2.status, 200);
    assert_eq!(r2.text_lossy(), "cached-payload-12345");
    assert!(r2.from_cache);
    assert!(!r2.revalidated);
    assert_eq!(server.hits(), 1);

    // 3. Stale hit 120s later: sends If-None-Match: "v1" -> 304 Not Modified -> merged 200!
    let r3 = fetcher
        .fetch_at(&FetchRequest::get(&data_url), t0 + 120)
        .unwrap();
    assert_eq!(r3.status, 200);
    assert_eq!(r3.text_lossy(), "cached-payload-12345");
    assert!(r3.from_cache);
    assert!(r3.revalidated);
    assert_eq!(r3.header("content-type"), Some("text/plain"));
    assert_eq!(r3.header("x-original"), Some("keep"));
    assert_eq!(r3.header("x-revalidated"), Some("yes"));
    assert_eq!(server.hits(), 2);
    assert_eq!(fetcher.cache().len(), 1);

    let recorded = server.recorded();
    assert_eq!(recorded[1].header("if-none-match"), Some("\"v1\""));

    // 4. Fresh again 30s after 304 refresh: 0 network requests!
    let r4 = fetcher
        .fetch_at(&FetchRequest::get(&data_url), t0 + 150)
        .unwrap();
    assert!(r4.from_cache);
    assert!(!r4.revalidated);
    assert_eq!(r4.text_lossy(), "cached-payload-12345");
    assert_eq!(server.hits(), 2);

    // 5. POST /data invalidates cached entry per RFC 9111 §4.4.
    let post = fetcher
        .fetch_at(&FetchRequest::post(&data_url).body(b"update"), t0 + 151)
        .unwrap();
    assert_eq!(post.status, 200);
    assert_eq!(server.hits(), 3);
    assert!(fetcher.cache().is_empty());

    // 6. Subsequent GET must go to network because POST invalidated cache.
    let r5 = fetcher
        .fetch_at(&FetchRequest::get(&data_url), t0 + 152)
        .unwrap();
    assert!(!r5.from_cache);
    assert_eq!(server.hits(), 4);
}

#[test]
fn http_cache_vary_and_no_store_end_to_end() {
    let server = TestServer::start(|req| match req.path.as_str() {
        "/i18n" => {
            let lang = req.header("accept-language").unwrap_or("en");
            let body: &[u8] = if lang.starts_with("fr") {
                b"bonjour"
            } else {
                b"hello"
            };
            http_response(
                "200 OK",
                &[
                    ("Cache-Control", "max-age=60"),
                    ("Vary", "Accept-Language"),
                ],
                body,
            )
        }
        "/secret" => http_response(
            "200 OK",
            &[("Cache-Control", "no-store, max-age=300")],
            b"never-cache-me",
        ),
        _ => http_response("404 Not Found", &[], b"not found"),
    });

    let mut fetcher = Fetcher::new("FeatherFetchIntegration/1.0").unwrap();
    let t0 = 1_700_000_000u64;
    let i18n_url = format!("{}/i18n", server.origin);

    let en1 = fetcher
        .fetch_at(
            &FetchRequest::get(&i18n_url).header("Accept-Language", "en-US"),
            t0,
        )
        .unwrap();
    assert_eq!(en1.text_lossy(), "hello");
    assert!(!en1.from_cache);
    assert_eq!(server.hits(), 1);

    // Same Accept-Language hits cache.
    let en2 = fetcher
        .fetch_at(
            &FetchRequest::get(&i18n_url).header("Accept-Language", "en-US"),
            t0 + 10,
        )
        .unwrap();
    assert_eq!(en2.text_lossy(), "hello");
    assert!(en2.from_cache);
    assert_eq!(server.hits(), 1);

    // Different Accept-Language misses cache and stores second variant.
    let fr1 = fetcher
        .fetch_at(
            &FetchRequest::get(&i18n_url).header("Accept-Language", "fr-FR"),
            t0 + 11,
        )
        .unwrap();
    assert_eq!(fr1.text_lossy(), "bonjour");
    assert!(!fr1.from_cache);
    assert_eq!(server.hits(), 2);

    let fr2 = fetcher
        .fetch_at(
            &FetchRequest::get(&i18n_url).header("Accept-Language", "fr-FR"),
            t0 + 12,
        )
        .unwrap();
    assert_eq!(fr2.text_lossy(), "bonjour");
    assert!(fr2.from_cache);
    assert_eq!(server.hits(), 2);

    // Cache-Control: no-store always hits network.
    let secret_url = format!("{}/secret", server.origin);
    let s1 = fetcher.fetch_at(&FetchRequest::get(&secret_url), t0).unwrap();
    assert!(!s1.from_cache);
    let s2 = fetcher
        .fetch_at(&FetchRequest::get(&secret_url), t0 + 1)
        .unwrap();
    assert!(!s2.from_cache);
    assert_eq!(server.hits(), 4);
}

#[test]
fn cors_preflight_allowed_blocked_credentials_and_exposed_headers() {
    let server = TestServer::start(|req| match (req.method.as_str(), req.path.as_str()) {
        ("GET", "/blocked") => http_response("200 OK", &[], b"no-cors-header"),
        ("GET", "/simple") => http_response(
            "200 OK",
            &[
                ("Access-Control-Allow-Origin", "*"),
                ("Access-Control-Expose-Headers", "X-Public, Set-Cookie"),
                ("X-Public", "visible"),
                ("X-Secret", "hidden"),
                ("Set-Cookie", "hidden=1; Path=/"),
            ],
            b"simple-ok",
        ),
        ("OPTIONS", "/api") => {
            let origin = req.header("origin").unwrap_or("");
            http_response(
                "204 No Content",
                &[
                    ("Access-Control-Allow-Origin", origin),
                    ("Access-Control-Allow-Methods", "PUT, DELETE"),
                    ("Access-Control-Allow-Headers", "Content-Type, X-Token"),
                    ("Access-Control-Max-Age", "300"),
                ],
                b"",
            )
        }
        ("PUT", "/api") => {
            let origin = req.header("origin").unwrap_or("");
            let tok = req.header("x-token").unwrap_or("");
            let body_str = String::from_utf8_lossy(&req.body);
            let reply = format!("put:{tok}:{body_str}");
            http_response(
                "200 OK",
                &[("Access-Control-Allow-Origin", origin)],
                reply.as_bytes(),
            )
        }
        ("OPTIONS", "/deny-delete") => http_response(
            "204 No Content",
            &[
                ("Access-Control-Allow-Origin", "https://app.example"),
                ("Access-Control-Allow-Methods", "GET"),
            ],
            b"",
        ),
        ("DELETE", "/deny-delete") => http_response("200 OK", &[], b"should-never-run"),
        ("GET", "/cred-wild") => http_response(
            "200 OK",
            &[
                ("Access-Control-Allow-Origin", "*"),
                ("Access-Control-Allow-Credentials", "true"),
            ],
            b"bad-wild",
        ),
        ("GET", "/cred-ok") => {
            let cookie = req.header("cookie").unwrap_or("");
            http_response(
                "200 OK",
                &[
                    ("Access-Control-Allow-Origin", "https://app.example"),
                    ("Access-Control-Allow-Credentials", "true"),
                ],
                cookie.as_bytes(),
            )
        }
        _ => http_response("404 Not Found", &[], b"not found"),
    });

    let mut fetcher = Fetcher::new("FeatherFetchIntegration/1.0").unwrap();
    let app_origin = Origin::parse("https://app.example");
    let t0 = 1_700_000_000u64;

    // 1. Blocked cross-origin request (missing ACAO).
    let blocked = fetcher.fetch_at(
        &FetchRequest::get(format!("{}/blocked", server.origin))
            .origin(app_origin.clone())
            .mode(RequestMode::Cors),
        t0,
    );
    assert_eq!(blocked, Err(FetchError::Cors(CorsError::MissingAllowOrigin)));

    // 2. Simple cross-origin GET (no preflight) + Access-Control-Expose-Headers filtering.
    let simple = fetcher
        .fetch_at(
            &FetchRequest::get(format!("{}/simple", server.origin))
                .origin(app_origin.clone())
                .mode(RequestMode::Cors)
                .credentials(CredentialsMode::Omit),
            t0,
        )
        .unwrap();
    assert_eq!(simple.status, 200);
    assert_eq!(simple.text_lossy(), "simple-ok");
    assert_eq!(simple.header("x-public"), Some("visible"));
    assert_eq!(simple.header("x-secret"), None);
    assert_eq!(simple.header("set-cookie"), None);

    // 3. Non-simple PUT triggers OPTIONS preflight; second PUT within Max-Age reuses preflight cache.
    let put_req = FetchRequest::put(format!("{}/api", server.origin))
        .origin(app_origin.clone())
        .mode(RequestMode::Cors)
        .credentials(CredentialsMode::Omit)
        .header("Content-Type", "application/json")
        .header("X-Token", "abc")
        .body(br#"{"k":1}"#);

    let r1 = fetcher.fetch_at(&put_req, t0).unwrap();
    assert_eq!(r1.text_lossy(), r#"put:abc:{"k":1}"#);

    let hits_after_first_put = server.hits();
    let r2 = fetcher.fetch_at(&put_req, t0 + 100).unwrap();
    assert_eq!(r2.text_lossy(), r#"put:abc:{"k":1}"#);
    // Cached preflight: only 1 network request (the PUT), NOT 2!
    assert_eq!(server.hits(), hits_after_first_put + 1);

    // After Max-Age (300s), preflight runs again (+2 network requests: OPTIONS + PUT).
    let r3 = fetcher.fetch_at(&put_req, t0 + 400).unwrap();
    assert_eq!(r3.text_lossy(), r#"put:abc:{"k":1}"#);
    assert_eq!(server.hits(), hits_after_first_put + 3);

    // Verify OPTIONS preflight headers on the first /api OPTIONS request.
    let preflight_req = server
        .recorded()
        .into_iter()
        .find(|r| r.method == "OPTIONS" && r.path == "/api")
        .unwrap();
    assert_eq!(preflight_req.header("origin"), Some("https://app.example"));
    assert_eq!(
        preflight_req.header("access-control-request-method"),
        Some("PUT")
    );
    assert_eq!(
        preflight_req.header("access-control-request-headers"),
        Some("content-type, x-token")
    );

    // 4. Failed preflight blocks DELETE from ever reaching the server.
    let denied = fetcher.fetch_at(
        &FetchRequest::delete(format!("{}/deny-delete", server.origin))
            .origin(app_origin.clone())
            .mode(RequestMode::Cors)
            .credentials(CredentialsMode::Omit),
        t0,
    );
    assert_eq!(
        denied,
        Err(FetchError::Cors(CorsError::PreflightMethodNotAllowed(
            "DELETE".into()
        )))
    );
    assert!(
        server
            .recorded()
            .iter()
            .all(|r| !(r.method == "DELETE" && r.path == "/deny-delete"))
    );

    // 5. CredentialsMode::Include rejects wildcard ACAO, allows exact origin + ACAC: true,
    //    and enforces SameSite (sends SameSite=None; Secure, omits SameSite=Lax).
    let wild_cred = fetcher.fetch_at(
        &FetchRequest::get(format!("{}/cred-wild", server.origin))
            .origin(app_origin.clone())
            .mode(RequestMode::Cors)
            .credentials(CredentialsMode::Include),
        t0,
    );
    assert_eq!(
        wild_cred,
        Err(FetchError::Cors(CorsError::WildcardWithCredentials))
    );

    let target_url = Url::parse(&format!("{}/cred-ok", server.origin), None).unwrap();
    assert!(
        fetcher
            .cookies_mut()
            .set_cookie(&target_url, "lax=1; SameSite=Lax; Path=/", t0)
    );
    assert!(fetcher.cookies_mut().set_cookie(
        &target_url,
        "xs=2; SameSite=None; Secure; Path=/",
        t0
    ));

    let cred_ok = fetcher
        .fetch_at(
            &FetchRequest::get(format!("{}/cred-ok", server.origin))
                .origin(app_origin)
                .mode(RequestMode::Cors)
                .credentials(CredentialsMode::Include),
            t0 + 1,
        )
        .unwrap();
    assert_eq!(cred_ok.status, 200);
    assert_eq!(cred_ok.text_lossy(), "xs=2");
}

#[test]
fn last_modified_304_head_cache_hit_cache_modes_and_nocors_opaque() {
    let last_mod = "Wed, 21 Oct 2015 07:28:00 GMT";
    let server = TestServer::start(move |req| match (req.method.as_str(), req.path.as_str()) {
        ("GET" | "HEAD", "/asset") => {
            if req.header("if-modified-since") == Some(last_mod) {
                b"HTTP/1.1 304 Not Modified\r\nCache-Control: max-age=30\r\nConnection: close\r\n\r\n"
                    .to_vec()
            } else {
                let body: &[u8] = if req.method == "HEAD" { b"" } else { b"asset-bytes" };
                http_response(
                    "200 OK",
                    &[
                        ("Content-Type", "application/octet-stream"),
                        ("Last-Modified", last_mod),
                        ("Cache-Control", "max-age=30"),
                        ("X-Private", "secret"),
                    ],
                    body,
                )
            }
        }
        _ => http_response("404 Not Found", &[], b"not found"),
    });

    let mut fetcher = Fetcher::new("FeatherFetchIntegration/1.0").unwrap();
    let t0 = 1_700_000_000u64;
    let asset_url = format!("{}/asset", server.origin);

    // 1. Initial GET caches entry with Last-Modified.
    let r1 = fetcher.fetch_at(&FetchRequest::get(&asset_url), t0).unwrap();
    assert_eq!(r1.body, b"asset-bytes");
    assert!(!r1.from_cache);
    assert_eq!(server.hits(), 1);

    // 2. HEAD hits cached GET entry with 0 network hits and empty body!
    let head = fetcher
        .fetch_at(&FetchRequest::head(&asset_url), t0 + 10)
        .unwrap();
    assert_eq!(head.status, 200);
    assert!(head.from_cache);
    assert!(head.body.is_empty());
    assert_eq!(server.hits(), 1);

    // 3. CacheMode::NoCache forces revalidation even while fresh -> sends If-Modified-Since -> 304!
    let reval = fetcher
        .fetch_at(
            &FetchRequest::get(&asset_url).cache_mode(CacheMode::NoCache),
            t0 + 15,
        )
        .unwrap();
    assert!(reval.from_cache);
    assert!(reval.revalidated);
    assert_eq!(reval.body, b"asset-bytes");
    assert_eq!(server.hits(), 2);
    assert_eq!(
        server.recorded()[1].header("if-modified-since"),
        Some(last_mod)
    );

    // 4. CacheMode::ForceCache serves stale entry without hitting network!
    let forced = fetcher
        .fetch_at(
            &FetchRequest::get(&asset_url).cache_mode(CacheMode::ForceCache),
            t0 + 10_000,
        )
        .unwrap();
    assert!(forced.from_cache);
    assert!(!forced.revalidated);
    assert_eq!(forced.body, b"asset-bytes");
    assert_eq!(server.hits(), 2);

    // 5. Cross-origin RequestMode::NoCors produces opaque response (headers hidden, opaque = true).
    let no_cors = fetcher
        .fetch_at(
            &FetchRequest::get(&asset_url)
                .origin(Origin::parse("https://other.example"))
                .mode(RequestMode::NoCors)
                .cache_mode(CacheMode::Reload),
            t0 + 20,
        )
        .unwrap();
    assert!(no_cors.opaque);
    assert!(no_cors.headers.is_empty());
    assert_eq!(no_cors.body, b"asset-bytes");
    assert_eq!(server.hits(), 3);

    // 6. trim_memory reclaims cache bytes cleanly.
    fetcher.trim_memory(0, t0 + 20);
    assert_eq!(fetcher.cache().bytes_used(), 0);
    assert!(fetcher.cache().is_empty());
}
