//! End-to-end integration tests exercising `Fetcher` over real local HTTP servers
//! via `feather_net::Client`.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use feather_fetch::{
    CacheMode, CancelToken, ContentRange, CookieJar, CorsError, CredentialsMode,
    DEFAULT_MAX_CACHE_BYTES, DomainBlocklist, FetchError, FetchRequest, Fetcher, HttpCache,
    Origin, RedirectMode, RequestMode, ResponseType, parse_range_header,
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
    let from_client = Fetcher::from_client(raw_client);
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

    let fetcher = Fetcher::new("FeatherFetchIntegration/1.0").unwrap();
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

    let fetcher = Fetcher::new("FeatherFetchIntegration/1.0").unwrap();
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

#[test]
fn range_206_and_416_synthesized_from_cache_and_live_206_does_not_poison_cache() {
    let payload: &'static [u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789"; // 36 bytes
    let server = TestServer::start(move |req| match (req.method.as_str(), req.path.as_str()) {
        ("GET", "/media.bin") | ("GET", "/live-only.bin") => {
            if let Some(range_val) = req.header("range")
                && let Some(specs) = parse_range_header(range_val)
                && specs.len() == 1
            {
                let total = payload.len() as u64;
                if let Some((start, end)) = specs[0].resolve(total) {
                    let cr = ContentRange::Range {
                        first: start,
                        last: end,
                        complete_length: Some(total),
                    }
                    .to_header_value();
                    return http_response(
                        "206 Partial Content",
                        &[
                            ("Content-Type", "application/octet-stream"),
                            ("Cache-Control", "max-age=120"),
                            ("Accept-Ranges", "bytes"),
                            ("Content-Range", &cr),
                        ],
                        &payload[start as usize..=end as usize],
                    );
                } else {
                    let cr = ContentRange::Unsatisfied {
                        complete_length: total,
                    }
                    .to_header_value();
                    return http_response(
                        "416 Range Not Satisfiable",
                        &[("Content-Range", &cr)],
                        b"",
                    );
                }
            }
            http_response(
                "200 OK",
                &[
                    ("Content-Type", "application/octet-stream"),
                    ("Cache-Control", "max-age=120"),
                    ("Accept-Ranges", "bytes"),
                ],
                payload,
            )
        }
        _ => http_response("404 Not Found", &[], b"not found"),
    });

    let fetcher = Fetcher::new("FeatherFetchRangeTest/1.0").unwrap();
    let t0 = 1_700_000_000u64;
    let media_url = format!("{}/media.bin", server.origin);
    let live_url = format!("{}/live-only.bin", server.origin);

    // 1. Live Range request on uncached URL hits server -> returns 206, does NOT cache!
    let live_206 = fetcher
        .fetch_at(&FetchRequest::get(&live_url).header("Range", "bytes=0-5"), t0)
        .unwrap();
    assert_eq!(live_206.status, 206);
    assert!(!live_206.from_cache);
    assert_eq!(live_206.body, b"ABCDEF");
    assert_eq!(live_206.header("content-range"), Some("bytes 0-5/36"));
    assert_eq!(server.hits(), 1);
    assert!(fetcher.cache().is_empty());

    // 2. Full GET on /media.bin caches the 200 OK representation (network hit #2).
    let full = fetcher.fetch_at(&FetchRequest::get(&media_url), t0).unwrap();
    assert_eq!(full.status, 200);
    assert!(!full.from_cache);
    assert_eq!(full.body, payload);
    assert_eq!(server.hits(), 2);
    assert_eq!(fetcher.cache().len(), 1);

    // 3. Closed Range GET served directly from cached 200 OK with 0 extra network hits!
    let r_mid = fetcher
        .fetch_at(
            &FetchRequest::get(&media_url).header("Range", "bytes=10-15"),
            t0 + 10,
        )
        .unwrap();
    assert_eq!(r_mid.status, 206);
    assert_eq!(r_mid.status_text, "Partial Content");
    assert!(r_mid.from_cache);
    assert_eq!(r_mid.body, b"KLMNOP");
    assert_eq!(r_mid.header("content-range"), Some("bytes 10-15/36"));
    assert_eq!(r_mid.header("content-length"), Some("6"));
    assert_eq!(r_mid.header("accept-ranges"), Some("bytes"));
    assert_eq!(server.hits(), 2);

    // 4. Suffix Range GET served from cache with 0 extra network hits!
    let r_suffix = fetcher
        .fetch_at(
            &FetchRequest::get(&media_url).header("Range", "bytes=-6"),
            t0 + 15,
        )
        .unwrap();
    assert_eq!(r_suffix.status, 206);
    assert!(r_suffix.from_cache);
    assert_eq!(r_suffix.body, b"456789");
    assert_eq!(r_suffix.header("content-range"), Some("bytes 30-35/36"));
    assert_eq!(server.hits(), 2);

    // 5. Unsatisfiable Range GET returns 416 Range Not Satisfiable from cache with 0 network hits!
    let r_416 = fetcher
        .fetch_at(
            &FetchRequest::get(&media_url).header("Range", "bytes=100-200"),
            t0 + 20,
        )
        .unwrap();
    assert_eq!(r_416.status, 416);
    assert_eq!(r_416.status_text, "Range Not Satisfiable");
    assert!(r_416.from_cache);
    assert!(r_416.body.is_empty());
    assert_eq!(r_416.header("content-range"), Some("bytes */36"));
    assert_eq!(server.hits(), 2);

    // 6. Reloading with a live Range request gets live 206 from server and NEVER overwrites
    //    the cached full 200 OK entry!
    let live_reload_206 = fetcher
        .fetch_at(
            &FetchRequest::get(&media_url)
                .cache_mode(CacheMode::Reload)
                .header("Range", "bytes=0-3"),
            t0 + 25,
        )
        .unwrap();
    assert_eq!(live_reload_206.status, 206);
    assert!(!live_reload_206.from_cache);
    assert_eq!(live_reload_206.body, b"ABCD");
    assert_eq!(server.hits(), 3);

    // Full 200 OK entry is still intact in cache!
    let still_full = fetcher
        .fetch_at(&FetchRequest::get(&media_url), t0 + 30)
        .unwrap();
    assert_eq!(still_full.status, 200);
    assert!(still_full.from_cache);
    assert_eq!(still_full.body, payload);
    assert_eq!(server.hits(), 3);
}

#[test]
fn domain_blocklist_blocks_subresources_redirects_and_tracks_counter_with_zero_network_hits() {
    let server = TestServer::start(|req| match req.path.as_str() {
        "/ok" => http_response("200 OK", &[("Access-Control-Allow-Origin", "*")], b"allowed"),
        "/bounce-to-tracker" => http_response(
            "302 Found",
            &[("Location", "http://pixel.doubleclick.net/track")],
            b"",
        ),
        _ => http_response("404 Not Found", &[], b"not found"),
    });

    // Build a blocklist containing `127.0.0.1` (our local server host) and `doubleclick.net`.
    let mut list = DomainBlocklist::parse("doubleclick.net\nads.example.com\n");
    assert!(list.add_domain("127.0.0.1"));
    let blocklist = Arc::new(list);

    let fetcher = Fetcher::new("FeatherFetchBlockerTest/1.0")
        .unwrap()
        .with_blocklist(Arc::clone(&blocklist));

    let t0 = 1_700_000_000u64;
    let url_ok = format!("{}/ok", server.origin);

    // 1. Subresource (Cors/NoCors) request to blocked host fails with BlockedByTracker and 0 hits!
    let blocked_cors = fetcher.fetch_at(
        &FetchRequest::get(&url_ok)
            .origin(Origin::parse("https://app.example"))
            .mode(RequestMode::Cors),
        t0,
    );
    assert!(matches!(blocked_cors, Err(FetchError::BlockedByTracker(_))));
    assert_eq!(server.hits(), 0);
    assert_eq!(blocklist.blocked_count(), 1);

    // Subdomain of blocked tracker domain is also blocked with 0 network hits!
    let blocked_sub = fetcher.fetch_at(
        &FetchRequest::get("http://sub.a.doubleclick.net/pixel.gif")
            .origin(Origin::parse("https://app.example"))
            .mode(RequestMode::NoCors),
        t0,
    );
    assert!(matches!(blocked_sub, Err(FetchError::BlockedByTracker(_))));
    assert_eq!(server.hits(), 0);
    assert_eq!(blocklist.blocked_count(), 2);

    // 2. Top-level Navigate is allowed while `block_top_level == false`.
    let nav_ok = fetcher
        .fetch_at(&FetchRequest::get(&url_ok).mode(RequestMode::Navigate), t0)
        .unwrap();
    assert_eq!(nav_ok.status, 200);
    assert_eq!(nav_ok.text_lossy(), "allowed");
    assert_eq!(server.hits(), 1);
    assert_eq!(blocklist.blocked_count(), 2);

    // 3. Enabling `block_top_level` blocks Navigate too (0 extra network hits).
    blocklist.set_block_top_level(true);
    let nav_blocked = fetcher.fetch_at(&FetchRequest::get(&url_ok).mode(RequestMode::Navigate), t0);
    assert!(matches!(nav_blocked, Err(FetchError::BlockedByTracker(_))));
    assert_eq!(server.hits(), 1);
    assert_eq!(blocklist.blocked_count(), 3);

    // 4. Disabling the blocklist live allows subresource requests through to the server!
    blocklist.set_enabled(false);
    let allowed_now = fetcher
        .fetch_at(
            &FetchRequest::get(&url_ok)
                .origin(Origin::parse("https://app.example"))
                .mode(RequestMode::Cors),
            t0,
        )
        .unwrap();
    assert_eq!(allowed_now.status, 200);
    assert_eq!(server.hits(), 2);

    // 5. Redirect hop to a blocked tracker domain is caught on the redirect hop!
    let tracker_only = Arc::new(
        DomainBlocklist::parse("doubleclick.net\n").with_block_top_level(true),
    );
    fetcher.set_blocklist(Some(Arc::clone(&tracker_only)));
    let bounce = fetcher.fetch_at(
        &FetchRequest::get(format!("{}/bounce-to-tracker", server.origin)),
        t0,
    );
    assert!(matches!(
        bounce,
        Err(FetchError::BlockedByTracker(ref u)) if u == "http://pixel.doubleclick.net/track"
    ));
    assert_eq!(tracker_only.blocked_count(), 1);
    assert_eq!(server.hits(), 3);
}

#[test]
fn fetcher_profile_persistence_cookies_and_cache_reload_zero_network_hits() {
    let server = TestServer::start(|req| match req.path.as_str() {
        "/session" => http_response(
            "200 OK",
            &[
                ("Set-Cookie", "persist=yes; Path=/; Max-Age=3600; HttpOnly"),
                ("Set-Cookie", "ephemeral=no; Path=/"),
                ("Cache-Control", "max-age=600"),
            ],
            b"cached-page-body",
        ),
        "/check" => {
            let cookie = req.header("cookie").unwrap_or("");
            http_response("200 OK", &[], cookie.as_bytes())
        }
        _ => http_response("404 Not Found", &[], b"not found"),
    });

    let t0 = 1_700_000_000u64;
    let dir = std::env::temp_dir().join(format!(
        "feather_fetch_profile_int_{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    let cookie_path = dir.join("cookies.bin");
    let cache_path = dir.join("cache.bin");

    // Session 1: fetch /session, persist cookie jar and HTTP cache to disk.
    let fetcher1 = Fetcher::new("FeatherProfileTest/1.0").unwrap();
    let session_url = format!("{}/session", server.origin);
    let r1 = fetcher1.fetch_at(&FetchRequest::get(&session_url), t0).unwrap();
    assert_eq!(r1.text_lossy(), "cached-page-body");
    assert_eq!(server.hits(), 1);

    fetcher1.cookies().save_to_file(&cookie_path, t0 + 1).unwrap();
    fetcher1.cache().save_to_file(&cache_path).unwrap();

    // Session 2: fresh Fetcher loads persisted profile state.
    let loaded_cookies = CookieJar::load_from_file(&cookie_path, t0 + 10).unwrap();
    let loaded_cache = HttpCache::load_from_file(&cache_path, DEFAULT_MAX_CACHE_BYTES).unwrap();
    let fetcher2 = Fetcher::new("FeatherProfileTest/1.0")
        .unwrap()
        .with_cookies(loaded_cookies)
        .with_cache(loaded_cache);

    // /session is served directly from reloaded cache with 0 extra network hits!
    let r2 = fetcher2
        .fetch_at(&FetchRequest::get(&session_url), t0 + 20)
        .unwrap();
    assert!(r2.from_cache);
    assert_eq!(r2.text_lossy(), "cached-page-body");
    assert_eq!(server.hits(), 1);

    // /check sends ONLY the persistent `persist=yes` cookie, NOT session-only `ephemeral=no`!
    let check = fetcher2
        .fetch_at(&FetchRequest::get(format!("{}/check", server.origin)), t0 + 21)
        .unwrap();
    assert_eq!(check.text_lossy(), "persist=yes");
    assert_eq!(server.hits(), 2);

    let _ = std::fs::remove_dir_all(&dir);
}

fn read_http_head(stream: &mut TcpStream) -> Option<RecordedRequest> {
    let mut raw = Vec::new();
    let mut buf = [0u8; 4096];
    let header_end = loop {
        if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos + 4;
        }
        match stream.read(&mut buf) {
            Ok(0) | Err(_) => return None,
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
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            headers.push((k.trim().to_owned(), v.trim().to_owned()));
        }
    }
    Some(RecordedRequest {
        method,
        path,
        headers,
        body: raw[header_end..].to_vec(),
    })
}

#[test]
fn fetch_stream_redirect_sets_cookie_and_delivers_chunk_before_eof() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let start_url = format!("{origin}/start");
    let stream_url = format!("{origin}/stream");

    let (allow_chunk2_tx, allow_chunk2_rx) = mpsc::channel::<()>();
    let (cookie_seen_tx, cookie_seen_rx) = mpsc::channel::<Option<String>>();

    let server = thread::spawn(move || {
        // Hop 1: 302 redirect that sets an HttpOnly cookie (SameSite=None; Secure for cross-site CORS).
        let (mut sock1, _) = listener.accept().unwrap();
        let req1 = read_http_head(&mut sock1).unwrap();
        assert_eq!(req1.method, "GET");
        assert_eq!(req1.path, "/start");
        let origin_hdr = req1.header("origin").unwrap_or("");
        let resp1 = format!(
            "HTTP/1.1 302 Found\r\n\
             Location: /stream\r\n\
             Set-Cookie: sid=streamed42; HttpOnly; SameSite=None; Secure; Path=/\r\n\
             Access-Control-Allow-Origin: {origin_hdr}\r\n\
             Access-Control-Allow-Credentials: true\r\n\
             Content-Length: 13\r\n\
             Connection: close\r\n\r\n\
             redirect-body"
        );
        sock1.write_all(resp1.as_bytes()).unwrap();
        sock1.flush().unwrap();
        drop(sock1);

        // Hop 2: final chunked streaming response; verifies cookie from hop 1 arrived,
        // sends headers + chunk 1, then waits until the client proves it received chunk 1
        // before sending chunk 2 and EOF!
        let (mut sock2, _) = listener.accept().unwrap();
        let req2 = read_http_head(&mut sock2).unwrap();
        assert_eq!(req2.method, "GET");
        assert_eq!(req2.path, "/stream");
        let _ = cookie_seen_tx.send(req2.header("cookie").map(str::to_owned));
        let origin_hdr2 = req2.header("origin").unwrap_or("");

        let head2 = format!(
            "HTTP/1.1 200 OK\r\n\
             Content-Type: text/event-stream; charset=UTF-8\r\n\
             Access-Control-Allow-Origin: {origin_hdr2}\r\n\
             Access-Control-Allow-Credentials: true\r\n\
             Access-Control-Expose-Headers: X-Stream-Id\r\n\
             X-Stream-Id: s-1\r\n\
             X-Secret: hidden\r\n\
             Transfer-Encoding: chunked\r\n\
             Connection: close\r\n\r\n"
        );
        sock2.write_all(head2.as_bytes()).unwrap();
        sock2.write_all(b"8\r\nchunk-1\n\r\n").unwrap();
        sock2.flush().unwrap();

        allow_chunk2_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("client must read chunk-1 before server sends chunk-2");

        sock2.write_all(b"8\r\nchunk-2\n\r\n0\r\n\r\n").unwrap();
        sock2.flush().unwrap();
    });

    let fetcher = Fetcher::new("FeatherFetchStreamTest/1.0").unwrap();
    let req = FetchRequest::get(&start_url)
        .origin(Origin::parse("https://app.example"))
        .mode(RequestMode::Cors)
        .credentials(CredentialsMode::Include);

    let mut stream = fetcher.fetch_stream(&req, None).unwrap();

    // Headers and redirect metadata arrived BEFORE chunk 2 is ever written!
    assert_eq!(stream.status(), 200);
    assert_eq!(stream.status_text(), "OK");
    assert_eq!(stream.url(), stream_url);
    assert_eq!(stream.url_list(), &[start_url, stream_url]);
    assert!(stream.redirected());
    assert!(!stream.from_cache());
    assert_eq!(stream.cors_type(), ResponseType::Cors);
    assert!(stream.cors());
    assert!(!stream.opaque());
    assert_eq!(stream.header("x-stream-id"), Some("s-1"));
    assert_eq!(stream.header("x-secret"), None);
    assert_eq!(stream.media_type().as_deref(), Some("text/event-stream"));
    assert_eq!(stream.charset().as_deref(), Some("utf-8"));
    assert_eq!(
        cookie_seen_rx.recv_timeout(Duration::from_secs(2)).unwrap().as_deref(),
        Some("sid=streamed42")
    );

    // Read chunk 1 completely BEFORE releasing the server to send chunk 2!
    let mut got1 = Vec::new();
    let mut buf = [0u8; 4096];
    while got1.len() < 8 {
        let n = stream.read_chunk(&mut buf).unwrap();
        assert!(n > 0);
        got1.extend_from_slice(&buf[..n]);
    }
    assert_eq!(got1, b"chunk-1\n");
    assert_eq!(stream.bytes_read(), 8);

    // Release server to write chunk 2 + EOF, then read via std::io::Read.
    allow_chunk2_tx.send(()).unwrap();
    let mut got2 = Vec::new();
    stream.read_to_end(&mut got2).unwrap();
    assert_eq!(got2, b"chunk-2\n");
    assert_eq!(stream.bytes_read(), 16);
    assert_eq!(stream.read_chunk(&mut buf).unwrap(), 0);

    // Cookie from hop 1 remains stored in the jar (and hidden from document.cookie as HttpOnly).
    let parsed_stream_url = Url::parse(stream.url(), None).unwrap();
    assert_eq!(
        fetcher
            .cookies()
            .document_cookie(&parsed_stream_url, 1_700_000_000),
        ""
    );
    assert!(
        fetcher
            .cookies()
            .cookies()
            .iter()
            .any(|c| c.name == "sid" && c.value == "streamed42" && c.http_only)
    );

    server.join().unwrap();
}

#[test]
fn fetch_stream_serves_fresh_cache_range_and_304_with_zero_extra_hits() {
    let server = TestServer::start(|req| match (req.method.as_str(), req.path.as_str()) {
        ("GET", "/cached") => {
            if req.header("if-none-match") == Some("\"e1\"") {
                b"HTTP/1.1 304 Not Modified\r\nETag: \"e1\"\r\nCache-Control: max-age=120\r\nX-Reval: ok\r\nConnection: close\r\n\r\n"
                    .to_vec()
            } else {
                http_response(
                    "200 OK",
                    &[
                        ("Content-Type", "text/plain; charset=utf-8"),
                        ("ETag", "\"e1\""),
                        ("Cache-Control", "max-age=120"),
                    ],
                    b"hello-cached-stream",
                )
            }
        }
        _ => http_response("404 Not Found", &[], b"not found"),
    });

    let fetcher = Fetcher::new("FeatherFetchStreamCache/1.0").unwrap();
    let t0 = 1_700_000_000u64;
    let url = format!("{}/cached", server.origin);

    // 1. Initial `fetch_stream` populates the HTTP cache via bounded teeing on EOF.
    let s1 = fetcher
        .fetch_stream_at(&FetchRequest::get(&url), t0, None)
        .unwrap();
    assert!(!s1.from_cache());
    assert_eq!(s1.cors_type(), ResponseType::Basic);
    assert_eq!(s1.content_length(), Some(19));
    let r1 = s1.read_all().unwrap();
    assert_eq!(r1.body, b"hello-cached-stream");
    assert_eq!(r1.cors_type(), ResponseType::Basic);
    assert_eq!(server.hits(), 1);
    assert_eq!(fetcher.cache().len(), 1);

    // 2. Fresh cache hit via `fetch_stream` makes 0 network hits (backed by Cursor<Vec<u8>>).
    let mut s2 = fetcher
        .fetch_stream_at(&FetchRequest::get(format!("{url}#frag")), t0 + 10, None)
        .unwrap();
    assert!(s2.from_cache());
    assert!(!s2.revalidated());
    assert_eq!(s2.status(), 200);
    assert_eq!(s2.status_text(), "OK");
    assert_eq!(s2.url(), url);
    assert_eq!(s2.url_list(), std::slice::from_ref(&url));
    assert_eq!(s2.cors_type(), ResponseType::Basic);
    assert_eq!(server.hits(), 1);

    // Partial chunk read followed by `read_all` returns remaining bytes cleanly.
    let mut head5 = [0u8; 5];
    assert_eq!(s2.read_chunk(&mut head5).unwrap(), 5);
    assert_eq!(&head5, b"hello");
    assert_eq!(s2.bytes_read(), 5);
    let rest = s2.read_all().unwrap();
    assert!(rest.from_cache);
    assert_eq!(rest.body, b"-cached-stream");

    // 3. Cache-synthesized 206 Partial Content via `fetch_stream`: 0 network hits!
    let s_206 = fetcher
        .fetch_stream_at(
            &FetchRequest::get(&url).header("Range", "bytes=6-11"),
            t0 + 20,
            None,
        )
        .unwrap();
    assert!(s_206.from_cache());
    assert_eq!(s_206.status(), 206);
    assert_eq!(s_206.header("content-range"), Some("bytes 6-11/19"));
    assert_eq!(s_206.content_length(), Some(6));
    assert_eq!(s_206.read_all().unwrap().body, b"cached");
    assert_eq!(server.hits(), 1);

    // 4. Cache-synthesized 416 Range Not Satisfiable via `fetch_stream`: 0 network hits!
    let s_416 = fetcher
        .fetch_stream_at(
            &FetchRequest::get(&url).header("Range", "bytes=100-200"),
            t0 + 25,
            None,
        )
        .unwrap();
    assert!(s_416.from_cache());
    assert_eq!(s_416.status(), 416);
    assert!(s_416.read_all().unwrap().body.is_empty());
    assert_eq!(server.hits(), 1);

    // 5. Stale entry revalidates via 304 Not Modified and serves refreshed body from Cursor!
    let mut s_reval = fetcher
        .fetch_stream_at(&FetchRequest::get(&url), t0 + 300, None)
        .unwrap();
    assert!(s_reval.from_cache());
    assert!(s_reval.revalidated());
    assert_eq!(s_reval.header("x-reval"), Some("ok"));
    assert_eq!(server.hits(), 2);
    let mut reval_bytes = Vec::new();
    s_reval.read_to_end(&mut reval_bytes).unwrap();
    assert_eq!(reval_bytes, b"hello-cached-stream");

    // 6. Canceling a token before reading a cached stream aborts with FetchError::Canceled.
    let tok = CancelToken::new();
    let mut s_cancel = fetcher
        .fetch_stream_at(&FetchRequest::get(&url), t0 + 310, Some(&tok))
        .unwrap();
    assert!(s_cancel.from_cache());
    tok.cancel();
    let mut tmp = [0u8; 16];
    assert_eq!(s_cancel.read_chunk(&mut tmp).unwrap_err(), FetchError::Canceled);
}

#[test]
fn fetch_cancellable_and_fetch_stream_abort_stalled_requests_under_250ms() {
    // 1. Stalled `fetch_cancellable` waiting on response headers aborts in < 250ms.
    {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/stall-headers", listener.local_addr().unwrap());
        let (connected_tx, connected_rx) = mpsc::channel::<()>();
        let (release_tx, release_rx) = mpsc::channel::<()>();

        let server = thread::spawn(move || {
            let (mut sock, _) = listener.accept().unwrap();
            if read_http_head(&mut sock).is_some() {
                let _ = connected_tx.send(());
                let _ = release_rx.recv_timeout(Duration::from_secs(5));
            }
        });

        let fetcher = Fetcher::new("FeatherFetchCancelTest/1.0").unwrap();
        let token = CancelToken::new();
        let worker_token = token.clone();
        let worker_fetcher = fetcher.clone();
        let worker_url = url.clone();
        let worker = thread::spawn(move || {
            worker_fetcher.fetch_cancellable(&FetchRequest::get(&worker_url), &worker_token)
        });

        connected_rx.recv_timeout(Duration::from_secs(3)).unwrap();
        thread::sleep(Duration::from_millis(20));

        let started = Instant::now();
        token.cancel();
        let res = worker.join().unwrap();
        let elapsed = started.elapsed();

        let _ = release_tx.send(());
        server.join().unwrap();

        assert_eq!(res.unwrap_err(), FetchError::Canceled);
        assert!(
            elapsed < Duration::from_millis(250),
            "fetch_cancellable abort took {elapsed:?} (limit 250ms)"
        );
    }

    // 2. Stalled CORS preflight `OPTIONS` in `fetch_cancellable` aborts in < 250ms.
    {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/stall-preflight", listener.local_addr().unwrap());
        let (connected_tx, connected_rx) = mpsc::channel::<String>();
        let (release_tx, release_rx) = mpsc::channel::<()>();

        let server = thread::spawn(move || {
            let (mut sock, _) = listener.accept().unwrap();
            if let Some(req) = read_http_head(&mut sock) {
                let _ = connected_tx.send(req.method);
                let _ = release_rx.recv_timeout(Duration::from_secs(5));
            }
        });

        let fetcher = Fetcher::new("FeatherFetchCancelPreflight/1.0").unwrap();
        let token = CancelToken::new();
        let worker_token = token.clone();
        let worker_url = url.clone();
        let worker = thread::spawn(move || {
            let req = FetchRequest::put(&worker_url)
                .origin(Origin::parse("https://app.example"))
                .mode(RequestMode::Cors)
                .header("X-Custom", "1");
            fetcher.fetch_cancellable(&req, &worker_token)
        });

        assert_eq!(
            connected_rx.recv_timeout(Duration::from_secs(3)).unwrap(),
            "OPTIONS"
        );
        thread::sleep(Duration::from_millis(20));

        let started = Instant::now();
        token.cancel();
        let res = worker.join().unwrap();
        let elapsed = started.elapsed();

        let _ = release_tx.send(());
        server.join().unwrap();

        assert_eq!(res.unwrap_err(), FetchError::Canceled);
        assert!(
            elapsed < Duration::from_millis(250),
            "CORS preflight cancel took {elapsed:?} (limit 250ms)"
        );
    }

    // 3. Stalled `fetch_stream` waiting on headers aborts in < 250ms.
    {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/stall-stream-open", listener.local_addr().unwrap());
        let (connected_tx, connected_rx) = mpsc::channel::<()>();
        let (release_tx, release_rx) = mpsc::channel::<()>();

        let server = thread::spawn(move || {
            let (mut sock, _) = listener.accept().unwrap();
            if read_http_head(&mut sock).is_some() {
                let _ = connected_tx.send(());
                let _ = release_rx.recv_timeout(Duration::from_secs(5));
            }
        });

        let fetcher = Fetcher::new("FeatherFetchStreamCancelOpen/1.0").unwrap();
        let token = CancelToken::new();
        let worker_token = token.clone();
        let worker_url = url.clone();
        let worker = thread::spawn(move || {
            fetcher.fetch_stream(&FetchRequest::get(&worker_url), Some(&worker_token))
        });

        connected_rx.recv_timeout(Duration::from_secs(3)).unwrap();
        thread::sleep(Duration::from_millis(20));

        let started = Instant::now();
        token.cancel();
        let res = worker.join().unwrap();
        let elapsed = started.elapsed();

        let _ = release_tx.send(());
        server.join().unwrap();

        assert_eq!(res.unwrap_err(), FetchError::Canceled);
        assert!(
            elapsed < Duration::from_millis(250),
            "fetch_stream open abort took {elapsed:?} (limit 250ms)"
        );
    }

    // 4. Stalled `fetch_stream` blocked mid-body on `read_chunk` aborts in < 250ms,
    //    and `std::io::Read` maps cancellation to `ConnectionAborted` (never `Interrupted`).
    {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/stall-stream-body", listener.local_addr().unwrap());
        let (release_tx, release_rx) = mpsc::channel::<()>();

        let server = thread::spawn(move || {
            let (mut sock, _) = listener.accept().unwrap();
            if read_http_head(&mut sock).is_some() {
                let _ = sock.write_all(
                    b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n8\r\nchunk-1\n\r\n",
                );
                let _ = sock.flush();
                let _ = release_rx.recv_timeout(Duration::from_secs(5));
            }
        });

        let fetcher = Fetcher::new("FeatherFetchStreamCancelBody/1.0").unwrap();
        let token = CancelToken::new();
        let mut stream = fetcher
            .fetch_stream(&FetchRequest::get(&url), Some(&token))
            .unwrap();

        let mut first = [0u8; 64];
        let n = stream.read_chunk(&mut first).unwrap();
        assert_eq!(&first[..n], b"chunk-1\n");

        let (reading_tx, reading_rx) = mpsc::channel::<()>();
        let worker = thread::spawn(move || {
            let _ = reading_tx.send(());
            let mut buf = [0u8; 64];
            let err = stream.read_chunk(&mut buf).unwrap_err();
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

        let _ = release_tx.send(());
        server.join().unwrap();

        assert_eq!(err, FetchError::Canceled);
        assert_eq!(io_err.kind(), std::io::ErrorKind::ConnectionAborted);
        assert_eq!(
            io_err
                .get_ref()
                .and_then(|e| e.downcast_ref::<FetchError>()),
            Some(&FetchError::Canceled)
        );
        assert!(
            elapsed < Duration::from_millis(250),
            "fetch_stream mid-body abort took {elapsed:?} (limit 250ms)"
        );
    }
}

#[test]
fn domain_blocklist_and_response_types_on_fetch_stream() {
    let server = TestServer::start(|req| match req.path.as_str() {
        "/ok" => http_response(
            "200 OK",
            &[
                ("Content-Type", "text/plain"),
                ("Access-Control-Allow-Origin", "*"),
            ],
            b"stream-allowed",
        ),
        "/bounce-to-tracker" => http_response(
            "302 Found",
            &[("Location", "http://pixel.doubleclick.net/track")],
            b"going to tracker",
        ),
        "/manual-redir" => http_response(
            "302 Found",
            &[
                ("Location", "/ok"),
                ("Access-Control-Allow-Origin", "*"),
            ],
            b"redir body",
        ),
        _ => http_response("404 Not Found", &[], b"not found"),
    });

    let mut list = DomainBlocklist::parse("doubleclick.net\n");
    assert!(list.add_domain("127.0.0.1"));
    let blocklist = Arc::new(list);

    let fetcher = Fetcher::new("FeatherFetchStreamBlocker/1.0")
        .unwrap()
        .with_blocklist(Arc::clone(&blocklist));

    let url_ok = format!("{}/ok", server.origin);

    // 1. Subresource `fetch_stream` blocked before hitting the network (0 hits!).
    let blocked = fetcher.fetch_stream(
        &FetchRequest::get(&url_ok)
            .origin(Origin::parse("https://app.example"))
            .mode(RequestMode::Cors),
        None,
    );
    assert!(matches!(blocked, Err(FetchError::BlockedByTracker(_))));
    assert_eq!(server.hits(), 0);
    assert_eq!(blocklist.blocked_count(), 1);

    // 2. Top-level Navigate `fetch_stream` allowed when `blocks_top_level() == false`.
    let nav = fetcher
        .fetch_stream(&FetchRequest::get(&url_ok).mode(RequestMode::Navigate), None)
        .unwrap();
    assert_eq!(nav.status(), 200);
    assert_eq!(nav.cors_type(), ResponseType::Basic);
    assert_eq!(nav.read_all().unwrap().text_lossy(), "stream-allowed");
    assert_eq!(server.hits(), 1);

    // 3. Enabling `block_top_level` blocks Navigate `fetch_stream` with 0 extra hits.
    blocklist.set_block_top_level(true);
    let nav_blocked =
        fetcher.fetch_stream(&FetchRequest::get(&url_ok).mode(RequestMode::Navigate), None);
    assert!(matches!(nav_blocked, Err(FetchError::BlockedByTracker(_))));
    assert_eq!(server.hits(), 1);
    assert_eq!(blocklist.blocked_count(), 2);

    // 4. Redirect hop to a blocked tracker domain fails on the hop without hitting tracker!
    let tracker_only = Arc::new(
        DomainBlocklist::parse("doubleclick.net\n").with_block_top_level(true),
    );
    fetcher.set_blocklist(Some(Arc::clone(&tracker_only)));
    let bounce = fetcher.fetch_stream(
        &FetchRequest::get(format!("{}/bounce-to-tracker", server.origin)),
        None,
    );
    assert!(matches!(
        bounce,
        Err(FetchError::BlockedByTracker(ref u)) if u == "http://pixel.doubleclick.net/track"
    ));
    assert_eq!(tracker_only.blocked_count(), 1);
    assert_eq!(server.hits(), 2);

    // 5. NoCors cross-origin `fetch_stream` exposes ResponseType::Opaque + internal_header.
    fetcher.set_blocklist(None);
    let opaque_stream = fetcher
        .fetch_stream(
            &FetchRequest::get(&url_ok)
                .origin(Origin::parse("https://other.example"))
                .mode(RequestMode::NoCors),
            None,
        )
        .unwrap();
    assert_eq!(opaque_stream.cors_type(), ResponseType::Opaque);
    assert!(opaque_stream.opaque());
    assert!(opaque_stream.headers().is_empty());
    assert_eq!(opaque_stream.internal_header("content-type"), Some("text/plain"));
    let opaque_resp = opaque_stream.read_all().unwrap();
    assert!(opaque_resp.opaque);
    assert_eq!(opaque_resp.cors_type(), ResponseType::Opaque);
    assert_eq!(opaque_resp.body, b"stream-allowed");

    // 6. Manual redirect outside Navigate produces ResponseType::OpaqueRedirect with status 0.
    let op_redir = fetcher
        .fetch_stream(
            &FetchRequest::get(format!("{}/manual-redir", server.origin))
                .origin(Origin::parse("https://other.example"))
                .mode(RequestMode::Cors)
                .redirect(RedirectMode::Manual),
            None,
        )
        .unwrap();
    assert_eq!(op_redir.cors_type(), ResponseType::OpaqueRedirect);
    assert!(op_redir.opaque_redirect());
    assert_eq!(op_redir.status(), 0);
    assert!(op_redir.headers().is_empty());
    assert!(op_redir.read_all().unwrap().body.is_empty());
}

#[test]
fn fetch_stream_mid_drop_does_not_poison_cache_cors_error_zero_buf_and_custom_transport() {
    let server = TestServer::start(|req| match req.path.as_str() {
        "/cacheable" => http_response(
            "200 OK",
            &[
                ("Content-Type", "text/plain"),
                ("Cache-Control", "max-age=300"),
            ],
            b"0123456789abcdef",
        ),
        "/no-cors-hdr" => http_response("200 OK", &[], b"blocked-body"),
        _ => http_response("404 Not Found", &[], b"not found"),
    });

    let fetcher = Fetcher::new("FeatherFetchStreamEdge/1.0").unwrap();
    let t0 = 1_700_000_000u64;
    let url = format!("{}/cacheable", server.origin);

    // 1. Reading only part of a cacheable stream and dropping it must NOT populate cache.
    {
        let mut partial = fetcher
            .fetch_stream_at(&FetchRequest::get(&url), t0, None)
            .unwrap();
        // Zero-length buffer read must not mark EOF.
        assert_eq!(partial.read_chunk(&mut []).unwrap(), 0);
        assert_eq!(partial.bytes_read(), 0);
        let mut first4 = [0u8; 4];
        assert_eq!(partial.read_chunk(&mut first4).unwrap(), 4);
        assert_eq!(&first4, b"0123");
    }
    assert_eq!(server.hits(), 1);
    assert!(fetcher.cache().is_empty());

    // 2. Reading a cacheable stream all the way to EOF via `read_chunk` populates cache.
    {
        let mut full = fetcher
            .fetch_stream_at(&FetchRequest::get(&url), t0 + 1, None)
            .unwrap();
        let mut collected = Vec::new();
        let mut buf = [0u8; 5];
        loop {
            let n = full.read_chunk(&mut buf).unwrap();
            if n == 0 {
                break;
            }
            collected.extend_from_slice(&buf[..n]);
        }
        assert_eq!(collected, b"0123456789abcdef");
    }
    assert_eq!(server.hits(), 2);
    assert_eq!(fetcher.cache().len(), 1);

    // 3. Subsequent `fetch_stream` serves from cache with 0 extra network hits; zero-len buf safe.
    let mut cached = fetcher
        .fetch_stream_at(&FetchRequest::get(&url), t0 + 5, None)
        .unwrap();
    assert!(cached.from_cache());
    assert_eq!(cached.read_chunk(&mut []).unwrap(), 0);
    assert_eq!(cached.bytes_read(), 0);
    assert_eq!(cached.read_all().unwrap().body, b"0123456789abcdef");
    assert_eq!(server.hits(), 2);

    // 4. Cross-origin CORS failure rejects `fetch_stream` before returning any body stream.
    let cors_fail = fetcher.fetch_stream_at(
        &FetchRequest::get(format!("{}/no-cors-hdr", server.origin))
            .origin(Origin::parse("https://app.example"))
            .mode(RequestMode::Cors),
        t0 + 6,
        None,
    );
    assert!(matches!(
        cors_fail,
        Err(FetchError::Cors(CorsError::MissingAllowOrigin))
    ));

    // 5. Custom `Transport` works seamlessly with `fetch_stream` and `fetch_cancellable`.
    struct MockTransport {
        calls: AtomicUsize,
    }
    impl feather_fetch::Transport for MockTransport {
        fn send(
            &self,
            request: &feather_net::Request<'_>,
        ) -> Result<feather_net::Response, feather_net::Error> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(feather_net::Response {
                url: request.url.to_owned(),
                status: 200,
                status_text: "OK".to_owned(),
                headers: vec![("Content-Type".to_owned(), "text/plain".to_owned())],
                body: b"from-mock-transport".to_vec(),
            })
        }
    }

    let mock = Arc::new(MockTransport {
        calls: AtomicUsize::new(0),
    });
    let mock_fetcher = Fetcher::new("FeatherFetchMock/1.0")
        .unwrap()
        .with_transport(Arc::clone(&mock) as Arc<dyn feather_fetch::Transport>);

    let tok = CancelToken::new();
    let streamed = mock_fetcher
        .fetch_stream(&FetchRequest::get("http://mock.test/item"), Some(&tok))
        .unwrap();
    assert_eq!(streamed.status(), 200);
    assert_eq!(streamed.read_all().unwrap().body, b"from-mock-transport");
    assert_eq!(mock.calls.load(Ordering::SeqCst), 1);

    let canc = mock_fetcher
        .fetch_cancellable(&FetchRequest::get("http://mock.test/item"), &tok)
        .unwrap();
    assert_eq!(canc.body, b"from-mock-transport");
    assert_eq!(mock.calls.load(Ordering::SeqCst), 2);

    tok.cancel();
    assert_eq!(
        mock_fetcher.fetch_cancellable(&FetchRequest::get("http://mock.test/item"), &tok),
        Err(FetchError::Canceled)
    );
    assert!(matches!(
        mock_fetcher.fetch_stream(&FetchRequest::get("http://mock.test/item"), Some(&tok)),
        Err(FetchError::Canceled)
    ));
    assert_eq!(mock.calls.load(Ordering::SeqCst), 2);
}
