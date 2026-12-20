//! Integration tests verifying `feather-security` enforcement (CSP Level 3,
//! Subresource Integrity, Referrer-Policy, Mixed Content) and live end-to-end
//! Chrome DevTools Protocol (CDP) driving the real Feather Rust engine over
//! real TCP and RFC 6455 WebSocket connections.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use feather_cdp::json::JsonValue;
use feather_cdp::ws::{
    DEFAULT_MAX_FRAME_BYTES, DEFAULT_MAX_MESSAGE_BYTES, Opcode, WsMessage, read_message,
    write_frame,
};
use feather_layout::Images;
use feather_security::{
    CspDisposition, Directive, ReferrerPolicy, base64_decode, base64_encode, sha256,
};
use feather_style::Rgba;
use feather_viewer::{
    BrowserSession, RenderOptions, load, render, start_cdp_server,
};

/// Generates a real 4x4 green PNG once via `feather_gfx::Surface`.
fn sample_png() -> &'static [u8] {
    static PNG: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
    PNG.get_or_init(|| {
        let mut surface = feather_gfx::Surface::new(4, 4, 1.0).unwrap();
        surface.clear(feather_gfx::Color::rgb(0, 160, 0)).unwrap();
        let file = std::path::Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join("cdp-security-sample-4x4.png");
        surface.save_png(&file).unwrap();
        let bytes = std::fs::read(&file).unwrap();
        let _ = std::fs::remove_file(&file);
        bytes
    })
}

/// Recorded HTTP request seen by [`TestHttpServer`].
#[derive(Debug, Clone)]
struct RecordedHttpRequest {
    path: String,
    headers: HashMap<String, String>,
}

/// Canned HTTP response served by [`TestHttpServer`].
#[derive(Debug, Clone)]
struct HttpReply {
    status: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl HttpReply {
    fn new(status: &str, content_type: &str, body: impl Into<Vec<u8>>) -> Self {
        Self {
            status: status.to_owned(),
            headers: vec![
                ("Content-Type".to_owned(), content_type.to_owned()),
                ("Cache-Control".to_owned(), "no-store".to_owned()),
            ],
            body: body.into(),
        }
    }

    fn header(mut self, name: &str, value: &str) -> Self {
        self.headers.push((name.to_owned(), value.to_owned()));
        self
    }
}

/// Minimal loopback HTTP/1.1 test server with clean shutdown and request logging.
struct TestHttpServer {
    origin: String,
    addr: std::net::SocketAddr,
    requests: Arc<Mutex<Vec<RecordedHttpRequest>>>,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl TestHttpServer {
    fn start<F>(handler: F) -> Self
    where
        F: Fn(&str) -> HttpReply + Send + Sync + 'static,
    {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let origin = format!("http://{addr}");
        let requests = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let handler = Arc::new(handler);

        let req_log = Arc::clone(&requests);
        let stop_flag = Arc::clone(&stop);
        let handle = thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                if stop_flag.load(Ordering::Acquire) {
                    break;
                }
                let req_log = Arc::clone(&req_log);
                let handler = Arc::clone(&handler);
                thread::spawn(move || serve_once(stream, &req_log, &*handler));
            }
        });

        Self {
            origin,
            addr,
            requests,
            stop,
            handle: Some(handle),
        }
    }

    fn origin(&self) -> &str {
        &self.origin
    }

    fn requests(&self) -> Vec<RecordedHttpRequest> {
        self.requests.lock().unwrap().clone()
    }
}

impl Drop for TestHttpServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        let _ = TcpStream::connect_timeout(&self.addr, Duration::from_millis(100));
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

fn serve_once(
    mut stream: TcpStream,
    log: &Mutex<Vec<RecordedHttpRequest>>,
    handler: &dyn Fn(&str) -> HttpReply,
) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let mut raw = Vec::new();
    let mut buf = [0u8; 2048];
    while !raw.windows(4).any(|w| w == b"\r\n\r\n") {
        match stream.read(&mut buf) {
            Ok(0) | Err(_) => return,
            Ok(n) => {
                raw.extend_from_slice(&buf[..n]);
                // Reject binary / TLS ClientHello immediately on this plain-HTTP test server.
                if raw.first() == Some(&0x16) || raw.len() > 64 * 1024 {
                    return;
                }
            }
        }
    }
    let text = String::from_utf8_lossy(&raw);
    let mut lines = text.split("\r\n");
    let request_line = lines.next().unwrap_or("");
    let path = request_line
        .split_ascii_whitespace()
        .nth(1)
        .unwrap_or("/")
        .to_owned();
    let mut headers = HashMap::new();
    for line in lines {
        if line.is_empty() {
            break;
        }
        if let Some((k, v)) = line.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_owned());
        }
    }
    log.lock()
        .unwrap()
        .push(RecordedHttpRequest { path: path.clone(), headers });

    let reply = handler(&path);
    let mut head = format!("HTTP/1.1 {}\r\n", reply.status);
    for (k, v) in &reply.headers {
        head.push_str(&format!("{k}: {v}\r\n"));
    }
    head.push_str(&format!(
        "Content-Length: {}\r\nConnection: close\r\n\r\n",
        reply.body.len()
    ));
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(&reply.body);
    let _ = stream.flush();
}

// =========================================================================
// 1. CSP Level 3 Enforcement (style-src, nonce, sha256, img-src, font-src,
//    <meta>, and Report-Only)
// =========================================================================

#[test]
fn csp_blocks_cross_origin_and_inline_styles_unless_nonce_or_hash_matches() {
    let _ = sample_png();

    // Cross-origin server hosting a disallowed stylesheet.
    let cross_server = TestHttpServer::start(|path| match path {
        "/evil.css" => HttpReply::new("200 OK", "text/css", b"p { color: rgb(255, 0, 0); }"),
        _ => HttpReply::new("404 Not Found", "text/plain", b"not found"),
    });
    let cross_origin = cross_server.origin().to_owned();

    let hashed_css = "h2 { color: rgb(0, 128, 0); }";
    let hashed_b64 = base64_encode(&sha256(hashed_css.as_bytes()));

    let main_server = TestHttpServer::start({
        let cross_origin = cross_origin.clone();
        let hashed_b64 = hashed_b64.clone();
        move |path| match path {
            "/strict" => {
                let html = format!(
                    "<!doctype html><head>\
                     <link rel=stylesheet href='/same.css'>\
                     <link rel=stylesheet href='{cross_origin}/evil.css'>\
                     <style>p {{ color: rgb(255, 0, 0); }}</style>\
                     <style nonce='good-nonce'>h1 {{ color: rgb(0, 0, 255); }}</style>\
                     <style>{hashed_css}</style>\
                     </head><body><h1>Title</h1><h2>Sub</h2><p>Body</p><img src='/pic.png'></body>"
                );
                let csp = format!(
                    "style-src 'self' 'nonce-good-nonce' 'sha256-{hashed_b64}'; img-src 'none'"
                );
                HttpReply::new("200 OK", "text/html; charset=utf-8", html)
                    .header("Content-Security-Policy", &csp)
            }
            "/same.css" => HttpReply::new("200 OK", "text/css", b"p { color: rgb(10, 20, 30); }"),
            "/import-evil.css" => HttpReply::new(
                "200 OK",
                "text/css",
                format!("@import url('{cross_origin}/evil.css'); p {{ color: rgb(10, 20, 30); }}"),
            ),
            "/import-blocked" => {
                let html = "<!doctype html><head>\
                            <link rel=stylesheet href='/import-evil.css'>\
                            </head><body><p>Import</p></body>";
                HttpReply::new("200 OK", "text/html; charset=utf-8", html)
                    .header("Content-Security-Policy", "style-src 'self'")
            }
            "/upgrade-insecure" => {
                let html = "<!doctype html><head>\
                            <link rel=stylesheet href='/same.css'>\
                            </head><body><p>Upgraded</p></body>";
                HttpReply::new("200 OK", "text/html; charset=utf-8", html)
                    .header("Content-Security-Policy", "upgrade-insecure-requests")
            }
            "/pic.png" => HttpReply::new("200 OK", "image/png", sample_png().to_vec()),
            "/report-only" => {
                let html = "<!doctype html><head>\
                            <link rel=stylesheet href='/same.css'>\
                            <style>h1 { color: rgb(0, 200, 0); }</style>\
                            </head><body><h1>RO</h1><p>Text</p><img src='/pic.png'></body>";
                HttpReply::new("200 OK", "text/html; charset=utf-8", html).header(
                    "Content-Security-Policy-Report-Only",
                    "style-src 'none'; img-src 'none'",
                )
            }
            "/meta-csp" => {
                let html = "<!doctype html><head>\
                            <meta http-equiv='Content-Security-Policy' content=\"style-src 'none'; font-src 'none'\">\
                            <style>p { color: red; }</style>\
                            <link rel=stylesheet href='/same.css'>\
                            </head><body><p>Meta</p></body>";
                HttpReply::new("200 OK", "text/html; charset=utf-8", html)
            }
            "/font-blocked" => {
                let html = "<!doctype html><head>\
                            <style nonce='f1'>@font-face { font-family: Blocked; src: url('/font.ttf'); }</style>\
                            </head><body><p>Hello font</p></body>";
                HttpReply::new("200 OK", "text/html; charset=utf-8", html)
                    .header("Content-Security-Policy", "style-src 'nonce-f1'; font-src 'none'")
            }
            "/font.ttf" => HttpReply::new("200 OK", "font/ttf", b"dummy font"),
            _ => HttpReply::new("404 Not Found", "text/plain", b"not found"),
        }
    });

    let client = feather_net::Client::new("FeatherSecurityTest/1.0").unwrap();

    // --- Enforced CSP: style-src + nonce + sha256 + img-src 'none' ---
    let page = load(&client, &format!("{}/strict", main_server.origin())).unwrap();
    // Allowed sheets: `/same.css` + nonce `<style>` + sha256 `<style>` = 3.
    // Blocked: cross-origin `/evil.css` + un-nonced/un-hashed inline `<style>` = 2.
    assert_eq!(page.sheets.len(), 3, "failed={:?}", page.failed);
    assert_eq!(page.failed.len(), 2, "failed={:?}", page.failed);
    assert!(
        page.csp_violations().len() == 2
            && page
                .csp_violations()
                .iter()
                .all(|v| v.disposition == CspDisposition::Enforce),
        "violations={:?}",
        page.csp_violations()
    );
    // Cross-origin stylesheet must never have been fetched over the network!
    assert!(
        cross_server.requests().is_empty(),
        "blocked cross-origin CSS should not hit network: {:?}",
        cross_server.requests()
    );

    let drawn = render(&page, &client, &RenderOptions::default()).unwrap();
    let p = feather_style::query_selector(&page.document, page.document.root(), "p")
        .unwrap()
        .unwrap();
    let h1 = feather_style::query_selector(&page.document, page.document.root(), "h1")
        .unwrap()
        .unwrap();
    let h2 = feather_style::query_selector(&page.document, page.document.root(), "h2")
        .unwrap()
        .unwrap();
    // Same-origin CSS applied (`rgb(10, 20, 30)`), blocked red styles did not.
    assert_eq!(drawn.styles.get(p).color(), Rgba::rgb(10, 20, 30));
    // Nonce-matched `<style>` applied (`rgb(0, 0, 255)`).
    assert_eq!(drawn.styles.get(h1).color(), Rgba::rgb(0, 0, 255));
    // SHA-256-matched `<style>` applied (`rgb(0, 128, 0)`).
    assert_eq!(drawn.styles.get(h2).color(), Rgba::rgb(0, 128, 0));

    // `img-src 'none'` blocked `/pic.png` and recorded both failure and violation.
    assert_eq!(drawn.images.len(), 0);
    assert!(drawn.images.image("/pic.png").is_none());
    assert_eq!(drawn.images.failed.len(), 1);
    assert!(drawn.images.failed[0].1.contains("Content-Security-Policy"));
    assert_eq!(drawn.images.csp_violations.len(), 1);
    assert_eq!(
        drawn.images.csp_violations[0].effective_directive,
        Directive::ImgSrc
    );
    assert!(
        !main_server.requests().iter().any(|r| r.path == "/pic.png"),
        "blocked image must not hit network"
    );

    // --- Report-Only CSP: allows stylesheets & images while recording violations ---
    let ro_page = load(&client, &format!("{}/report-only", main_server.origin())).unwrap();
    assert_eq!(ro_page.sheets.len(), 2, "report-only must allow stylesheets");
    assert!(ro_page.failed.is_empty());
    assert_eq!(ro_page.csp_violations().len(), 2);
    assert!(
        ro_page
            .csp_violations()
            .iter()
            .all(|v| v.disposition == CspDisposition::ReportOnly)
    );
    let ro_drawn = render(&ro_page, &client, &RenderOptions::default()).unwrap();
    assert_eq!(
        ro_drawn.images.len(),
        1,
        "report-only must allow image load: {:?}",
        ro_drawn.images.failed
    );
    assert!(ro_drawn.images.failed.is_empty());
    assert_eq!(ro_drawn.images.csp_violations.len(), 1);
    assert_eq!(
        ro_drawn.images.csp_violations[0].disposition,
        CspDisposition::ReportOnly
    );

    // --- `<meta http-equiv="Content-Security-Policy">` enforcement ---
    let meta_page = load(&client, &format!("{}/meta-csp", main_server.origin())).unwrap();
    assert!(meta_page.sheets.is_empty());
    assert_eq!(meta_page.failed.len(), 2);
    assert_eq!(meta_page.csp_violations().len(), 2);

    // --- `font-src 'none'` blocks `@font-face` font loading ---
    let font_page = load(&client, &format!("{}/font-blocked", main_server.origin())).unwrap();
    assert!(font_page.fonts.is_empty());
    assert_eq!(font_page.failed.len(), 1);
    assert!(font_page.failed[0].1.contains("Content-Security-Policy"));
    assert!(
        font_page
            .csp_violations()
            .iter()
            .any(|v| v.effective_directive == Directive::FontSrc)
    );
    assert!(
        !main_server.requests().iter().any(|r| r.path == "/font.ttf"),
        "blocked font must not hit network"
    );

    // --- `@import` cross-origin stylesheet is blocked by `style-src 'self'` ---
    let import_page = load(&client, &format!("{}/import-blocked", main_server.origin())).unwrap();
    assert_eq!(import_page.sheets.len(), 1);
    assert_eq!(import_page.failed.len(), 1);
    assert!(import_page.failed[0].1.contains("Content-Security-Policy"));
    assert_eq!(import_page.csp_violations().len(), 1);
    assert!(
        cross_server.requests().is_empty(),
        "blocked @import must not hit cross-origin server"
    );

    // --- `upgrade-insecure-requests` rewrites `http:` subresource to `https:` ---
    let before_same_hits = main_server
        .requests()
        .iter()
        .filter(|r| r.path == "/same.css")
        .count();
    let upg_page = load(
        &client,
        &format!("{}/upgrade-insecure", main_server.origin()),
    )
    .unwrap();
    let after_same_hits = main_server
        .requests()
        .iter()
        .filter(|r| r.path == "/same.css")
        .count();
    assert!(upg_page.csp().should_upgrade_insecure_requests());
    // Plain HTTP server cannot serve the upgraded HTTPS request, and no
    // plaintext HTTP GET for `/same.css` occurred.
    assert_eq!(before_same_hits, after_same_hits);
    assert!(upg_page.sheets.is_empty());
    assert_eq!(upg_page.failed.len(), 1);
}

// =========================================================================
// 2. Subresource Integrity (SRI) Enforcement
// =========================================================================

#[test]
fn sri_allows_valid_hash_and_rejects_mismatched_stylesheet() {
    let valid_css = b"p { color: rgb(0, 150, 50); }";
    let wrong_css = b"p { color: rgb(220, 0, 0); }";
    let valid_digest = base64_encode(&sha256(valid_css));
    let bogus_digest = base64_encode(&sha256(b"completely different bytes"));

    let server = TestHttpServer::start({
        let valid_digest = valid_digest.clone();
        let bogus_digest = bogus_digest.clone();
        move |path| match path {
            "/sri-good" => {
                let html = format!(
                    "<!doctype html><head>\
                     <link rel=stylesheet href='/good.css' integrity='sha256-{valid_digest}'>\
                     </head><body><p>Good</p></body>"
                );
                HttpReply::new("200 OK", "text/html; charset=utf-8", html)
            }
            "/sri-bad" => {
                let html = format!(
                    "<!doctype html><head>\
                     <link rel=stylesheet href='/bad.css' integrity='sha256-{bogus_digest}'>\
                     </head><body><p>Bad</p></body>"
                );
                HttpReply::new("200 OK", "text/html; charset=utf-8", html)
            }
            "/good.css" => HttpReply::new("200 OK", "text/css", valid_css.to_vec()),
            "/bad.css" => HttpReply::new("200 OK", "text/css", wrong_css.to_vec()),
            _ => HttpReply::new("404 Not Found", "text/plain", b"not found"),
        }
    });

    let client = feather_net::Client::new("FeatherSriTest/1.0").unwrap();

    // Valid SRI: stylesheet loads and styles apply.
    let good_page = load(&client, &format!("{}/sri-good", server.origin())).unwrap();
    assert_eq!(good_page.sheets.len(), 1, "failed={:?}", good_page.failed);
    assert!(good_page.failed.is_empty());
    let good_drawn = render(&good_page, &client, &RenderOptions::default()).unwrap();
    let p = feather_style::query_selector(&good_page.document, good_page.document.root(), "p")
        .unwrap()
        .unwrap();
    assert_eq!(good_drawn.styles.get(p).color(), Rgba::rgb(0, 150, 50));

    // Invalid SRI: stylesheet is rejected and failure is recorded.
    let bad_page = load(&client, &format!("{}/sri-bad", server.origin())).unwrap();
    assert!(bad_page.sheets.is_empty());
    assert_eq!(bad_page.failed.len(), 1);
    assert!(
        bad_page.failed[0].1.contains("Subresource Integrity"),
        "{:?}",
        bad_page.failed
    );
    let bad_drawn = render(&bad_page, &client, &RenderOptions::default()).unwrap();
    let p_bad = feather_style::query_selector(&bad_page.document, bad_page.document.root(), "p")
        .unwrap()
        .unwrap();
    assert_ne!(bad_drawn.styles.get(p_bad).color(), Rgba::rgb(220, 0, 0));
}

// =========================================================================
// 3. Referrer-Policy Enforcement via BrowserSession (feather-fetch)
// =========================================================================

#[test]
fn referrer_policy_controls_referer_header_across_subresource_fetches() {
    let _ = sample_png();

    // Second origin to verify cross-origin vs same-origin Referer behavior.
    let cross_server = TestHttpServer::start(|path| match path {
        "/cross.css" => HttpReply::new("200 OK", "text/css", b"body { margin: 0; }"),
        _ => HttpReply::new("404 Not Found", "text/plain", b"not found"),
    });
    let cross_origin = cross_server.origin().to_owned();

    let main_server = TestHttpServer::start({
        let cross_origin = cross_origin.clone();
        move |path| {
            let route = path.split('?').next().unwrap_or(path);
            match route {
                "/no-ref/page" => HttpReply::new(
                    "200 OK",
                    "text/html; charset=utf-8",
                    b"<!doctype html><link rel=stylesheet href='/css/no-ref.css'><img src='/img/no-ref.png'>"
                        .to_vec(),
                )
                .header("Referrer-Policy", "no-referrer"),
                "/origin/page" => HttpReply::new(
                    "200 OK",
                    "text/html; charset=utf-8",
                    b"<!doctype html><link rel=stylesheet href='/css/origin.css'><img src='/img/origin.png'>"
                        .to_vec(),
                )
                .header("Referrer-Policy", "origin"),
                "/sowco/page" => {
                    let html = format!(
                        "<!doctype html><link rel=stylesheet href='/css/sowco-same.css'>\
                         <link rel=stylesheet href='{cross_origin}/cross.css'>"
                    );
                    HttpReply::new("200 OK", "text/html; charset=utf-8", html)
                        .header("Referrer-Policy", "strict-origin-when-cross-origin")
                }
                "/meta-origin/page" => HttpReply::new(
                    "200 OK",
                    "text/html; charset=utf-8",
                    b"<!doctype html><meta name='referrer' content='origin'>\
                      <link rel=stylesheet href='/css/meta-origin.css'>"
                        .to_vec(),
                ),
                p if p.starts_with("/css/") => {
                    HttpReply::new("200 OK", "text/css", b"p { color: black; }")
                }
                p if p.starts_with("/img/") => {
                    HttpReply::new("200 OK", "image/png", sample_png().to_vec())
                }
                _ => HttpReply::new("404 Not Found", "text/plain", b"not found"),
            }
        }
    });

    let mut session = BrowserSession::new("FeatherReferrerTest/1.0").unwrap();
    let origin = main_server.origin();
    let origin_with_slash = format!("{origin}/");

    // 1. `no-referrer`: neither stylesheet nor image sends a `Referer` header.
    let p1 = session.load(&format!("{origin}/no-ref/page?secret=1")).unwrap();
    assert_eq!(p1.referrer_policy(), ReferrerPolicy::NoReferrer);
    let _ = session.render(&p1, &RenderOptions::default()).unwrap();

    // 2. `origin`: stylesheet and image both receive origin-only `Referer`.
    let p2 = session.load(&format!("{origin}/origin/page?secret=2")).unwrap();
    assert_eq!(p2.referrer_policy(), ReferrerPolicy::Origin);
    let _ = session.render(&p2, &RenderOptions::default()).unwrap();

    // 3. `strict-origin-when-cross-origin`: full URL (minus fragment) same-origin,
    //    origin-only cross-origin.
    let p3 = session
        .load(&format!("{origin}/sowco/page?tab=3#frag"))
        .unwrap();
    assert_eq!(
        p3.referrer_policy(),
        ReferrerPolicy::StrictOriginWhenCrossOrigin
    );

    // 4. `<meta name="referrer" content="origin">` overrides default policy.
    let p4 = session
        .load(&format!("{origin}/meta-origin/page?x=4"))
        .unwrap();
    assert_eq!(p4.referrer_policy(), ReferrerPolicy::Origin);

    let main_reqs = main_server.requests();
    let referer_for = |reqs: &[RecordedHttpRequest], target_path: &str| -> Option<String> {
        reqs.iter()
            .find(|r| r.path == target_path)
            .and_then(|r| r.headers.get("referer").cloned())
    };

    assert_eq!(referer_for(&main_reqs, "/css/no-ref.css"), None);
    assert_eq!(referer_for(&main_reqs, "/img/no-ref.png"), None);
    assert_eq!(
        referer_for(&main_reqs, "/css/origin.css").as_deref(),
        Some(origin_with_slash.as_str())
    );
    assert_eq!(
        referer_for(&main_reqs, "/img/origin.png").as_deref(),
        Some(origin_with_slash.as_str())
    );
    assert_eq!(
        referer_for(&main_reqs, "/css/sowco-same.css").as_deref(),
        Some(format!("{origin}/sowco/page?tab=3").as_str())
    );
    assert_eq!(
        referer_for(&main_reqs, "/css/meta-origin.css").as_deref(),
        Some(origin_with_slash.as_str())
    );

    let cross_reqs = cross_server.requests();
    assert_eq!(
        referer_for(&cross_reqs, "/cross.css").as_deref(),
        Some(origin_with_slash.as_str())
    );
}

// =========================================================================
// 4. Live End-to-End CDP over Real TCP + RFC 6455 WebSocket
// =========================================================================

fn http_get_json(port: u16, path: &str) -> JsonValue {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let req = format!(
        "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
    );
    stream.write_all(req.as_bytes()).unwrap();
    let mut resp = Vec::new();
    stream.read_to_end(&mut resp).unwrap();
    let text = String::from_utf8(resp).unwrap();
    let (head, body) = text.split_once("\r\n\r\n").unwrap();
    assert!(head.starts_with("HTTP/1.1 200 "), "unexpected head: {head}");
    JsonValue::parse(body).unwrap()
}

struct WsTestClient {
    reader: BufReader<TcpStream>,
    writer: TcpStream,
    next_id: i64,
    pending_events: Vec<JsonValue>,
}

impl WsTestClient {
    fn connect(port: u16, path: &str) -> Self {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
        stream.set_nodelay(true).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        stream
            .set_write_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let req = format!(
            "GET {path} HTTP/1.1\r\n\
             Host: 127.0.0.1:{port}\r\n\
             Upgrade: websocket\r\n\
             Connection: Upgrade\r\n\
             Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\
             Sec-WebSocket-Version: 13\r\n\
             \r\n"
        );
        stream.write_all(req.as_bytes()).unwrap();
        stream.flush().unwrap();

        let writer = stream.try_clone().unwrap();
        let mut reader = BufReader::new(stream);
        let mut status_line = String::new();
        reader.read_line(&mut status_line).unwrap();
        assert!(
            status_line.starts_with("HTTP/1.1 101 "),
            "expected 101 Switching Protocols, got: {status_line}"
        );
        loop {
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            if line == "\r\n" || line == "\n" || line.is_empty() {
                break;
            }
        }
        Self {
            reader,
            writer,
            next_id: 1,
            pending_events: Vec::new(),
        }
    }

    fn send_rpc_async(
        &mut self,
        method: &str,
        params: JsonValue,
        session_id: Option<&str>,
    ) -> i64 {
        let id = self.next_id;
        self.next_id += 1;
        let mut req = JsonValue::obj([
            ("id", JsonValue::from(id)),
            ("method", JsonValue::from(method)),
            ("params", params),
        ]);
        if let Some(sid) = session_id {
            req.set("sessionId", JsonValue::from(sid));
        }
        let payload = req.to_json_string();
        write_frame(
            &mut self.writer,
            Opcode::Text,
            true,
            payload.as_bytes(),
            Some([0x12, 0x34, 0x56, 0x78]),
        )
        .unwrap();
        id
    }

    fn send_rpc(
        &mut self,
        method: &str,
        params: JsonValue,
        session_id: Option<&str>,
    ) -> JsonValue {
        let id = self.send_rpc_async(method, params, session_id);

        loop {
            let msg = self.read_json_message();
            if msg.get("id").and_then(JsonValue::as_i64) == Some(id) {
                return msg;
            }
            self.pending_events.push(msg);
        }
    }

    fn read_json_message(&mut self) -> JsonValue {
        let msg = read_message(
            &mut self.reader,
            false,
            DEFAULT_MAX_FRAME_BYTES,
            DEFAULT_MAX_MESSAGE_BYTES,
            None,
            |_| Ok(()),
        )
        .unwrap();
        match msg {
            WsMessage::Text(text) => JsonValue::parse(&text).unwrap(),
            other => panic!("expected WebSocket text frame, got {other:?}"),
        }
    }

    fn take_or_wait_event(&mut self, method: &str) -> JsonValue {
        if let Some(pos) = self
            .pending_events
            .iter()
            .position(|ev| ev.get("method").and_then(JsonValue::as_str) == Some(method))
        {
            return self.pending_events.remove(pos);
        }
        loop {
            let msg = self.read_json_message();
            if msg.get("method").and_then(JsonValue::as_str) == Some(method) {
                return msg;
            }
            self.pending_events.push(msg);
        }
    }

    fn close(mut self) {
        let _ = write_frame(
            &mut self.writer,
            Opcode::Close,
            true,
            &1000_u16.to_be_bytes(),
            Some([0xAA, 0xBB, 0xCC, 0xDD]),
        );
    }
}

#[test]
fn live_cdp_end_to_end_drives_real_feather_engine() {
    let site = TestHttpServer::start(|path| match path {
        "/page1" => HttpReply::new(
            "200 OK",
            "text/html; charset=utf-8",
            "<!doctype html>\
             <html><head><title>Feather Home</title>\
             <style>\
               body { margin: 0; background: #ffffff; }\
               h1 { margin: 10px; font-size: 24px; }\
               a#go { display: block; margin: 10px; width: 220px; height: 60px; background: #2266cc; color: #ffffff; }\
             </style>\
             </head><body>\
               <h1>Hello Feather</h1>\
               <a id='go' href='/page2'>Go to Page Two</a>\
             </body></html>",
        ),
        "/page2" => HttpReply::new(
            "200 OK",
            "text/html; charset=utf-8",
            "<!doctype html>\
             <html><head><title>Feather Page Two</title></head>\
             <body><h1>Page Two</h1><p>Navigated via CDP click!</p></body></html>",
        ),
        _ => HttpReply::new("404 Not Found", "text/plain", b"not found"),
    });

    let page1_url = format!("{}/page1", site.origin());
    let page2_url = format!("{}/page2", site.origin());

    let cdp = start_cdp_server(0, Some(&page1_url)).unwrap();
    let port = cdp.port();

    // 1. HTTP discovery: `/json/version` and `/json/list`.
    let version_json = http_get_json(port, "/json/version");
    assert!(
        version_json
            .get("Browser")
            .and_then(JsonValue::as_str)
            .is_some_and(|b| b.contains("Feather")),
        "version={version_json}"
    );
    let ws_browser_url = version_json
        .get("webSocketDebuggerUrl")
        .and_then(JsonValue::as_str)
        .unwrap();
    let ws_path = ws_browser_url
        .split_once(&format!("127.0.0.1:{port}"))
        .unwrap()
        .1;

    let list_json = http_get_json(port, "/json/list");
    let targets = list_json.as_array().unwrap();
    assert_eq!(targets.len(), 1);
    let target_id = targets[0]
        .get("id")
        .and_then(JsonValue::as_str)
        .unwrap()
        .to_owned();
    assert_eq!(
        targets[0].get("title").and_then(JsonValue::as_str),
        Some("Feather Home")
    );
    assert_eq!(
        targets[0].get("url").and_then(JsonValue::as_str),
        Some(page1_url.as_str())
    );

    // 2. Real RFC 6455 WebSocket session.
    let mut ws = WsTestClient::connect(port, ws_path);

    let bv = ws.send_rpc("Browser.getVersion", JsonValue::empty_object(), None);
    assert_eq!(
        bv.get("result")
            .and_then(|r| r.get("protocolVersion"))
            .and_then(JsonValue::as_str),
        Some("1.3")
    );

    // Attach to initial page target using flattened session multiplexing.
    let attach = ws.send_rpc(
        "Target.attachToTarget",
        JsonValue::obj([
            ("targetId", JsonValue::from(target_id.as_str())),
            ("flatten", JsonValue::Bool(true)),
        ]),
        None,
    );
    let session_id = attach
        .get("result")
        .and_then(|r| r.get("sessionId"))
        .and_then(JsonValue::as_str)
        .unwrap()
        .to_owned();

    // Page.enable
    let en = ws.send_rpc("Page.enable", JsonValue::empty_object(), Some(&session_id));
    assert!(en.get("result").is_some(), "Page.enable failed: {en}");

    // DOM.getDocument
    let doc_resp = ws.send_rpc("DOM.getDocument", JsonValue::empty_object(), Some(&session_id));
    let root = doc_resp.get("result").and_then(|r| r.get("root")).unwrap();
    let root_id = root.get("nodeId").and_then(JsonValue::as_i64).unwrap();
    assert_eq!(root.get("nodeType").and_then(JsonValue::as_i64), Some(9));
    assert_eq!(
        root.get("documentURL").and_then(JsonValue::as_str),
        Some(page1_url.as_str())
    );

    // DOM.querySelector for `h1` + DOM.getOuterHTML
    let h1_qs = ws.send_rpc(
        "DOM.querySelector",
        JsonValue::obj([
            ("nodeId", JsonValue::from(root_id)),
            ("selector", JsonValue::from("h1")),
        ]),
        Some(&session_id),
    );
    let h1_id = h1_qs
        .get("result")
        .and_then(|r| r.get("nodeId"))
        .and_then(JsonValue::as_i64)
        .unwrap();
    assert!(h1_id > 0);
    let h1_html = ws.send_rpc(
        "DOM.getOuterHTML",
        JsonValue::obj([("nodeId", JsonValue::from(h1_id))]),
        Some(&session_id),
    );
    assert_eq!(
        h1_html
            .get("result")
            .and_then(|r| r.get("outerHTML"))
            .and_then(JsonValue::as_str),
        Some("<h1>Hello Feather</h1>")
    );

    // DOM.querySelectorAll
    let qsa = ws.send_rpc(
        "DOM.querySelectorAll",
        JsonValue::obj([
            ("nodeId", JsonValue::from(root_id)),
            ("selector", JsonValue::from("h1, a")),
        ]),
        Some(&session_id),
    );
    let all_ids = qsa
        .get("result")
        .and_then(|r| r.get("nodeIds"))
        .and_then(JsonValue::as_array)
        .unwrap();
    assert_eq!(all_ids.len(), 2);

    // Page.captureScreenshot: verify real PNG magic bytes.
    let shot = ws.send_rpc(
        "Page.captureScreenshot",
        JsonValue::empty_object(),
        Some(&session_id),
    );
    let shot_b64 = shot
        .get("result")
        .and_then(|r| r.get("data"))
        .and_then(JsonValue::as_str)
        .unwrap();
    let png_bytes = base64_decode(shot_b64).unwrap();
    assert!(
        png_bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]),
        "screenshot must begin with PNG signature"
    );
    assert!(png_bytes.len() > 64);

    // Emulation.setDeviceMetricsOverride -> re-renders at 640x480!
    let emu = ws.send_rpc(
        "Emulation.setDeviceMetricsOverride",
        JsonValue::obj([
            ("width", JsonValue::from(640_i64)),
            ("height", JsonValue::from(480_i64)),
            ("deviceScaleFactor", JsonValue::from(1.0)),
            ("mobile", JsonValue::Bool(false)),
        ]),
        Some(&session_id),
    );
    assert!(emu.get("result").is_some(), "emulation failed: {emu}");
    let resized_shot = ws.send_rpc(
        "Page.captureScreenshot",
        JsonValue::empty_object(),
        Some(&session_id),
    );
    let resized_png = base64_decode(
        resized_shot
            .get("result")
            .and_then(|r| r.get("data"))
            .and_then(JsonValue::as_str)
            .unwrap(),
    )
    .unwrap();
    assert!(resized_png.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]));
    // PNG IHDR width/height live at big-endian bytes 16..20 and 20..24.
    let ihdr_w = u32::from_be_bytes(resized_png[16..20].try_into().unwrap());
    let ihdr_h = u32::from_be_bytes(resized_png[20..24].try_into().unwrap());
    assert_eq!((ihdr_w, ihdr_h), (640, 480));

    // Runtime.evaluate for built-in document properties + structured -32000 error for arbitrary JS.
    let title_eval = ws.send_rpc(
        "Runtime.evaluate",
        JsonValue::obj([("expression", JsonValue::from("document.title"))]),
        Some(&session_id),
    );
    assert_eq!(
        title_eval
            .get("result")
            .and_then(|r| r.get("result"))
            .and_then(|r| r.get("value"))
            .and_then(JsonValue::as_str),
        Some("Feather Home")
    );
    let href_eval = ws.send_rpc(
        "Runtime.evaluate",
        JsonValue::obj([("expression", JsonValue::from("location.href"))]),
        Some(&session_id),
    );
    assert_eq!(
        href_eval
            .get("result")
            .and_then(|r| r.get("result"))
            .and_then(|r| r.get("value"))
            .and_then(JsonValue::as_str),
        Some(page1_url.as_str())
    );
    let compat_eval = ws.send_rpc(
        "Runtime.evaluate",
        JsonValue::obj([("expression", JsonValue::from("document.compatMode"))]),
        Some(&session_id),
    );
    assert_eq!(
        compat_eval
            .get("result")
            .and_then(|r| r.get("result"))
            .and_then(|r| r.get("value"))
            .and_then(JsonValue::as_str),
        Some("CSS1Compat")
    );
    // Any expression runs in the page's own engine.
    let sum = ws.send_rpc(
        "Runtime.evaluate",
        JsonValue::obj([("expression", JsonValue::from("1 + 2"))]),
        Some(&session_id),
    );
    let sum = sum.get("result").and_then(|r| r.get("result"));
    assert_eq!(sum.and_then(|r| r.get("type")).and_then(JsonValue::as_str), Some("number"));
    assert_eq!(sum.and_then(|r| r.get("value")).and_then(JsonValue::as_f64), Some(3.0));
    let thrown = ws.send_rpc(
        "Runtime.evaluate",
        JsonValue::obj([("expression", JsonValue::from("null.x"))]),
        Some(&session_id),
    );
    assert!(
        thrown
            .get("result")
            .and_then(|r| r.get("exceptionDetails"))
            .is_some(),
        "{thrown:?}"
    );

    // DOM.querySelector + DOM.getBoxModel on `<a id="go">`, then click its center!
    let link_qs = ws.send_rpc(
        "DOM.querySelector",
        JsonValue::obj([
            ("nodeId", JsonValue::from(root_id)),
            ("selector", JsonValue::from("a#go")),
        ]),
        Some(&session_id),
    );
    let link_id = link_qs
        .get("result")
        .and_then(|r| r.get("nodeId"))
        .and_then(JsonValue::as_i64)
        .unwrap();
    assert!(link_id > 0);

    let box_resp = ws.send_rpc(
        "DOM.getBoxModel",
        JsonValue::obj([("nodeId", JsonValue::from(link_id))]),
        Some(&session_id),
    );
    let border = box_resp
        .get("result")
        .and_then(|r| r.get("model"))
        .and_then(|m| m.get("border"))
        .and_then(JsonValue::as_array)
        .unwrap();
    assert_eq!(border.len(), 8);
    let x0 = border[0].as_f64().unwrap();
    let y0 = border[1].as_f64().unwrap();
    let x1 = border[4].as_f64().unwrap();
    let y1 = border[5].as_f64().unwrap();
    assert!(x1 - x0 >= 200.0 && y1 - y0 >= 50.0, "border={border:?}");
    let click_x = (x0 + x1) * 0.5;
    let click_y = (y0 + y1) * 0.5;

    // Input.dispatchMouseEvent clicking the link -> triggers navigation & Page.loadEventFired!
    let click_resp = ws.send_rpc(
        "Input.dispatchMouseEvent",
        JsonValue::obj([
            ("type", JsonValue::from("mousePressed")),
            ("x", JsonValue::from(click_x)),
            ("y", JsonValue::from(click_y)),
            ("button", JsonValue::from("left")),
        ]),
        Some(&session_id),
    );
    assert!(click_resp.get("result").is_some(), "click failed: {click_resp}");
    // A click is a press and a release on the same element, as in Chrome.
    let release_resp = ws.send_rpc(
        "Input.dispatchMouseEvent",
        JsonValue::obj([
            ("type", JsonValue::from("mouseReleased")),
            ("x", JsonValue::from(click_x)),
            ("y", JsonValue::from(click_y)),
            ("button", JsonValue::from("left")),
        ]),
        Some(&session_id),
    );
    assert!(release_resp.get("result").is_some(), "release failed: {release_resp}");

    let load_ev = ws.take_or_wait_event("Page.loadEventFired");
    assert_eq!(
        load_ev.get("sessionId").and_then(JsonValue::as_str),
        Some(session_id.as_str())
    );
    assert!(
        load_ev
            .get("params")
            .and_then(|p| p.get("timestamp"))
            .and_then(JsonValue::as_f64)
            .is_some()
    );

    // Verify we are now on Page Two via DOM.getDocument + DOM.querySelector + DOM.getOuterHTML!
    let doc2 = ws.send_rpc("DOM.getDocument", JsonValue::empty_object(), Some(&session_id));
    let root2 = doc2.get("result").and_then(|r| r.get("root")).unwrap();
    let root2_id = root2.get("nodeId").and_then(JsonValue::as_i64).unwrap();
    assert_eq!(
        root2.get("documentURL").and_then(JsonValue::as_str),
        Some(page2_url.as_str())
    );
    let h1_2_qs = ws.send_rpc(
        "DOM.querySelector",
        JsonValue::obj([
            ("nodeId", JsonValue::from(root2_id)),
            ("selector", JsonValue::from("h1")),
        ]),
        Some(&session_id),
    );
    let h1_2_id = h1_2_qs
        .get("result")
        .and_then(|r| r.get("nodeId"))
        .and_then(JsonValue::as_i64)
        .unwrap();
    let h1_2_html = ws.send_rpc(
        "DOM.getOuterHTML",
        JsonValue::obj([("nodeId", JsonValue::from(h1_2_id))]),
        Some(&session_id),
    );
    assert_eq!(
        h1_2_html
            .get("result")
            .and_then(|r| r.get("outerHTML"))
            .and_then(JsonValue::as_str),
        Some("<h1>Page Two</h1>")
    );

    // Verify Page.getNavigationHistory contains both page1 and page2.
    let hist = ws.send_rpc(
        "Page.getNavigationHistory",
        JsonValue::empty_object(),
        Some(&session_id),
    );
    assert_eq!(
        hist.get("result")
            .and_then(|r| r.get("currentIndex"))
            .and_then(JsonValue::as_i64),
        Some(1)
    );
    let entries = hist
        .get("result")
        .and_then(|r| r.get("entries"))
        .and_then(JsonValue::as_array)
        .unwrap();
    assert_eq!(entries.len(), 2);
    assert_eq!(
        entries[0].get("url").and_then(JsonValue::as_str),
        Some(page1_url.as_str())
    );
    assert_eq!(
        entries[1].get("url").and_then(JsonValue::as_str),
        Some(page2_url.as_str())
    );

    // Verify Page.navigate & Page.reload emit Page.loadEventFired cleanly.
    let nav_resp = ws.send_rpc(
        "Page.navigate",
        JsonValue::obj([("url", JsonValue::from(page1_url.as_str()))]),
        Some(&session_id),
    );
    assert!(
        nav_resp
            .get("result")
            .and_then(|r| r.get("frameId"))
            .and_then(JsonValue::as_str)
            .is_some()
    );
    let _ = ws.take_or_wait_event("Page.loadEventFired");

    let reload_resp = ws.send_rpc("Page.reload", JsonValue::empty_object(), Some(&session_id));
    assert!(reload_resp.get("result").is_some());
    let _ = ws.take_or_wait_event("Page.loadEventFired");

    // Multi-tab lifecycle: Target.createTarget -> Target.closeTarget.
    let created = ws.send_rpc(
        "Target.createTarget",
        JsonValue::obj([("url", JsonValue::from(page1_url.as_str()))]),
        None,
    );
    let new_tid = created
        .get("result")
        .and_then(|r| r.get("targetId"))
        .and_then(JsonValue::as_str)
        .unwrap()
        .to_owned();
    let all_targets = ws.send_rpc("Target.getTargets", JsonValue::empty_object(), None);
    assert_eq!(
        all_targets
            .get("result")
            .and_then(|r| r.get("targetInfos"))
            .and_then(JsonValue::as_array)
            .unwrap()
            .len(),
        2
    );
    let closed = ws.send_rpc(
        "Target.closeTarget",
        JsonValue::obj([("targetId", JsonValue::from(new_tid.as_str()))]),
        None,
    );
    assert_eq!(
        closed
            .get("result")
            .and_then(|r| r.get("success"))
            .and_then(JsonValue::as_bool),
        Some(true)
    );

    // Cleanly close WebSocket and shut down CDP server + engine worker thread.
    ws.close();
    cdp.shutdown();
}

/// The border-box centre of the element `selector` matches, through
/// `DOM.getDocument`, `DOM.querySelector` and `DOM.getBoxModel`.
fn element_center(ws: &mut WsTestClient, session_id: &str, selector: &str) -> (f64, f64) {
    let doc = ws.send_rpc("DOM.getDocument", JsonValue::empty_object(), Some(session_id));
    let root_id = doc
        .get("result")
        .and_then(|r| r.get("root"))
        .and_then(|r| r.get("nodeId"))
        .and_then(JsonValue::as_i64)
        .unwrap();
    let found = ws.send_rpc(
        "DOM.querySelector",
        JsonValue::obj([
            ("nodeId", JsonValue::from(root_id)),
            ("selector", JsonValue::from(selector)),
        ]),
        Some(session_id),
    );
    let node_id = found
        .get("result")
        .and_then(|r| r.get("nodeId"))
        .and_then(JsonValue::as_i64)
        .unwrap();
    let model = ws.send_rpc(
        "DOM.getBoxModel",
        JsonValue::obj([("nodeId", JsonValue::from(node_id))]),
        Some(session_id),
    );
    let border = model
        .get("result")
        .and_then(|r| r.get("model"))
        .and_then(|m| m.get("border"))
        .and_then(JsonValue::as_array)
        .unwrap();
    let x0 = border[0].as_f64().unwrap();
    let y0 = border[1].as_f64().unwrap();
    let x1 = border[4].as_f64().unwrap();
    let y1 = border[5].as_f64().unwrap();
    ((x0 + x1) / 2.0, (y0 + y1) / 2.0)
}

fn mouse(ws: &mut WsTestClient, session_id: &str, kind: &str, (x, y): (f64, f64)) {
    let reply = ws.send_rpc(
        "Input.dispatchMouseEvent",
        JsonValue::obj([
            ("type", JsonValue::from(kind)),
            ("x", JsonValue::from(x)),
            ("y", JsonValue::from(y)),
            ("button", JsonValue::from("left")),
        ]),
        Some(session_id),
    );
    assert!(reply.get("result").is_some(), "{kind} failed: {reply}");
}

fn key_event(ws: &mut WsTestClient, session_id: &str, params: JsonValue) {
    let reply = ws.send_rpc("Input.dispatchKeyEvent", params, Some(session_id));
    assert!(reply.get("result").is_some(), "key event failed: {reply}");
}

fn screenshot(ws: &mut WsTestClient, session_id: &str) -> String {
    ws.send_rpc(
        "Page.captureScreenshot",
        JsonValue::empty_object(),
        Some(session_id),
    )
    .get("result")
    .and_then(|r| r.get("data"))
    .and_then(JsonValue::as_str)
    .unwrap()
    .to_owned()
}

#[test]
fn cdp_input_events_type_into_forms_and_target_ids_are_unguessable() {
    let site = TestHttpServer::start(|path| match path.split('?').next().unwrap_or("") {
        "/form" => HttpReply::new(
            "200 OK",
            "text/html; charset=utf-8",
            "<!doctype html><title>Form</title>\
             <style>body { margin: 0 } input { display: block; margin: 10px; width: 200px }\
             #b:hover { outline: 3px solid red }</style>\
             <form action=/result><input id=q name=q><input id=c type=checkbox name=c>\
             <input id=b type=submit value=Send></form>",
        ),
        "/result" => HttpReply::new(
            "200 OK",
            "text/html; charset=utf-8",
            "<!doctype html><title>Result</title><p>got it</p>",
        ),
        _ => HttpReply::new("404 Not Found", "text/plain", b"not found"),
    });
    let form_url = format!("{}/form", site.origin());
    let cdp = start_cdp_server(0, Some(&form_url)).unwrap();
    let port = cdp.port();

    // Target ids: 32 hexadecimal digits, not a counter, and all different.
    let list = http_get_json(port, "/json/list");
    let target_id = list.as_array().unwrap()[0]
        .get("id")
        .and_then(JsonValue::as_str)
        .unwrap()
        .to_owned();
    assert_eq!(target_id.len(), 32, "{target_id}");
    assert!(target_id.chars().all(|c| c.is_ascii_hexdigit()), "{target_id}");
    assert!(!target_id.starts_with("page-"));
    let version = http_get_json(port, "/json/version");
    let ws_url = version
        .get("webSocketDebuggerUrl")
        .and_then(JsonValue::as_str)
        .unwrap()
        .to_owned();
    let ws_path = ws_url.split_once(&format!("127.0.0.1:{port}")).unwrap().1;
    let mut ws = WsTestClient::connect(port, ws_path);
    let mut ids = vec![target_id.clone()];
    for _ in 0..3 {
        let made = ws.send_rpc(
            "Target.createTarget",
            JsonValue::obj([("url", JsonValue::from("about:blank"))]),
            None,
        );
        let id = made
            .get("result")
            .and_then(|r| r.get("targetId"))
            .and_then(JsonValue::as_str)
            .unwrap()
            .to_owned();
        assert_eq!(id.len(), 32);
        ids.push(id);
    }
    let mut unique = ids.clone();
    unique.sort();
    unique.dedup();
    assert_eq!(unique.len(), ids.len(), "{ids:?}");

    let attach = ws.send_rpc(
        "Target.attachToTarget",
        JsonValue::obj([
            ("targetId", JsonValue::from(target_id.as_str())),
            ("flatten", JsonValue::Bool(true)),
        ]),
        None,
    );
    let session_id = attach
        .get("result")
        .and_then(|r| r.get("sessionId"))
        .and_then(JsonValue::as_str)
        .unwrap()
        .to_owned();
    let enabled = ws.send_rpc("Page.enable", JsonValue::empty_object(), Some(&session_id));
    assert!(enabled.get("result").is_some());

    // Hovering the button redraws the page with its outline.
    let button = element_center(&mut ws, &session_id, "#b");
    let plain = screenshot(&mut ws, &session_id);
    mouse(&mut ws, &session_id, "mouseMoved", button);
    let hovered = screenshot(&mut ws, &session_id);
    assert_ne!(plain, hovered, "the hover outline is drawn");
    mouse(&mut ws, &session_id, "mouseMoved", (390.0, 590.0));
    assert_eq!(screenshot(&mut ws, &session_id), plain, "and goes away");

    // Click into the field, type (keyDown with text, and char), tick the
    // box with Tab and Space, go back with Shift+Tab, press Enter: the
    // form is sent.
    let field = element_center(&mut ws, &session_id, "#q");
    mouse(&mut ws, &session_id, "mousePressed", field);
    mouse(&mut ws, &session_id, "mouseReleased", field);
    for ch in ["h", "i"] {
        key_event(
            &mut ws,
            &session_id,
            JsonValue::obj([
                ("type", JsonValue::from("keyDown")),
                ("key", JsonValue::from(ch)),
                ("text", JsonValue::from(ch)),
            ]),
        );
        key_event(
            &mut ws,
            &session_id,
            JsonValue::obj([
                ("type", JsonValue::from("keyUp")),
                ("key", JsonValue::from(ch)),
            ]),
        );
    }
    key_event(
        &mut ws,
        &session_id,
        JsonValue::obj([
            ("type", JsonValue::from("char")),
            ("text", JsonValue::from("!")),
        ]),
    );
    key_event(
        &mut ws,
        &session_id,
        JsonValue::obj([
            ("type", JsonValue::from("rawKeyDown")),
            ("key", JsonValue::from("Tab")),
            ("windowsVirtualKeyCode", JsonValue::from(9)),
        ]),
    );
    key_event(
        &mut ws,
        &session_id,
        JsonValue::obj([
            ("type", JsonValue::from("rawKeyDown")),
            ("key", JsonValue::from(" ")),
            ("windowsVirtualKeyCode", JsonValue::from(32)),
        ]),
    );
    // A button or checkbox is pressed by Space on its release.
    key_event(
        &mut ws,
        &session_id,
        JsonValue::obj([
            ("type", JsonValue::from("keyUp")),
            ("key", JsonValue::from(" ")),
            ("windowsVirtualKeyCode", JsonValue::from(32)),
        ]),
    );
    key_event(
        &mut ws,
        &session_id,
        JsonValue::obj([
            ("type", JsonValue::from("rawKeyDown")),
            ("key", JsonValue::from("Tab")),
            ("modifiers", JsonValue::from(8)),
        ]),
    );
    key_event(
        &mut ws,
        &session_id,
        JsonValue::obj([
            ("type", JsonValue::from("keyDown")),
            ("key", JsonValue::from("Enter")),
            ("windowsVirtualKeyCode", JsonValue::from(13)),
            ("text", JsonValue::from("\r")),
        ]),
    );
    let loaded = ws.take_or_wait_event("Page.loadEventFired");
    assert_eq!(
        loaded.get("sessionId").and_then(JsonValue::as_str),
        Some(session_id.as_str())
    );
    let expected = format!("{}/result?q=hi%21&c=on", site.origin());
    let doc = ws.send_rpc("DOM.getDocument", JsonValue::empty_object(), Some(&session_id));
    assert_eq!(
        doc.get("result")
            .and_then(|r| r.get("root"))
            .and_then(|r| r.get("documentURL"))
            .and_then(JsonValue::as_str),
        Some(expected.as_str())
    );
    let paths: Vec<String> = site.requests().iter().map(|r| r.path.clone()).collect();
    assert!(paths.iter().any(|path| path == "/result?q=hi%21&c=on"), "{paths:?}");

    let bad = ws.send_rpc(
        "Input.dispatchKeyEvent",
        JsonValue::obj([("type", JsonValue::from("sideways"))]),
        Some(&session_id),
    );
    assert!(bad.get("error").is_some());

    ws.close();
    cdp.shutdown();
}

#[test]
fn cdp_timers_scroll_history_images_and_script_nav_errors() {
    // Build a real 200x180 PNG to test unsized `<img>` geometry (Issue 4).
    let png_bytes = feather_gfx::Surface::new(200, 180, 1.0)
        .expect("create surface")
        .encode_png()
        .expect("encode png");

    // Pick an unreachable local port for Issue 6 (bind & immediately drop).
    let dead_port = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };

    let png_for_srv = png_bytes.clone();
    let site = TestHttpServer::start(move |path| match path {
        "/banner.png" => HttpReply::new("200 OK", "image/png", png_for_srv.clone()),
        "/api" => HttpReply::new("200 OK", "text/plain; charset=utf-8", b"async-ok".to_vec()),
        "/page1" => HttpReply::new(
            "200 OK",
            "text/html; charset=utf-8",
            format!(
                r#"<!doctype html>
<html>
<head>
<title>Page One</title>
<style>
  html, body {{ margin: 0; padding: 0; background: #ffffff; }}
  img {{ display: block; }}
  #below {{ display: block; height: 40px; width: 200px; background: #00aa44; }}
  #bad {{ display: block; height: 20px; }}
  .spacer {{ height: 1400px; background: #eeeeee; }}
  #bottom-btn {{ display: block; width: 200px; height: 60px; background: #cc2222; color: #fff; }}
</style>
</head>
<body>
  <img src="/banner.png">
  <a id="below" href="/page2">Go Page 2</a>
  <a id="bad" href="http://127.0.0.1:{dead_port}/unreachable">Broken</a>
  <div class="spacer"></div>
  <button id="bottom-btn" onclick="window.__bottomClicked = true;">Bottom</button>
  <script>
    window.__timerFired = false;
    window.__fetchValue = '';
    setTimeout(function() {{ window.__timerFired = true; }}, 40);
    fetch('/api').then(function(r) {{ return r.text(); }}).then(function(t) {{ window.__fetchValue = t; }});
  </script>
</body>
</html>"#
            ),
        ),
        "/page2" => HttpReply::new(
            "200 OK",
            "text/html; charset=utf-8",
            r#"<!doctype html><html><head><title>Page Two</title></head><body><h1>Two</h1></body></html>"#,
        ),
        _ => HttpReply::new("404 Not Found", "text/plain", b"404".to_vec()),
    });

    let page1_url = format!("{}/page1", site.origin());
    let page2_url = format!("{}/page2", site.origin());
    let cdp = start_cdp_server(0, Some(&page1_url)).unwrap();
    let port = cdp.port();

    let list = http_get_json(port, "/json/list");
    let target_id = list.as_array().unwrap()[0]
        .get("id")
        .and_then(JsonValue::as_str)
        .unwrap()
        .to_owned();
    let version = http_get_json(port, "/json/version");
    let ws_url = version
        .get("webSocketDebuggerUrl")
        .and_then(JsonValue::as_str)
        .unwrap()
        .to_owned();
    let ws_path = ws_url.split_once(&format!("127.0.0.1:{port}")).unwrap().1;
    let mut ws = WsTestClient::connect(port, ws_path);
    let attach = ws.send_rpc(
        "Target.attachToTarget",
        JsonValue::obj([
            ("targetId", JsonValue::from(target_id.as_str())),
            ("flatten", JsonValue::Bool(true)),
        ]),
        None,
    );
    let sid = attach
        .get("result")
        .and_then(|r| r.get("sessionId"))
        .and_then(JsonValue::as_str)
        .unwrap()
        .to_owned();

    let eval_val = |ws: &mut WsTestClient, expr: &str| -> JsonValue {
        ws.send_rpc(
            "Runtime.evaluate",
            JsonValue::obj([("expression", JsonValue::from(expr))]),
            Some(&sid),
        )
    };

    // Issue 1: wait without sending ANY CDP commands; both setTimeout and fetch() must complete.
    std::thread::sleep(Duration::from_millis(200));
    let async_state = eval_val(&mut ws, "window.__timerFired + ':' + window.__fetchValue");
    assert_eq!(
        async_state
            .get("result")
            .and_then(|r| r.get("result"))
            .and_then(|r| r.get("value"))
            .and_then(JsonValue::as_str),
        Some("true:async-ok"),
        "headless timers and fetch callbacks must advance without CDP traffic: {async_state}"
    );

    // Issue 4: ScriptLayout must include the unsized 200x180 <img>, so #below starts at y >= 180
    // and agrees with DOM.getBoxModel.
    let js_top = eval_val(&mut ws, "document.getElementById('below').getBoundingClientRect().top")
        .get("result")
        .and_then(|r| r.get("result"))
        .and_then(|r| r.get("value"))
        .and_then(JsonValue::as_f64)
        .expect("numeric top");
    let box_center = element_center(&mut ws, &sid, "#below");
    assert!(
        js_top >= 179.0 && (box_center.1 - (js_top + 20.0)).abs() <= 2.0,
        "getBoundingClientRect().top={js_top} must account for 180px unsized image and match DOM.getBoxModel center={box_center:?}"
    );

    // Issue 2: scrollTo, scrollIntoView, and keyboard keys move both painted view and hit-testing.
    let top_shot = screenshot(&mut ws, &sid);
    let _ = eval_val(&mut ws, "document.getElementById('bottom-btn').scrollIntoView()");
    let scrolled_shot = screenshot(&mut ws, &sid);
    assert_ne!(
        top_shot, scrolled_shot,
        "scrollIntoView must move the rendered viewport"
    );
    let btn_rect_y = eval_val(
        &mut ws,
        "(() => { const r = document.getElementById('bottom-btn').getBoundingClientRect(); return r.top + r.height / 2; })()",
    )
    .get("result")
    .and_then(|r| r.get("result"))
    .and_then(|r| r.get("value"))
    .and_then(JsonValue::as_f64)
    .expect("button center y");
    assert!(
        (0.0..=768.0).contains(&btn_rect_y),
        "scrolled button center must lie inside viewport, got {btn_rect_y}"
    );
    mouse(&mut ws, &sid, "mousePressed", (50.0, btn_rect_y));
    mouse(&mut ws, &sid, "mouseReleased", (50.0, btn_rect_y));
    let clicked = eval_val(&mut ws, "Boolean(window.__bottomClicked)")
        .get("result")
        .and_then(|r| r.get("result"))
        .and_then(|r| r.get("value"))
        .and_then(JsonValue::as_bool);
    assert_eq!(
        clicked,
        Some(true),
        "clicking button scrolled into view must hit-test against the scrolled position"
    );

    // Keyboard Home scrolls back to y = 0, and PageDown scrolls down.
    key_event(
        &mut ws,
        &sid,
        JsonValue::obj([
            ("type", JsonValue::from("keyDown")),
            ("key", JsonValue::from("Home")),
        ]),
    );
    let y_home = eval_val(&mut ws, "window.scrollY")
        .get("result")
        .and_then(|r| r.get("result"))
        .and_then(|r| r.get("value"))
        .and_then(JsonValue::as_f64)
        .unwrap();
    assert!(y_home < 1.0, "Home key must scroll back to top, got {y_home}");
    assert_eq!(
        screenshot(&mut ws, &sid),
        top_shot,
        "Home key must restore top-of-page pixels"
    );
    key_event(
        &mut ws,
        &sid,
        JsonValue::obj([
            ("type", JsonValue::from("keyDown")),
            ("key", JsonValue::from("PageDown")),
        ]),
    );
    let y_pgdn = eval_val(&mut ws, "window.scrollY")
        .get("result")
        .and_then(|r| r.get("result"))
        .and_then(|r| r.get("value"))
        .and_then(JsonValue::as_f64)
        .unwrap();
    assert!(y_pgdn > 100.0, "PageDown must scroll down, got {y_pgdn}");
    assert_ne!(
        screenshot(&mut ws, &sid),
        top_shot,
        "PageDown must update painted pixels"
    );
    let _ = eval_val(&mut ws, "window.scrollTo(0, 0)");

    // Issue 6: element.click() on an unreachable link must return a CDP error and keep page1 intact.
    let bad_click = eval_val(&mut ws, "document.getElementById('bad').click()");
    assert!(
        bad_click.get("error").is_some(),
        "element.click() to unreachable host must return an error, got: {bad_click}"
    );
    assert_eq!(
        eval_val(&mut ws, "location.href")
            .get("result")
            .and_then(|r| r.get("result"))
            .and_then(|r| r.get("value"))
            .and_then(JsonValue::as_str),
        Some(page1_url.as_str())
    );

    // Issue 4 + clicking #below via getBoundingClientRect coordinates navigates to /page2.
    mouse(&mut ws, &sid, "mousePressed", (50.0, js_top + 20.0));
    mouse(&mut ws, &sid, "mouseReleased", (50.0, js_top + 20.0));
    assert_eq!(
        eval_val(&mut ws, "location.href")
            .get("result")
            .and_then(|r| r.get("result"))
            .and_then(|r| r.get("value"))
            .and_then(JsonValue::as_str),
        Some(page2_url.as_str())
    );

    // Issue 3: Page.getNavigationHistory, Page.navigateToHistoryEntry, and history.back()/forward().
    let hist = ws.send_rpc("Page.getNavigationHistory", JsonValue::empty_object(), Some(&sid));
    let entries = hist
        .get("result")
        .and_then(|r| r.get("entries"))
        .and_then(JsonValue::as_array)
        .unwrap();
    assert_eq!(entries.len(), 2, "expected 2 history entries: {hist}");
    assert_eq!(
        hist.get("result")
            .and_then(|r| r.get("currentIndex"))
            .and_then(JsonValue::as_i64),
        Some(1)
    );
    let entry0_id = entries[0].get("id").and_then(JsonValue::as_i64).unwrap();

    // Invalid entryId must fail with an error.
    let invalid_entry = ws.send_rpc(
        "Page.navigateToHistoryEntry",
        JsonValue::obj([("entryId", JsonValue::from(999_999_i64))]),
        Some(&sid),
    );
    assert!(
        invalid_entry.get("error").is_some(),
        "invalid entryId must error: {invalid_entry}"
    );

    // Navigate back to entry 0 via Page.navigateToHistoryEntry; forward entry must remain!
    let nav_entry = ws.send_rpc(
        "Page.navigateToHistoryEntry",
        JsonValue::obj([("entryId", JsonValue::from(entry0_id))]),
        Some(&sid),
    );
    assert!(nav_entry.get("result").is_some(), "navigateToHistoryEntry failed: {nav_entry}");
    let hist_after = ws.send_rpc("Page.getNavigationHistory", JsonValue::empty_object(), Some(&sid));
    assert_eq!(
        hist_after
            .get("result")
            .and_then(|r| r.get("currentIndex"))
            .and_then(JsonValue::as_i64),
        Some(0)
    );
    assert_eq!(
        hist_after
            .get("result")
            .and_then(|r| r.get("entries"))
            .and_then(JsonValue::as_array)
            .map(<[_]>::len),
        Some(2),
        "navigateToHistoryEntry must not truncate forward history"
    );

    // history.forward() and history.back() must traverse history instead of being no-ops.
    let _ = eval_val(&mut ws, "history.forward()");
    assert_eq!(
        eval_val(&mut ws, "location.href")
            .get("result")
            .and_then(|r| r.get("result"))
            .and_then(|r| r.get("value"))
            .and_then(JsonValue::as_str),
        Some(page2_url.as_str())
    );
    let _ = eval_val(&mut ws, "history.back()");
    assert_eq!(
        eval_val(&mut ws, "location.href")
            .get("result")
            .and_then(|r| r.get("result"))
            .and_then(|r| r.get("value"))
            .and_then(JsonValue::as_str),
        Some(page1_url.as_str())
    );

    ws.close();
    cdp.shutdown();
}

#[test]
fn cdp_fetch_interception_fulfills_paused_request() {
    let server = TestHttpServer::start(|path| match path {
        "/index" => HttpReply::new(
            "200 OK",
            "text/html; charset=utf-8",
            "<!doctype html><html><head><title>FetchTest</title></head><body>ok</body></html>",
        ),
        "/secret" => HttpReply::new("200 OK", "text/plain", b"FROM-ORIGIN".to_vec()),
        _ => HttpReply::new("404 Not Found", "text/plain", b"missing".to_vec()),
    });

    let index_url = format!("{}/index", server.origin());
    let secret_url = format!("{}/secret", server.origin());
    let cdp = start_cdp_server(0, Some(&index_url)).unwrap();
    let port = cdp.port();

    let targets = http_get_json(port, "/json/list");
    let target_id = targets.as_array().unwrap()[0]
        .get("id")
        .and_then(JsonValue::as_str)
        .unwrap()
        .to_owned();

    let mut ws = WsTestClient::connect(port, &format!("/devtools/page/{target_id}"));
    let enable = ws.send_rpc(
        "Fetch.enable",
        JsonValue::obj([(
            "patterns",
            JsonValue::Array(vec![JsonValue::obj([(
                "urlPattern",
                JsonValue::from("*secret*"),
            )])]),
        )]),
        None,
    );
    assert!(
        enable.get("result").is_some(),
        "Fetch.enable failed: {enable}"
    );

    let eval_id = ws.send_rpc_async(
        "Runtime.evaluate",
        JsonValue::obj([
            (
                "expression",
                JsonValue::from(format!("fetch('{secret_url}').then(r => r.text())")),
            ),
            ("awaitPromise", JsonValue::from(true)),
            ("returnByValue", JsonValue::from(true)),
        ]),
        None,
    );

    let mut fulfilled = false;
    let eval_reply = loop {
        let msg = ws.read_json_message();
        if msg.get("method").and_then(JsonValue::as_str) == Some("Fetch.requestPaused") {
            let req_id = msg
                .get("params")
                .and_then(|p| p.get("requestId"))
                .and_then(JsonValue::as_str)
                .expect("Fetch.requestPaused missing requestId")
                .to_owned();
            let _ = ws.send_rpc_async(
                "Fetch.fulfillRequest",
                JsonValue::obj([
                    ("requestId", JsonValue::from(req_id)),
                    ("responseCode", JsonValue::from(200_i64)),
                    (
                        "responseHeaders",
                        JsonValue::Array(vec![JsonValue::obj([
                            ("name", JsonValue::from("Content-Type")),
                            ("value", JsonValue::from("text/plain")),
                        ])]),
                    ),
                    ("body", JsonValue::from("SU5URVJDRVBURUQ=")), // "INTERCEPTED"
                ]),
                None,
            );
            fulfilled = true;
        } else if msg.get("id").and_then(JsonValue::as_i64) == Some(eval_id) {
            break msg;
        }
    };

    assert!(fulfilled, "expected Fetch.requestPaused event");
    assert_eq!(
        eval_reply
            .get("result")
            .and_then(|r| r.get("result"))
            .and_then(|r| r.get("value"))
            .and_then(JsonValue::as_str),
        Some("INTERCEPTED"),
        "unexpected eval_reply: {eval_reply}"
    );

    let disable = ws.send_rpc("Fetch.disable", JsonValue::empty_object(), None);
    assert!(
        disable.get("result").is_some(),
        "Fetch.disable failed: {disable}"
    );

    ws.close();
    cdp.shutdown();
}
