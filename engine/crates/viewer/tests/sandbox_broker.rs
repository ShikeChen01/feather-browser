//! End-to-end integration tests for:
//! 1. Chromium-style sandboxed content process (`SandboxedTab` broker +
//!    `feather-viewer --content-worker` child process, AppContainer / Low-IL /
//!    ACG / Job Object enforcement, brokered HTTP fetch over `IpcChannel`,
//!    zero-copy `SharedFrameSlot` pixels, Declarative Shadow DOM, interactive
//!    click -> DOM update -> repaint, history navigation, resize, wheel, tick,
//!    and `compact_memory`).
//! 2. Crash isolation when the sandboxed worker dies unexpectedly
//!    (`Err(BrokerError::WorkerCrashed)` with zero panics or leaked handles).
//! 3. Profile persistence (`BrowserSession::save_profile` / `load_profile` for
//!    cookies, HTTP cache, and `localStorage`) and tracker `DomainBlocklist`
//!    enforcement with 0 network hits on blocked subresources.
//! 4. Playwright-compatible CDP handshake (`Target.setDiscoverTargets`,
//!    `Target.setAutoAttach`, `Target.activateTarget`, `Page.getFrameTree`,
//!    `Runtime.enable` + `Runtime.executionContextCreated`,
//!    `Runtime.runIfWaitingForDebugger`, `Page.addScriptToEvaluateOnNewDocument`,
//!    `Target.targetInfoChanged`, `Network.clearBrowserCookies`,
//!    `--remote-allow-origins` enforcement, CNG target IDs, and zero-disk
//!    `Page.captureScreenshot`).
//! 5. `<video poster="...">` image discovery and end-to-end rendering.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use feather_cdp::json::JsonValue;
use feather_cdp::ws::{
    DEFAULT_MAX_FRAME_BYTES, DEFAULT_MAX_MESSAGE_BYTES, Opcode, WsMessage, read_message,
    write_frame,
};
use feather_cdp::CdpServerConfig;
use feather_fetch::DomainBlocklist;
use feather_security::base64_decode;
use feather_viewer::{
    BrokerError, BrokerEventObserver, BrowserSession, CdpViewerOptions, ConsoleLogEntry,
    DialogRecord, ExceptionRecord, Modifiers, NetworkLogEntry, PointerKind, RenderOptions,
    SandboxedTab, SandboxedTabConfig, Scripting, start_cdp_server_with_options,
};

fn solid_png(width: u32, height: u32, r: u8, g: u8, b: u8) -> Vec<u8> {
    let mut surface = feather_gfx::Surface::new(width, height, 1.0).unwrap();
    surface.clear(feather_gfx::Color::rgb(r, g, b)).unwrap();
    surface.encode_png().unwrap()
}

#[derive(Debug, Clone)]
struct RecordedRequest {
    path: String,
    headers: HashMap<String, String>,
}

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
            headers: vec![("Content-Type".to_owned(), content_type.to_owned())],
            body: body.into(),
        }
    }

    fn header(mut self, name: &str, value: &str) -> Self {
        self.headers.push((name.to_owned(), value.to_owned()));
        self
    }
}

struct TestHttpServer {
    origin: String,
    port: u16,
    addr: SocketAddr,
    requests: Arc<Mutex<Vec<RecordedRequest>>>,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl TestHttpServer {
    fn start<F>(handler: F) -> Self
    where
        F: Fn(&RecordedRequest) -> HttpReply + Send + Sync + 'static,
    {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let origin = format!("http://{addr}");
        let port = addr.port();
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
            port,
            addr,
            requests,
            stop,
            handle: Some(handle),
        }
    }

    fn origin(&self) -> &str {
        &self.origin
    }

    fn port(&self) -> u16 {
        self.port
    }

    fn requests(&self) -> Vec<RecordedRequest> {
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
    log: &Mutex<Vec<RecordedRequest>>,
    handler: &dyn Fn(&RecordedRequest) -> HttpReply,
) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let mut raw = Vec::new();
    let mut buf = [0u8; 2048];
    while !raw.windows(4).any(|w| w == b"\r\n\r\n") {
        match stream.read(&mut buf) {
            Ok(0) | Err(_) => return,
            Ok(n) => {
                raw.extend_from_slice(&buf[..n]);
                if raw.len() > 64 * 1024 {
                    return;
                }
            }
        }
    }
    let text = String::from_utf8_lossy(&raw);
    let mut lines = text.split("\r\n");
    let request_line = lines.next().unwrap_or("");
    let path = request_line
        .split_whitespace()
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
    let rec = RecordedRequest { path, headers };
    log.lock().unwrap().push(rec.clone());
    let reply = handler(&rec);

    let mut response = format!(
        "HTTP/1.1 {}\r\nContent-Length: {}\r\nConnection: close\r\n",
        reply.status,
        reply.body.len()
    );
    for (k, v) in &reply.headers {
        response.push_str(&format!("{k}: {v}\r\n"));
    }
    response.push_str("\r\n");
    let _ = stream.write_all(response.as_bytes());
    let _ = stream.write_all(&reply.body);
    let _ = stream.flush();
}

fn pixel_at(rgba: &[u8], width: u32, x: u32, y: u32) -> (u8, u8, u8, u8) {
    let idx = ((y * width + x) * 4) as usize;
    (rgba[idx], rgba[idx + 1], rgba[idx + 2], rgba[idx + 3])
}

struct TempDirGuard(PathBuf);

impl TempDirGuard {
    fn new(prefix: &str) -> Self {
        static SEQ: AtomicUsize = AtomicUsize::new(0);
        let id = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!(
            "feather-viewer-{prefix}-{}-{id}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

// =========================================================================
// Test 1: Sandboxed content worker end-to-end
// =========================================================================

#[test]
fn sandboxed_worker_full_e2e_navigation_shadow_dom_click_and_compact() {
    let green_png = solid_png(32, 32, 0, 220, 40);
    let green_png_clone = green_png.clone();

    let server = TestHttpServer::start(move |req| match req.path.as_str() {
        "/page1" => HttpReply::new(
            "200 OK",
            "text/html; charset=utf-8",
            r#"<!doctype html>
<html>
<head>
<meta charset="utf-8">
<title>Sandbox Page 1</title>
<style>
  * { box-sizing: border-box; }
  html, body { margin: 0; padding: 0; background: #f0f4f8; }
  #btn {
    display: block;
    width: 200px;
    height: 60px;
    margin: 0;
    padding: 0;
    border: 0;
    background: #0066cc;
    color: #ffffff;
    font-size: 16px;
  }
  #pic {
    display: block;
    width: 32px;
    height: 32px;
    margin: 0;
  }
  #tall {
    height: 900px;
  }
</style>
</head>
<body>
  <button id="btn">Click me</button>
  <img id="pic" src="/pic.png" width="32" height="32">
  <div id="status">idle</div>
  <div id="host"><template shadowrootmode="open"><span id="sd-text">inside-shadow</span></template></div>
  <div id="garbage"></div>
  <div id="tall"></div>
  <script>
    var btn = document.getElementById('btn');
    btn.addEventListener('click', function () {
      document.getElementById('status').textContent = 'clicked!';
      btn.style.backgroundColor = '#cc0000';
      document.title = 'Clicked Page 1';
    });
    window.makeGarbage = function () {
      var box = document.getElementById('garbage');
      var arr = [];
      for (var i = 0; i < 200; i++) {
        var el = document.createElement('div');
        el.textContent = 'item-' + i + '-' + 'x'.repeat(64);
        box.appendChild(el);
        arr.push(el.textContent);
      }
      box.textContent = '';
      return arr.length;
    };
  </script>
</body>
</html>"#,
        )
        .header("Cache-Control", "no-store"),
        "/pic.png" => HttpReply::new("200 OK", "image/png", green_png_clone.clone())
            .header("Cache-Control", "no-store"),
        "/page2" => HttpReply::new(
            "200 OK",
            "text/html; charset=utf-8",
            r#"<!doctype html>
<html>
<head><title>Sandbox Page 2</title><style>html,body{margin:0;background:#662288;}</style></head>
<body><h1 id="h">Second Page</h1></body>
</html>"#,
        )
        .header("Cache-Control", "no-store"),
        _ => HttpReply::new("404 Not Found", "text/plain", b"not found".to_vec()),
    });

    let worker_exe = Path::new(env!("CARGO_BIN_EXE_feather-viewer"));
    let session = BrowserSession::new("Feather-SandboxTest/0.1").unwrap();
    let config = SandboxedTabConfig::default();

    let mut tab = SandboxedTab::spawn(worker_exe, config, session)
        .expect("SandboxedTab::spawn should launch sandboxed feather-viewer --content-worker");

    // 1. Verify kernel-enforced sandbox mitigations inside the worker process!
    let sec = tab.security_status();
    eprintln!(
        "[S1b empirical security probe] pid={} app_container={} low_il={} acg={} in_job={} no_child_proc={} strict_handles={} win32k_disabled={} sid={}",
        tab.child_pid(),
        sec.is_app_container,
        sec.is_low_integrity,
        sec.acg_enforced,
        sec.in_job,
        sec.child_process_restricted,
        sec.strict_handle_checks,
        sec.win32k_disabled,
        sec.app_container_sid,
    );
    assert!(sec.is_app_container, "worker must run inside AppContainer");
    assert!(sec.is_low_integrity, "worker must run at Low Integrity Level");
    assert!(sec.acg_enforced, "worker must enforce ACG (dynamic code disabled)");
    assert!(sec.in_job, "worker must be bounded by a Windows Job Object");
    assert!(
        sec.child_process_restricted,
        "worker must forbid spawning child processes"
    );

    // 2. Navigate to page1 via brokered HTTP fetch and verify rendered frame in SharedFrameSlot.
    let page1_url = format!("{}/page1", server.origin());
    let meta1 = tab
        .navigate(&page1_url, 400, 300, 1.0)
        .expect("navigate to /page1 should succeed inside sandbox");
    assert_eq!(meta1.title, "Sandbox Page 1");
    assert_eq!(meta1.url, page1_url);
    assert_eq!(meta1.width, 400);
    assert_eq!(meta1.height, 300);
    assert_eq!(meta1.generation, 1);
    assert!(!meta1.can_go_back);
    assert!(!meta1.can_go_forward);
    assert!(meta1.content_height >= 900.0);
    assert!(meta1.memory_bytes > 0);

    // Confirm both document and subresource image were proxied through the broker!
    let paths: Vec<String> = server.requests().into_iter().map(|r| r.path).collect();
    assert!(
        paths.iter().any(|p| p == "/page1"),
        "expected brokered request for /page1, saw {paths:?}"
    );
    assert!(
        paths.iter().any(|p| p == "/pic.png"),
        "expected brokered subresource request for /pic.png, saw {paths:?}"
    );

    // Read zero-copy RGBA8888 pixels directly from SharedFrameSlot.
    {
        let (hdr, rgba) = tab.read_frame().expect("read_frame should succeed");
        assert_eq!(hdr.width, 400);
        assert_eq!(hdr.height, 300);
        assert_eq!(hdr.generation, 1);
        assert_eq!(rgba.len(), 400 * 300 * 4);

        // Button at (0..200, 0..60) is #0066cc (blue).
        let (r, g, b, a) = pixel_at(rgba, hdr.width, 10, 10);
        assert!(
            r < 30 && g > 70 && g < 130 && b > 170 && a == 255,
            "expected blue button pixel at (10,10), got rgba=({r},{g},{b},{a})"
        );
        // Image right below button at (0..32, 60..92) is #00dc28 (green).
        let (ir, ig, ib, ia) = pixel_at(rgba, hdr.width, 16, 76);
        assert!(
            ir < 30 && ig > 190 && ib < 70 && ia == 255,
            "expected green <img> pixel at (16,76), got rgba=({ir},{ig},{ib},{ia})"
        );
    }

    // 3. Evaluate JS — verify live DOM and Declarative Shadow DOM inside sandboxed worker.
    let title_eval = tab.evaluate_js("document.title").unwrap();
    assert!(title_eval.ok, "title eval failed: {title_eval:?}");
    assert_eq!(title_eval.value_json, "\"Sandbox Page 1\"");

    let shadow_eval = tab
        .evaluate_js("document.getElementById('host').shadowRoot.getElementById('sd-text').textContent")
        .unwrap();
    assert!(shadow_eval.ok, "shadow DOM eval failed: {shadow_eval:?}");
    assert_eq!(shadow_eval.value_json, "\"inside-shadow\"");

    // 4. Click the button via pointer Move -> Down -> Up and verify DOM + pixel repaint!
    let _ = tab
        .pointer(PointerKind::Move, 20.0, 20.0, 0, Modifiers::default())
        .unwrap();
    let _ = tab
        .pointer(PointerKind::Down, 20.0, 20.0, 0, Modifiers::default())
        .unwrap();
    let after_click = tab
        .pointer(PointerKind::Up, 20.0, 20.0, 0, Modifiers::default())
        .unwrap();
    assert_eq!(after_click.title, "Clicked Page 1");
    assert!(
        after_click.generation > meta1.generation,
        "clicking button must repaint and advance generation"
    );

    let status_eval = tab
        .evaluate_js("document.getElementById('status').textContent")
        .unwrap();
    assert!(status_eval.ok);
    assert_eq!(status_eval.value_json, "\"clicked!\"");

    {
        let (hdr, rgba) = tab.read_frame().unwrap();
        assert_eq!(hdr.generation, after_click.generation);
        // Button should now be #cc0000 (red)!
        let (r, g, b, a) = pixel_at(rgba, hdr.width, 10, 10);
        assert!(
            r > 170 && g < 30 && b < 30 && a == 255,
            "expected red button pixel after click at (10,10), got rgba=({r},{g},{b},{a})"
        );
    }

    // 5. Wheel scroll, navigation to page2, Back/Forward, Reload, Resize, Tick.
    let _ = tab.wheel(50.0, 50.0, 0.0, 120.0, Modifiers::default()).unwrap();

    let page2_url = format!("{}/page2", server.origin());
    let meta2 = tab.navigate(&page2_url, 400, 300, 1.0).unwrap();
    assert_eq!(meta2.title, "Sandbox Page 2");
    assert!(meta2.can_go_back);
    assert!(!meta2.can_go_forward);

    let back = tab.go_back().unwrap();
    assert_eq!(back.url, page1_url);
    assert!(!back.can_go_back);
    assert!(back.can_go_forward);

    let fwd = tab.go_forward().unwrap();
    assert_eq!(fwd.url, page2_url);
    assert!(fwd.can_go_back);
    assert!(!fwd.can_go_forward);

    let reloaded = tab.reload().unwrap();
    assert_eq!(reloaded.url, page2_url);

    let resized = tab.resize(320, 240, 1.0).unwrap();
    assert_eq!(resized.width, 320);
    assert_eq!(resized.height, 240);
    {
        let (hdr, rgba) = tab.read_frame().unwrap();
        assert_eq!(hdr.width, 320);
        assert_eq!(hdr.height, 240);
        assert_eq!(rgba.len(), 320 * 240 * 4);
    }

    let _ = tab.tick().unwrap();

    // 6. Generate churn on page1 and call compact_memory().
    let _ = tab.navigate(&page1_url, 320, 240, 1.0).unwrap();
    let churn = tab.evaluate_js("window.makeGarbage()").unwrap();
    assert!(churn.ok);
    assert_eq!(churn.value_json, "200");

    let compact = tab.compact_memory().unwrap();
    eprintln!(
        "[S1b compact_memory] before={} KB, after={} KB (delta={} KB)",
        compact.before_bytes / 1024,
        compact.after_bytes / 1024,
        (compact.before_bytes as i64 - compact.after_bytes as i64) / 1024,
    );
    assert!(compact.before_bytes > 0);
    assert!(compact.after_bytes > 0);

    // SharedFrameSlot still holds the last valid frame immediately after compaction!
    {
        let (hdr, rgba) = tab.read_frame().unwrap();
        assert_eq!(hdr.width, 320);
        assert_eq!(hdr.height, 240);
        assert_eq!(rgba.len(), 320 * 240 * 4);
    }

    // Worker stays alive and responsive after compaction.
    let post_compact = tab.evaluate_js("1 + 41").unwrap();
    assert!(post_compact.ok);
    assert_eq!(post_compact.value_json, "42");

    assert!(tab.memory_usage_bytes().is_some());
    tab.shutdown();
}

// =========================================================================
// Test 2: Worker crash isolation
// =========================================================================

#[test]
fn sandboxed_worker_crash_isolation() {
    let worker_exe = Path::new(env!("CARGO_BIN_EXE_feather-viewer"));
    let session = BrowserSession::new("Feather-CrashTest/0.1").unwrap();
    let mut tab = SandboxedTab::spawn(worker_exe, SandboxedTabConfig::default(), session)
        .expect("spawn sandboxed worker");

    let meta = tab
        .navigate(
            "data:text/html;charset=utf-8,<!doctype html><title>Alive</title><body>hi</body>",
            200,
            150,
            1.0,
        )
        .expect("initial navigate succeeds");
    assert_eq!(meta.title, "Alive");

    let pid = tab.child_pid();
    assert!(pid > 0);

    // Externally terminate the worker process (simulating an unexpected crash / OOM kill).
    #[cfg(windows)]
    let status = std::process::Command::new("taskkill")
        .args(["/PID", &pid.to_string(), "/F"])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .expect("taskkill invocation");
    #[cfg(unix)]
    let status = std::process::Command::new("kill")
        .args(["-9", &pid.to_string()])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .expect("kill invocation");
    assert!(
        status.success(),
        "external kill should terminate worker PID {pid}"
    );

    // Give the OS a brief moment to close the worker's pipe handle, then confirm
    // SandboxedTab reports BrokerError::WorkerCrashed cleanly without panicking.
    let err = tab
        .evaluate_js("1 + 1")
        .expect_err("command after worker death must fail");
    assert!(
        matches!(err, BrokerError::WorkerCrashed),
        "expected BrokerError::WorkerCrashed, got {err:?}"
    );

    // Subsequent calls must also cleanly report WorkerCrashed.
    let err2 = tab
        .tick()
        .expect_err("subsequent call after crash must report WorkerCrashed");
    assert!(matches!(err2, BrokerError::WorkerCrashed));

    drop(tab);
}

// =========================================================================
// Test 3: Profile persistence (cookies + cache + localStorage) & tracker blocklist
// =========================================================================

#[test]
fn profile_persistence_and_tracker_blocklist() {
    let tracker_hits = Arc::new(AtomicUsize::new(0));
    let tracker_hits_srv = Arc::clone(&tracker_hits);
    let tracker_png = solid_png(4, 4, 255, 0, 255);
    let tracker_server = TestHttpServer::start(move |_req| {
        tracker_hits_srv.fetch_add(1, Ordering::Relaxed);
        HttpReply::new("200 OK", "image/png", tracker_png.clone())
    });
    let tracker_port = tracker_server.port();

    let main_server = TestHttpServer::start(move |req| match req.path.as_str() {
        "/index.html" => {
            let html = format!(
                r#"<!doctype html>
<html>
<head><title>Profile Test</title></head>
<body>
  <img src="http://localhost:{tracker_port}/pixel.png" width="4" height="4">
  <script>localStorage.setItem('theme', 'midnight');</script>
</body>
</html>"#
            );
            HttpReply::new("200 OK", "text/html; charset=utf-8", html)
                .header("Set-Cookie", "pref=dark; Max-Age=3600; Path=/")
                .header("Cache-Control", "public, max-age=3600")
        }
        "/check-cookie" => {
            let cookie = req
                .headers
                .get("cookie")
                .cloned()
                .unwrap_or_default();
            let html = format!(
                r#"<!doctype html><html><head><title>Check</title></head><body><div id="ck">{cookie}</div><script>window.__theme = localStorage.getItem('theme');</script></body></html>"#
            );
            HttpReply::new("200 OK", "text/html; charset=utf-8", html)
                .header("Cache-Control", "no-store")
        }
        _ => HttpReply::new("404 Not Found", "text/plain", b"404".to_vec()),
    });

    let profile_dir = TempDirGuard::new("profile");

    let mut list = DomainBlocklist::new();
    assert!(list.add_domain("localhost"));
    let blocklist = Arc::new(list);

    // Session 1: loads /index.html (sets cookie, caches response, writes localStorage,
    // and attempts to fetch blocked tracker image).
    {
        let mut session1 = BrowserSession::new("Feather-ProfileTest/0.1").unwrap();
        session1.set_blocklist(Some(Arc::clone(&blocklist)));
        session1.set_scripting(Some(Scripting {
            viewport: (320, 240),
            ..Scripting::default()
        }));

        let index_url = format!("{}/index.html", main_server.origin());
        let page = session1.load(&index_url).unwrap();
        let _rendered = session1
            .render(
                &page,
                &RenderOptions {
                    width: 320,
                    height: 240,
                    scale: 1.0,
                    ..RenderOptions::default()
                },
            )
            .unwrap();

        assert_eq!(
            tracker_hits.load(Ordering::Relaxed),
            0,
            "blocked tracker host must receive ZERO network requests"
        );
        assert!(
            blocklist.blocked_count() >= 1,
            "blocklist should record at least one blocked subresource"
        );

        session1
            .save_profile(profile_dir.path())
            .expect("save_profile should succeed");
    }

    assert!(profile_dir.path().join("cookies.bin").is_file());
    assert!(profile_dir.path().join("cache.bin").is_file());
    assert!(profile_dir.path().join("storage.bin").is_file());

    let index_hits_before = main_server
        .requests()
        .iter()
        .filter(|r| r.path == "/index.html")
        .count();
    assert_eq!(index_hits_before, 1);

    // Session 2: completely fresh BrowserSession loads the saved profile.
    {
        let mut session2 = BrowserSession::new("Feather-ProfileTest/0.1").unwrap();
        session2
            .load_profile(profile_dir.path())
            .expect("load_profile should restore cookies, cache, and localStorage");
        session2.set_scripting(Some(Scripting {
            viewport: (320, 240),
            ..Scripting::default()
        }));

        // 1. /index.html must be served from the persisted HTTP cache (0 new server hits!).
        let index_url = format!("{}/index.html", main_server.origin());
        let _cached_page = session2.load(&index_url).unwrap();
        let index_hits_after = main_server
            .requests()
            .iter()
            .filter(|r| r.path == "/index.html")
            .count();
        assert_eq!(
            index_hits_after, 1,
            "persisted HTTP cache should serve /index.html without hitting the server again"
        );

        // 2. /check-cookie must send the persisted cookie AND see persisted localStorage!
        let check_url = format!("{}/check-cookie", main_server.origin());
        let mut check_page = session2.load(&check_url).unwrap();

        let check_req = main_server
            .requests()
            .into_iter()
            .find(|r| r.path == "/check-cookie")
            .expect("server should receive /check-cookie");
        assert_eq!(
            check_req.headers.get("cookie").map(String::as_str),
            Some("pref=dark"),
            "persisted cookie must be sent by session 2"
        );

        let script = check_page
            .script
            .as_mut()
            .expect("check page should have script attached");
        let eval = script.evaluate(&mut check_page.document, "window.__theme");
        assert!(eval.exception.is_none(), "eval error: {:?}", eval.exception);
        assert_eq!(eval.text, "midnight");
    }
}

// =========================================================================
// Test 4: Playwright-compatible CDP handshake + zero-disk screenshot + origins
// =========================================================================

fn http_request_raw(addr: SocketAddr, request_lines: &str) -> (u16, String) {
    let mut stream = TcpStream::connect(addr).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    stream.write_all(request_lines.as_bytes()).unwrap();
    stream.flush().unwrap();
    let mut response = Vec::new();
    let _ = stream.read_to_end(&mut response);
    let text = String::from_utf8_lossy(&response).into_owned();
    let status = text
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|c| c.parse::<u16>().ok())
        .unwrap_or(0);
    let body = text
        .split_once("\r\n\r\n")
        .map_or_else(String::new, |(_, b)| b.to_owned());
    (status, body)
}

struct WsClient {
    reader: BufReader<TcpStream>,
    writer: TcpStream,
    next_id: i64,
    queued_events: Vec<JsonValue>,
}

impl WsClient {
    fn connect(addr: SocketAddr, path: &str, origin: Option<&str>) -> Self {
        let mut stream = TcpStream::connect(addr).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(15)))
            .unwrap();
        let mut req = format!(
            "GET {path} HTTP/1.1\r\nHost: {addr}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n"
        );
        if let Some(orig) = origin {
            req.push_str(&format!("Origin: {orig}\r\n"));
        }
        req.push_str("\r\n");
        stream.write_all(req.as_bytes()).unwrap();
        stream.flush().unwrap();

        let writer = stream.try_clone().unwrap();
        let mut reader = BufReader::new(stream);
        let mut status_line = String::new();
        reader.read_line(&mut status_line).unwrap();
        assert!(
            status_line.contains("101"),
            "expected HTTP 101 Switching Protocols, got: {status_line}"
        );
        loop {
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            if line == "\r\n" || line.is_empty() {
                break;
            }
        }
        Self {
            reader,
            writer,
            next_id: 1,
            queued_events: Vec::new(),
        }
    }

    fn send_cmd(&mut self, method: &str, params: JsonValue, session_id: Option<&str>) -> JsonValue {
        let id = self.next_id;
        self.next_id += 1;
        let mut obj = vec![
            ("id".to_owned(), JsonValue::Number(id as f64)),
            ("method".to_owned(), JsonValue::String(method.to_owned())),
            ("params".to_owned(), params),
        ];
        if let Some(sid) = session_id {
            obj.push(("sessionId".to_owned(), JsonValue::String(sid.to_owned())));
        }
        let payload = JsonValue::Object(obj).to_json_string();
        write_frame(
            &mut self.writer,
            Opcode::Text,
            true,
            payload.as_bytes(),
            Some([0x11, 0x22, 0x33, 0x44]),
        )
        .unwrap();
        self.writer.flush().unwrap();

        loop {
            let msg = read_message(
                &mut self.reader,
                false,
                DEFAULT_MAX_FRAME_BYTES,
                DEFAULT_MAX_MESSAGE_BYTES,
                None,
                |_| Ok(()),
            )
            .unwrap();
            let WsMessage::Text(text) = msg else {
                continue;
            };
            let parsed = JsonValue::parse(&text).unwrap();
            if parsed.get("id").and_then(JsonValue::as_f64) == Some(id as f64) {
                return parsed;
            }
            self.queued_events.push(parsed);
        }
    }

    fn wait_for_event(&mut self, method: &str, timeout: Duration) -> JsonValue {
        if let Some(pos) = self
            .queued_events
            .iter()
            .position(|ev| ev.get("method").and_then(JsonValue::as_str) == Some(method))
        {
            return self.queued_events.remove(pos);
        }
        let deadline = Instant::now() + timeout;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            assert!(
                !remaining.is_zero(),
                "timed out waiting for CDP event '{method}'; queued: {:?}",
                self.queued_events
            );
            let _ = self
                .reader
                .get_ref()
                .set_read_timeout(Some(remaining.min(Duration::from_millis(500))));
            match read_message(
                &mut self.reader,
                false,
                DEFAULT_MAX_FRAME_BYTES,
                DEFAULT_MAX_MESSAGE_BYTES,
                None,
                |_| Ok(()),
            ) {
                Ok(WsMessage::Text(text)) => {
                    let parsed = JsonValue::parse(&text).unwrap();
                    if parsed.get("method").and_then(JsonValue::as_str) == Some(method) {
                        return parsed;
                    }
                    self.queued_events.push(parsed);
                }
                Ok(_) => {}
                Err(_) => continue,
            }
        }
    }
}

#[test]
fn playwright_cdp_handshake_and_zero_disk_screenshot() {
    let server = TestHttpServer::start(|req| match req.path.as_str() {
        "/one" => HttpReply::new(
            "200 OK",
            "text/html; charset=utf-8",
            "<!doctype html><html><head><title>Page One</title></head><body style='background:#224488'>one</body></html>",
        )
        .header("Set-Cookie", "cdp_sess=abc; Path=/")
        .header("Cache-Control", "no-store"),
        "/two" => {
            let cookie = req.headers.get("cookie").cloned().unwrap_or_default();
            HttpReply::new(
                "200 OK",
                "text/html; charset=utf-8",
                format!(
                    "<!doctype html><html><head><title>Page Two</title></head><body style='background:#228844' data-ck='{cookie}'>two</body></html>"
                ),
            )
            .header("Cache-Control", "no-store")
        }
        _ => HttpReply::new("404 Not Found", "text/plain", b"404".to_vec()),
    });

    let page1_url = format!("{}/one", server.origin());
    let page2_url = format!("{}/two", server.origin());

    let cdp = start_cdp_server_with_options(
        CdpViewerOptions {
            server: CdpServerConfig {
                port: 0,
                allowed_origins: vec!["http://allowed.test".to_owned()],
                ..CdpServerConfig::default()
            },
            profile_dir: None,
            blocklist: None,
        },
        Some(&page1_url),
    )
    .expect("start_cdp_server_with_options");

    let addr = cdp.addr();

    // 1. Verify `--remote-allow-origins` enforcement: evil Origin gets 403, allowed Origin gets 200.
    let (evil_status, _) = http_request_raw(
        addr,
        &format!("GET /json/version HTTP/1.1\r\nHost: {addr}\r\nOrigin: http://evil.test\r\nConnection: close\r\n\r\n"),
    );
    assert_eq!(evil_status, 403, "unlisted Origin must be rejected with 403");

    let (ok_status, ver_body) = http_request_raw(
        addr,
        &format!("GET /json/version HTTP/1.1\r\nHost: {addr}\r\nOrigin: http://allowed.test\r\nConnection: close\r\n\r\n"),
    );
    assert_eq!(ok_status, 200);
    let ver_json = JsonValue::parse(&ver_body).unwrap();
    let ws_url = ver_json
        .get("webSocketDebuggerUrl")
        .and_then(JsonValue::as_str)
        .unwrap();
    let ws_path = ws_url
        .split_once(&addr.to_string())
        .map(|(_, p)| p)
        .unwrap();

    // 2. Connect WebSocket with allowed Origin and execute Playwright connectOverCDP sequence!
    let mut ws = WsClient::connect(addr, ws_path, Some("http://allowed.test"));

    let disc = ws.send_cmd(
        "Target.setDiscoverTargets",
        JsonValue::Object(vec![("discover".to_owned(), JsonValue::Bool(true))]),
        None,
    );
    assert!(disc.get("error").is_none(), "setDiscoverTargets error: {disc:?}");
    let created = ws.wait_for_event("Target.targetCreated", Duration::from_secs(5));
    let target_id = created
        .get("params")
        .and_then(|p| p.get("targetInfo"))
        .and_then(|t| t.get("targetId"))
        .and_then(JsonValue::as_str)
        .unwrap()
        .to_owned();
    assert_eq!(
        target_id.len(),
        32,
        "CNG random targetId should be 32 uppercase hex chars: {target_id}"
    );
    assert!(target_id.bytes().all(|b| b.is_ascii_hexdigit()));

    let attach = ws.send_cmd(
        "Target.setAutoAttach",
        JsonValue::Object(vec![
            ("autoAttach".to_owned(), JsonValue::Bool(true)),
            ("waitForDebuggerOnStart".to_owned(), JsonValue::Bool(false)),
            ("flatten".to_owned(), JsonValue::Bool(true)),
        ]),
        None,
    );
    assert!(attach.get("error").is_none());
    let attached = ws.wait_for_event("Target.attachedToTarget", Duration::from_secs(5));
    let session_id = attached
        .get("params")
        .and_then(|p| p.get("sessionId"))
        .and_then(JsonValue::as_str)
        .unwrap()
        .to_owned();

    // Activate target and verify active_target() tracks it.
    let act = ws.send_cmd(
        "Target.activateTarget",
        JsonValue::Object(vec![(
            "targetId".to_owned(),
            JsonValue::String(target_id.clone()),
        )]),
        None,
    );
    assert!(act.get("error").is_none());
    assert_eq!(cdp.active_target().as_deref(), Some(target_id.as_str()));

    // Playwright page-session setup methods.
    for (method, params) in [
        ("Page.enable", JsonValue::Object(Vec::new())),
        (
            "Page.setLifecycleEventsEnabled",
            JsonValue::Object(vec![("enabled".to_owned(), JsonValue::Bool(true))]),
        ),
        (
            "Page.setBypassCSP",
            JsonValue::Object(vec![("enabled".to_owned(), JsonValue::Bool(true))]),
        ),
        ("Network.enable", JsonValue::Object(Vec::new())),
        (
            "Emulation.setFocusEmulationEnabled",
            JsonValue::Object(vec![("enabled".to_owned(), JsonValue::Bool(true))]),
        ),
        ("Log.enable", JsonValue::Object(Vec::new())),
        ("Security.enable", JsonValue::Object(Vec::new())),
    ] {
        let resp = ws.send_cmd(method, params, Some(&session_id));
        assert!(resp.get("error").is_none(), "{method} failed: {resp:?}");
    }

    // Page.getFrameTree
    let frame_tree = ws.send_cmd("Page.getFrameTree", JsonValue::Object(Vec::new()), Some(&session_id));
    assert!(frame_tree.get("error").is_none());
    let frame = frame_tree
        .get("result")
        .and_then(|r| r.get("frameTree"))
        .and_then(|ft| ft.get("frame"))
        .unwrap();
    assert_eq!(frame.get("id").and_then(JsonValue::as_str), Some(target_id.as_str()));
    assert_eq!(frame.get("url").and_then(JsonValue::as_str), Some(page1_url.as_str()));
    assert_eq!(
        frame.get("securityOrigin").and_then(JsonValue::as_str),
        Some(server.origin())
    );
    assert_eq!(frame.get("mimeType").and_then(JsonValue::as_str), Some("text/html"));

    // Runtime.enable MUST emit Runtime.executionContextCreated with default auxData!
    let rt_en = ws.send_cmd("Runtime.enable", JsonValue::Object(Vec::new()), Some(&session_id));
    assert!(rt_en.get("error").is_none());
    let ctx_ev = ws.wait_for_event("Runtime.executionContextCreated", Duration::from_secs(5));
    let ctx = ctx_ev.get("params").and_then(|p| p.get("context")).unwrap();
    assert_eq!(ctx.get("id").and_then(JsonValue::as_f64), Some(1.0));
    assert_eq!(
        ctx.get("auxData")
            .and_then(|a| a.get("isDefault"))
            .and_then(JsonValue::as_bool),
        Some(true)
    );
    assert_eq!(
        ctx.get("auxData")
            .and_then(|a| a.get("frameId"))
            .and_then(JsonValue::as_str),
        Some(target_id.as_str())
    );

    let run_dbg = ws.send_cmd(
        "Runtime.runIfWaitingForDebugger",
        JsonValue::Object(Vec::new()),
        Some(&session_id),
    );
    assert!(run_dbg.get("error").is_none());

    // Register a new-document script via Page.addScriptToEvaluateOnNewDocument.
    let add_script = ws.send_cmd(
        "Page.addScriptToEvaluateOnNewDocument",
        JsonValue::Object(vec![(
            "source".to_owned(),
            JsonValue::String("window.__pwHook = 'ready-' + document.title;".to_owned()),
        )]),
        Some(&session_id),
    );
    assert!(add_script.get("error").is_none());
    let script_id = add_script
        .get("result")
        .and_then(|r| r.get("identifier"))
        .and_then(JsonValue::as_str)
        .unwrap();
    assert!(!script_id.is_empty());

    // Clear cookies before navigating to /two, so /two sees empty Cookie header!
    let clear_ck = ws.send_cmd(
        "Network.clearBrowserCookies",
        JsonValue::Object(Vec::new()),
        Some(&session_id),
    );
    assert!(clear_ck.get("error").is_none());

    // Navigate to /two -> should emit Target.targetInfoChanged and Page.loadEventFired,
    // and run our registered new-document script!
    let nav = ws.send_cmd(
        "Page.navigate",
        JsonValue::Object(vec![("url".to_owned(), JsonValue::String(page2_url.clone()))]),
        Some(&session_id),
    );
    assert!(nav.get("error").is_none());

    let info_changed = ws.wait_for_event("Target.targetInfoChanged", Duration::from_secs(5));
    let changed_info = info_changed
        .get("params")
        .and_then(|p| p.get("targetInfo"))
        .unwrap();
    assert_eq!(
        changed_info.get("url").and_then(JsonValue::as_str),
        Some(page2_url.as_str())
    );
    assert_eq!(
        changed_info.get("title").and_then(JsonValue::as_str),
        Some("Page Two")
    );

    let _load_ev = ws.wait_for_event("Page.loadEventFired", Duration::from_secs(5));

    // Verify new-document script ran on /two.
    let eval_hook = ws.send_cmd(
        "Runtime.evaluate",
        JsonValue::Object(vec![(
            "expression".to_owned(),
            JsonValue::String("window.__pwHook".to_owned()),
        )]),
        Some(&session_id),
    );
    assert_eq!(
        eval_hook
            .get("result")
            .and_then(|r| r.get("result"))
            .and_then(|r| r.get("value"))
            .and_then(JsonValue::as_str),
        Some("ready-Page Two")
    );

    // Confirm Network.clearBrowserCookies actually cleared cdp_sess before /two was fetched.
    let two_req = server
        .requests()
        .into_iter()
        .find(|r| r.path == "/two")
        .expect("server should receive /two");
    assert!(
        two_req.headers.get("cookie").is_none_or(String::is_empty),
        "cookies should be cleared before /two, saw {:?}",
        two_req.headers.get("cookie")
    );

    // Zero-disk PNG screenshot via Surface::encode_png().
    let shot = ws.send_cmd(
        "Page.captureScreenshot",
        JsonValue::Object(vec![(
            "format".to_owned(),
            JsonValue::String("png".to_owned()),
        )]),
        Some(&session_id),
    );
    assert!(shot.get("error").is_none(), "screenshot failed: {shot:?}");
    let png_b64 = shot
        .get("result")
        .and_then(|r| r.get("data"))
        .and_then(JsonValue::as_str)
        .unwrap();
    let png_bytes = base64_decode(png_b64).expect("valid base64 PNG");
    assert!(
        png_bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]),
        "screenshot must begin with valid PNG signature"
    );

    // Accessibility.getFullAXTree returns real RootWebArea + child AXNodes.
    let ax = ws.send_cmd(
        "Accessibility.getFullAXTree",
        JsonValue::Object(Vec::new()),
        Some(&session_id),
    );
    assert!(ax.get("error").is_none(), "getFullAXTree failed: {ax:?}");
    let ax_nodes = ax
        .get("result")
        .and_then(|r| r.get("nodes"))
        .and_then(JsonValue::as_array)
        .expect("AX nodes array");
    assert!(ax_nodes.len() >= 2, "expected RootWebArea + content AX nodes");
    assert_eq!(
        ax_nodes[0]
            .get("role")
            .and_then(|r| r.get("value"))
            .and_then(JsonValue::as_str),
        Some("RootWebArea")
    );

    // DOMSnapshot.captureSnapshot returns spec-shaped documents + strings + layout.
    let snap = ws.send_cmd(
        "DOMSnapshot.captureSnapshot",
        JsonValue::Object(vec![(
            "computedStyles".to_owned(),
            JsonValue::Array(Vec::new()),
        )]),
        Some(&session_id),
    );
    assert!(snap.get("error").is_none(), "captureSnapshot failed: {snap:?}");
    let snap_docs = snap
        .get("result")
        .and_then(|r| r.get("documents"))
        .and_then(JsonValue::as_array)
        .expect("DOMSnapshot documents array");
    assert_eq!(snap_docs.len(), 1);
    let snap_strings = snap
        .get("result")
        .and_then(|r| r.get("strings"))
        .and_then(JsonValue::as_array)
        .expect("DOMSnapshot strings array");
    assert!(snap_strings.len() >= 4);

    // Playwright CRPage setup methods + Page.createIsolatedWorld + Runtime.addBinding.
    for (method, params) in [
        (
            "Runtime.addBinding",
            JsonValue::Object(vec![(
                "name".to_owned(),
                JsonValue::String("__pwBinding".to_owned()),
            )]),
        ),
        (
            "Page.setInterceptFileChooserDialog",
            JsonValue::Object(vec![("enabled".to_owned(), JsonValue::Bool(false))]),
        ),
        ("Emulation.setEmulatedMedia", JsonValue::Object(Vec::new())),
        ("Page.setFontFamilies", JsonValue::Object(Vec::new())),
        ("Page.setFontSizes", JsonValue::Object(Vec::new())),
        ("Network.setExtraHTTPHeaders", JsonValue::Object(Vec::new())),
        ("CSS.enable", JsonValue::Object(Vec::new())),
        ("Debugger.enable", JsonValue::Object(Vec::new())),
    ] {
        let r = ws.send_cmd(method, params, Some(&session_id));
        assert!(r.get("error").is_none(), "{method} failed: {r:?}");
    }

    let iso = ws.send_cmd(
        "Page.createIsolatedWorld",
        JsonValue::Object(vec![
            ("frameId".to_owned(), JsonValue::String(target_id.clone())),
            (
                "worldName".to_owned(),
                JsonValue::String("__playwright_utility_world".to_owned()),
            ),
            ("grantUniveralAccess".to_owned(), JsonValue::Bool(true)),
        ]),
        Some(&session_id),
    );
    assert!(iso.get("error").is_none(), "createIsolatedWorld failed: {iso:?}");
    let iso_id = iso
        .get("result")
        .and_then(|r| r.get("executionContextId"))
        .and_then(JsonValue::as_i64)
        .expect("executionContextId");
    assert!(iso_id > 1);
    // Drain any prior executionContextCreated from /two navigation, then check isolated world event.
    let mut saw_isolated = false;
    for _ in 0..4 {
        let ev = ws.wait_for_event("Runtime.executionContextCreated", Duration::from_secs(5));
        let ctx = ev.get("params").and_then(|p| p.get("context")).unwrap();
        if ctx.get("id").and_then(JsonValue::as_i64) == Some(iso_id) {
            assert_eq!(
                ctx.get("name").and_then(JsonValue::as_str),
                Some("__playwright_utility_world")
            );
            assert_eq!(
                ctx.get("auxData")
                    .and_then(|a| a.get("isDefault"))
                    .and_then(JsonValue::as_bool),
                Some(false)
            );
            assert_eq!(
                ctx.get("auxData")
                    .and_then(|a| a.get("type"))
                    .and_then(JsonValue::as_str),
                Some("isolated")
            );
            saw_isolated = true;
            break;
        }
    }
    assert!(saw_isolated, "expected Runtime.executionContextCreated for isolated world");

    cdp.shutdown();
}

// =========================================================================
// Test 5: `<video poster="...">` image discovery & rendering
// =========================================================================

#[test]
fn video_poster_renders_fetched_image() {
    let red_poster = solid_png(64, 64, 220, 20, 20);
    let server = TestHttpServer::start(move |req| match req.path.as_str() {
        "/index.html" => HttpReply::new(
            "200 OK",
            "text/html; charset=utf-8",
            r#"<!doctype html>
<html>
<head><style>html, body { margin: 0; padding: 0; background: #ffffff; }</style></head>
<body>
  <video poster="/poster.png" width="64" height="64" style="display:block;margin:0;padding:0"></video>
</body>
</html>"#,
        ),
        "/poster.png" => HttpReply::new("200 OK", "image/png", red_poster.clone()),
        _ => HttpReply::new("404 Not Found", "text/plain", b"404".to_vec()),
    });

    let mut session = BrowserSession::new("Feather-PosterTest/0.1").unwrap();
    session.set_scripting(None);
    let page = session
        .load(&format!("{}/index.html", server.origin()))
        .unwrap();
    let rendered = session
        .render(
            &page,
            &RenderOptions {
                width: 128,
                height: 128,
                scale: 1.0,
                ..RenderOptions::default()
            },
        )
        .unwrap();

    assert!(
        server.requests().iter().any(|r| r.path == "/poster.png"),
        "expected /poster.png to be fetched for <video poster>"
    );
    assert_eq!(rendered.images.len(), 1, "poster image should be loaded");

    let rgba = rendered.surface.read_pixels().unwrap();
    let (r, g, b, a) = pixel_at(&rgba, rendered.surface.width(), 32, 32);
    assert!(
        r > 190 && g < 50 && b < 50 && a == 255,
        "expected red <video poster> pixel at (32,32), got rgba=({r},{g},{b},{a})"
    );
}

// =========================================================================
// Test 6: Sandboxed worker external CSS/JS, cookies, text input & blocklist
// =========================================================================

#[test]
fn sandboxed_worker_external_assets_text_input_and_broker_blocklist() {
    let tracker_hits = Arc::new(AtomicUsize::new(0));
    let tracker_hits_srv = Arc::clone(&tracker_hits);
    let tracker_png = solid_png(4, 4, 255, 0, 255);
    let tracker_server = TestHttpServer::start(move |_req| {
        tracker_hits_srv.fetch_add(1, Ordering::Relaxed);
        HttpReply::new("200 OK", "image/png", tracker_png.clone())
    });
    let tracker_port = tracker_server.port();

    let server = TestHttpServer::start(move |req| match req.path.as_str() {
        "/app" => {
            let html = format!(
                r#"<!doctype html>
<html>
<head>
  <title>Worker App</title>
  <link rel="stylesheet" href="/app.css">
</head>
<body>
  <input id="inp" type="text" value="">
  <img src="http://localhost:{tracker_port}/ad.png" width="4" height="4">
  <script src="/app.js"></script>
</body>
</html>"#
            );
            HttpReply::new("200 OK", "text/html; charset=utf-8", html)
                .header("Set-Cookie", "sbx=yes; Path=/")
                .header("Cache-Control", "no-store")
        }
        "/app.css" => HttpReply::new(
            "200 OK",
            "text/css; charset=utf-8",
            "html, body { margin: 0; padding: 0; background: #103050; }\n#inp { display: block; width: 200px; height: 40px; margin: 0; padding: 4px; }",
        )
        .header("Cache-Control", "no-store"),
        "/app.js" => {
            let ck = req.headers.get("cookie").cloned().unwrap_or_default();
            HttpReply::new(
                "200 OK",
                "text/javascript; charset=utf-8",
                format!("window.__scriptCookie = '{ck}';"),
            )
            .header("Cache-Control", "no-store")
        }
        _ => HttpReply::new("404 Not Found", "text/plain", b"404".to_vec()),
    });

    let mut list = DomainBlocklist::new();
    assert!(list.add_domain("localhost"));
    let blocklist = Arc::new(list);

    let mut session = BrowserSession::new("Feather-SandboxAssetsTest/0.1").unwrap();
    session.set_blocklist(Some(Arc::clone(&blocklist)));

    let worker_exe = Path::new(env!("CARGO_BIN_EXE_feather-viewer"));
    let mut tab = SandboxedTab::spawn(worker_exe, SandboxedTabConfig::default(), session)
        .expect("spawn sandboxed worker");

    let app_url = format!("{}/app", server.origin());
    let _meta = tab.navigate(&app_url, 320, 240, 1.0).unwrap();

    // 1. Blocked tracker subresource inside AppContainer worker hits tracker server 0 times.
    assert_eq!(
        tracker_hits.load(Ordering::Relaxed),
        0,
        "broker must block tracker subresource requested by sandboxed worker"
    );
    assert!(blocklist.blocked_count() >= 1);

    // 2. External <script src="/app.js"> and <link rel="stylesheet" href="/app.css">
    //    were proxied through the broker with the session's CookieJar!
    let script_ck = tab.evaluate_js("window.__scriptCookie").unwrap();
    assert!(script_ck.ok, "script cookie eval failed: {script_ck:?}");
    assert_eq!(script_ck.value_json, "\"sbx=yes\"");

    let css_req = server
        .requests()
        .into_iter()
        .find(|r| r.path == "/app.css")
        .expect("broker should proxy /app.css");
    assert_eq!(
        css_req.headers.get("cookie").map(String::as_str),
        Some("sbx=yes")
    );

    // Verify /app.css background (#103050) painted into SharedFrameSlot.
    {
        let (hdr, rgba) = tab.read_frame().unwrap();
        let (r, g, b, a) = pixel_at(rgba, hdr.width, 300, 200);
        assert!(
            r < 32 && (35..=65).contains(&g) && (65..=95).contains(&b) && a == 255,
            "expected #103050 CSS background at (300,200), got rgba=({r},{g},{b},{a})"
        );
    }

    // 3. Focus <input id="inp"> and type text via pointer + text_input + key!
    let _ = tab
        .pointer(PointerKind::Down, 20.0, 20.0, 0, Modifiers::default())
        .unwrap();
    let _ = tab
        .pointer(PointerKind::Up, 20.0, 20.0, 0, Modifiers::default())
        .unwrap();
    let _ = tab.text_input("hello").unwrap();
    let _ = tab
        .key(true, Some("a"), Some("KeyA"), 0x41, Modifiers::default(), false)
        .unwrap();
    let _ = tab
        .key(false, Some("a"), Some("KeyA"), 0x41, Modifiers::default(), false)
        .unwrap();

    let inp_val = tab
        .evaluate_js("document.getElementById('inp').value")
        .unwrap();
    assert!(inp_val.ok, "input eval failed: {inp_val:?}");
    assert_eq!(inp_val.value_json, "\"hello\"");

    tab.shutdown();
}

// =========================================================================
// Test 7: BrokerTransport JS fetch() & binary <img> inside FULL AppContainer
// =========================================================================

#[test]
fn broker_transport_proxies_js_fetch_over_ipc() {
    let logo_png = solid_png(64, 64, 30, 120, 220);
    let server = TestHttpServer::start(move |req| match req.path.as_str() {
        "/fetch-page" => HttpReply::new(
            "200 OK",
            "text/html; charset=utf-8",
            r#"<!doctype html>
<html>
<head><title>Fetch Test</title></head>
<body>
  <img id="logo" src="/logo.png" width="64" height="64">
  <script>
    window.__apiResult = 'pending';
    fetch('/api/echo')
      .then(function (r) { return r.text(); })
      .then(function (t) { window.__apiResult = t; })
      .catch(function (e) { window.__apiResult = 'err:' + e; });
  </script>
</body>
</html>"#,
        )
        .header("Set-Cookie", "ipc_ck=ok; Path=/")
        .header("Cache-Control", "no-store"),
        "/api/echo" => {
            let ck = req.headers.get("cookie").cloned().unwrap_or_default();
            HttpReply::new("200 OK", "text/plain; charset=utf-8", format!("pong:{ck}"))
                .header("Cache-Control", "no-store")
        }
        "/logo.png" => HttpReply::new("200 OK", "image/png", logo_png.clone())
            .header("Cache-Control", "no-store"),
        _ => HttpReply::new("404 Not Found", "text/plain", b"404".to_vec()),
    });

    let session = BrowserSession::new("Feather-BrokerTransportTest/0.1").unwrap();
    let worker_exe = Path::new(env!("CARGO_BIN_EXE_feather-viewer"));

    // Runs inside the FULL zero-capability Windows AppContainer + Low-IL + ACG
    // + Job Object sandbox! `Fetcher::from_transport(BrokerTransport)` avoids
    // `WinHttpOpen` completely and proxies JS `fetch()` and binary `<img>`
    // probes end-to-end through the broker's `BrowserSession`.
    let mut tab = SandboxedTab::spawn(worker_exe, SandboxedTabConfig::default(), session)
        .expect("spawn full AppContainer + Low-IL + ACG worker");
    assert!(
        tab.security_status().is_app_container,
        "JS fetch() test must run inside full zero-capability AppContainer"
    );
    assert!(tab.security_status().is_low_integrity);
    assert!(tab.security_status().acg_enforced);
    assert!(tab.security_status().in_job);

    let url = format!("{}/fetch-page", server.origin());
    let _meta = tab.navigate(&url, 200, 150, 1.0).unwrap();

    let deadline = Instant::now() + Duration::from_secs(5);
    let mut fetched_value = String::new();
    while Instant::now() < deadline {
        let _ = tab.tick().unwrap();
        let res = tab.evaluate_js("window.__apiResult").unwrap();
        if res.ok && res.value_json != "\"pending\"" {
            fetched_value = res.value_json;
            break;
        }
        thread::sleep(Duration::from_millis(25));
    }
    assert_eq!(
        fetched_value, "\"pong:ipc_ck=ok\"",
        "BrokerTransport must proxy JS fetch() over IPC inside full AppContainer"
    );

    // Verify arbitrary binary PNG dimensions (`naturalWidth` / `naturalHeight`)
    // resolve cleanly inside the full AppContainer worker with no lossy UTF-8.
    let img_dims = tab
        .evaluate_js(
            "(() => { const img = document.getElementById('logo'); return img.naturalWidth + 'x' + img.naturalHeight; })()",
        )
        .unwrap();
    assert!(img_dims.ok, "image dimensions eval failed: {img_dims:?}");
    assert_eq!(img_dims.value_json, "\"64x64\"");

    tab.shutdown();
}

// =========================================================================
// Test 8: AppContainer JS `document.cookie` + `location.replace()` / `reload()`
//         + bidirectional cookie sync + `@media (scripting: enabled)` `<noscript>`
// =========================================================================

#[test]
fn sandboxed_worker_js_redirect_cookie_sync_and_noscript_hidden() {
    let server = TestHttpServer::start(|req| match req.path.as_str() {
        "/step1" => HttpReply::new(
            "200 OK",
            "text/html; charset=utf-8",
            r#"<!doctype html>
<html>
<head><title>Step 1 Gate</title></head>
<body style="margin:0;background:#ffffff">
  <noscript>Please enable JavaScript</noscript>
  <script>
    document.cookie = "js_verified=yes; path=/";
    location.replace("/step2");
  </script>
</body>
</html>"#,
        )
        .header("Set-Cookie", "srv_visible=from_server; Path=/")
        .header("Set-Cookie", "srv_secret=top_secret; HttpOnly; Path=/")
        .header("Cache-Control", "no-store"),
        "/step2" => {
            let ck = req.headers.get("cookie").cloned().unwrap_or_default();
            let has_js = ck.split(';').any(|p| p.trim() == "js_verified=yes");
            let has_secret = ck.split(';').any(|p| p.trim() == "srv_secret=top_secret");
            if has_js && has_secret {
                HttpReply::new(
                    "200 OK",
                    "text/html; charset=utf-8",
                    r#"<!doctype html>
<html>
<head>
  <title>JS Redirect Worked!</title>
  <style>
    html, body { margin: 0; padding: 0; background: #183048; }
    noscript { display: block !important; width: 200px; height: 150px; background: #ff0000; }
  </style>
</head>
<body>
  <noscript id="ns">Please enable JavaScript</noscript>
  <h1 id="heading">JS Redirect Worked!</h1>
  <script>window.__seenCookie = document.cookie;</script>
</body>
</html>"#,
                )
                .header("Cache-Control", "no-store")
            } else {
                HttpReply::new(
                    "403 Forbidden",
                    "text/html; charset=utf-8",
                    format!(
                        "<!doctype html><html><head><title>Forbidden</title></head><body><h1>Missing cookie: {ck}</h1></body></html>"
                    ),
                )
                .header("Cache-Control", "no-store")
            }
        }
        "/self-loop" => HttpReply::new(
            "200 OK",
            "text/html; charset=utf-8",
            r#"<!doctype html><html><head><title>Loop Guard</title></head><body><script>location.reload();</script></body></html>"#,
        )
        .header("Cache-Control", "no-store"),
        "/cookie-reload" => {
            let ck = req.headers.get("cookie").cloned().unwrap_or_default();
            if ck.split(';').any(|p| p.trim() == "reloaded=1") {
                HttpReply::new(
                    "200 OK",
                    "text/html; charset=utf-8",
                    r#"<!doctype html><html><head><title>Cookie Reload OK</title></head><body><h1>Passed</h1></body></html>"#,
                )
                .header("Cache-Control", "no-store")
            } else {
                HttpReply::new(
                    "200 OK",
                    "text/html; charset=utf-8",
                    r#"<!doctype html><html><head><title>Gate</title></head><body><script>document.cookie = "reloaded=1; path=/"; location.reload();</script></body></html>"#,
                )
                .header("Cache-Control", "no-store")
            }
        }
        _ => HttpReply::new("404 Not Found", "text/plain", b"404".to_vec()),
    });

    let session = BrowserSession::new("Feather-JsRedirectTest/0.1").unwrap();
    let worker_exe = Path::new(env!("CARGO_BIN_EXE_feather-viewer"));

    let mut tab = SandboxedTab::spawn(worker_exe, SandboxedTabConfig::default(), session)
        .expect("spawn full AppContainer worker");
    assert!(tab.security_status().is_app_container);

    // 1. Navigate to /step1 -> sets `js_verified=yes` via `document.cookie`,
    //    follows `location.replace("/step2")` automatically, sends BOTH the
    //    JS-set cookie and broker-held `HttpOnly` cookie to `/step2`, and lands
    //    on `/step2` without pushing `/step1` onto Back history.
    let step1_url = format!("{}/step1", server.origin());
    let step2_url = format!("{}/step2", server.origin());
    let meta = tab.navigate(&step1_url, 200, 150, 1.0).unwrap();
    assert_eq!(meta.url, step2_url, "must land on /step2 after location.replace()");
    assert_eq!(meta.title, "JS Redirect Worked!");
    assert!(
        !meta.can_go_back,
        "intermediate script-redirect stub /step1 must not be pushed onto Back history"
    );

    let heading = tab
        .evaluate_js("document.getElementById('heading').textContent")
        .unwrap();
    assert!(heading.ok, "heading eval failed: {heading:?}");
    assert_eq!(heading.value_json, "\"JS Redirect Worked!\"");

    // 2. Verify bidirectional cookie sync + HttpOnly isolation in `document.cookie`.
    let doc_ck = tab.evaluate_js("window.__seenCookie").unwrap();
    assert!(doc_ck.ok, "document.cookie eval failed: {doc_ck:?}");
    assert!(
        doc_ck.value_json.contains("js_verified=yes"),
        "expected js_verified=yes in document.cookie, got {}",
        doc_ck.value_json
    );
    assert!(
        doc_ck.value_json.contains("srv_visible=from_server"),
        "expected server Set-Cookie synced to worker document.cookie, got {}",
        doc_ck.value_json
    );
    assert!(
        !doc_ck.value_json.contains("srv_secret"),
        "HttpOnly cookie must remain hidden from document.cookie, got {}",
        doc_ck.value_json
    );
    assert!(
        tab.session()
            .fetcher()
            .cookies()
            .cookies()
            .iter()
            .any(|c| c.name == "js_verified" && c.value == "yes"),
        "worker JS document.cookie write must be synced into broker BrowserSession CookieJar"
    );

    // 3. Verify `<noscript>` is hidden both in CSSOM (`display: none`) and painted
    //    pixels (`#183048` background, NOT `#ff0000` red `<noscript>` box).
    let ns_display = tab
        .evaluate_js("getComputedStyle(document.getElementById('ns')).display")
        .unwrap();
    assert!(ns_display.ok, "noscript computed style eval failed: {ns_display:?}");
    assert_eq!(ns_display.value_json, "\"none\"");
    {
        let (hdr, rgba) = tab.read_frame().unwrap();
        let (r, g, b, a) = pixel_at(rgba, hdr.width, 100, 120);
        assert!(
            r < 48 && g < 72 && (50..=100).contains(&b) && a == 255,
            "expected #183048 background (noscript hidden, not red), got rgba=({r},{g},{b},{a})"
        );
    }

    // 4. Verify unconditional `location.reload()` without cookie changes does NOT loop.
    let loop_url = format!("{}/self-loop", server.origin());
    let loop_meta = tab.navigate(&loop_url, 200, 150, 1.0).unwrap();
    assert_eq!(loop_meta.title, "Loop Guard");
    let loop_hits = server
        .requests()
        .iter()
        .filter(|r| r.path == "/self-loop")
        .count();
    assert_eq!(
        loop_hits, 1,
        "identical self-reload without cookie changes must stop after 1 fetch"
    );

    // 5. Verify `document.cookie = ...; location.reload()` DOES reload once with the new cookie.
    let reload_url = format!("{}/cookie-reload", server.origin());
    let reload_meta = tab.navigate(&reload_url, 200, 150, 1.0).unwrap();
    assert_eq!(reload_meta.title, "Cookie Reload OK");
    let reload_hits = server
        .requests()
        .iter()
        .filter(|r| r.path == "/cookie-reload")
        .count();
    assert_eq!(reload_hits, 2);

    tab.shutdown();
}

#[test]
fn sandboxed_worker_timers_fetch_scroll_history_images_and_eval_nav_errors() {
    let png_bytes = feather_gfx::Surface::new(200, 180, 1.0)
        .expect("create surface")
        .encode_png()
        .expect("encode png");
    let dead_port = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };

    let png_for_srv = png_bytes.clone();
    let server = TestHttpServer::start(move |req| match req.path.as_str() {
        "/banner.png" => HttpReply::new("200 OK", "image/png", png_for_srv.clone()),
        "/api" => HttpReply::new("200 OK", "text/plain; charset=utf-8", b"worker-fetch-ok".to_vec())
            .header("Cache-Control", "no-store"),
        "/scriptless" => HttpReply::new(
            "200 OK",
            "text/html; charset=utf-8",
            r#"<!doctype html><html><head><title>Scriptless</title><style>
                html, body { margin: 0; padding: 0; }
                img { display: block; }
                #below { display: block; width: 200px; height: 40px; background: #00aa44; }
            </style></head><body><img src="/banner.png"><a id="below" href="/page2">Next</a></body></html>"#,
        ),
        "/page1" => HttpReply::new(
            "200 OK",
            "text/html; charset=utf-8",
            format!(
                r#"<!doctype html><html><head><title>Worker One</title><style>
                    html, body {{ margin: 0; padding: 0; background: #ffffff; }}
                    img {{ display: block; }}
                    #below {{ display: block; width: 200px; height: 40px; background: #00aa44; }}
                    .spacer {{ height: 900px; background: #eeeeee; }}
                    #target {{ display: block; width: 200px; height: 60px; background: #cc2222; }}
                </style></head><body>
                    <img src="/banner.png">
                    <a id="below" href="/page2">Go Two</a>
                    <a id="bad" href="http://127.0.0.1:{dead_port}/fail">Broken</a>
                    <div class="spacer"></div>
                    <button id="target" onclick="window.__hit = true;">Hit Me</button>
                    <script>
                      window.__timer = false;
                      window.__fetched = '';
                    </script>
                </body></html>"#
            ),
        ),
        "/page2" => HttpReply::new(
            "200 OK",
            "text/html; charset=utf-8",
            r#"<!doctype html><html><head><title>Worker Two</title></head><body><p>Two</p></body></html>"#,
        ),
        _ => HttpReply::new("404 Not Found", "text/plain", b"404".to_vec()),
    });

    let session = BrowserSession::new("Feather-EngineFixesTest/0.1").unwrap();
    let worker_exe = Path::new(env!("CARGO_BIN_EXE_feather-viewer"));
    let mut tab = SandboxedTab::spawn(worker_exe, SandboxedTabConfig::default(), session)
        .expect("spawn sandboxed worker");

    // Issue 4 (scriptless page with lazy PageScript attach): unsized <img> pushes #below to y >= 180.
    let scriptless_url = format!("{}/scriptless", server.origin());
    let _ = tab.navigate(&scriptless_url, 320, 300, 1.0).unwrap();
    let scriptless_top: f64 = tab
        .evaluate_js("document.getElementById('below').getBoundingClientRect().top")
        .unwrap()
        .value_json
        .parse()
        .expect("numeric top");
    assert!(
        scriptless_top >= 179.0,
        "lazy script attach must see probed 180px image height, got top={scriptless_top}"
    );

    // Navigate to scripted /page1.
    let page1_url = format!("{}/page1", server.origin());
    let page2_url = format!("{}/page2", server.origin());
    let _ = tab.navigate(&page1_url, 320, 300, 1.0).unwrap();

    // Issue 4 (scripted page): #below rect agrees with painted 180px image.
    let scripted_top: f64 = tab
        .evaluate_js("document.getElementById('below').getBoundingClientRect().top")
        .unwrap()
        .value_json
        .parse()
        .expect("numeric top");
    assert!(
        scripted_top >= 179.0,
        "scripted page getBoundingClientRect must include 180px unsized image, got {scripted_top}"
    );

    // Issue 1: script_tick() advances both setTimeout and brokered fetch() callbacks.
    let (_, meta_after_eval) = tab
        .evaluate_js_with_meta(
            "setTimeout(function() { window.__timer = true; }, 25); \
             fetch('/api').then(function(r) { return r.text(); }).then(function(t) { window.__fetched = t; }); \
             'started'",
        )
        .unwrap();
    assert!(
        meta_after_eval
            .as_ref()
            .and_then(|m| m.next_wakeup_ms)
            .is_some(),
        "pending timer/fetch must report next_wakeup_ms"
    );
    let mut async_done = false;
    for _ in 0..30 {
        std::thread::sleep(Duration::from_millis(15));
        let _ = tab.script_tick().unwrap();
        let st = tab
            .evaluate_js("window.__timer + ':' + window.__fetched")
            .unwrap();
        if st.value_json == "\"true:worker-fetch-ok\"" {
            async_done = true;
            break;
        }
    }
    assert!(async_done, "script_tick must drive both timer and fetch callbacks");

    // Issue 2: scrollIntoView + key scrolling move painted pixels and pointer hit-testing.
    let frame_top: Vec<u8> = tab.read_frame().unwrap().1.to_vec();
    let _ = tab
        .evaluate_js("document.getElementById('target').scrollIntoView()")
        .unwrap();
    let frame_scrolled: Vec<u8> = tab.read_frame().unwrap().1.to_vec();
    assert_ne!(frame_top, frame_scrolled, "scrollIntoView must update painted pixels");
    let target_y: f64 = tab
        .evaluate_js(
            "(() => { const r = document.getElementById('target').getBoundingClientRect(); return r.top + r.height / 2; })()",
        )
        .unwrap()
        .value_json
        .parse()
        .expect("target center y");
    let _ = tab
        .pointer(PointerKind::Down, 50.0, target_y as f32, 0, Modifiers::default())
        .unwrap();
    let _ = tab
        .pointer(PointerKind::Up, 50.0, target_y as f32, 0, Modifiers::default())
        .unwrap();
    assert_eq!(
        tab.evaluate_js("Boolean(window.__hit)").unwrap().value_json,
        "true",
        "pointer click after scrollIntoView must hit-test scrolled target"
    );
    let _ = tab
        .key(true, Some("Home"), Some("Home"), feather_viewer::key::HOME, Modifiers::default(), false)
        .unwrap();
    assert_eq!(
        tab.evaluate_js("window.scrollY").unwrap().value_json,
        "0",
        "Home key must scroll back to top"
    );
    let _ = tab
        .key(
            true,
            Some("PageDown"),
            Some("PageDown"),
            feather_viewer::key::PAGE_DOWN,
            Modifiers::default(),
            false,
        )
        .unwrap();
    let pgdn_y: f64 = tab
        .evaluate_js("window.scrollY")
        .unwrap()
        .value_json
        .parse()
        .expect("scrollY");
    assert!(pgdn_y > 100.0, "PageDown key must scroll down, got {pgdn_y}");
    let _ = tab.evaluate_js("window.scrollTo(0, 0)").unwrap();

    // Issue 6: element.click() to an unreachable host must return BrokerError::WorkerError and preserve /page1.
    let err = tab
        .evaluate_js("document.getElementById('bad').click()")
        .expect_err("unreachable element.click() must return an error");
    assert!(
        matches!(err, BrokerError::WorkerError(_)),
        "expected WorkerError for unreachable click, got {err:?}"
    );
    assert_eq!(
        tab.evaluate_js("location.href").unwrap().value_json,
        format!("\"{page1_url}\"")
    );

    // Issue 4 + clicking #below at getBoundingClientRect center navigates to /page2.
    let _ = tab
        .pointer(PointerKind::Down, 50.0, (scripted_top + 20.0) as f32, 0, Modifiers::default())
        .unwrap();
    let nav_meta = tab
        .pointer(PointerKind::Up, 50.0, (scripted_top + 20.0) as f32, 0, Modifiers::default())
        .unwrap();
    assert_eq!(nav_meta.url, page2_url);

    // Issue 3: navigation_history, navigate_to_history_entry, and history.back()/forward().
    let hist = tab.navigation_history().unwrap();
    assert_eq!(hist.entries.len(), 3);
    assert_eq!(hist.current_index, Some(2));
    let page1_entry_id = hist.entries[1].id;

    let back_meta = tab.navigate_to_history_entry(page1_entry_id).unwrap();
    assert_eq!(back_meta.url, page1_url);
    assert!(back_meta.can_go_back);
    assert!(back_meta.can_go_forward);

    let (_, fwd_meta) = tab.evaluate_js_with_meta("history.forward()").unwrap();
    assert_eq!(fwd_meta.unwrap().url, page2_url);

    let (_, back2_meta) = tab.evaluate_js_with_meta("history.back()").unwrap();
    assert_eq!(back2_meta.unwrap().url, page1_url);

    let bad_entry = tab.navigate_to_history_entry(999_999);
    assert!(matches!(bad_entry, Err(BrokerError::WorkerError(_))));

    tab.shutdown();
}

#[test]
fn sandboxed_worker_streams_events_and_buffers_response_bodies() {
    #[derive(Default)]
    struct RecordedEvents {
        console: Vec<ConsoleLogEntry>,
        exceptions: Vec<ExceptionRecord>,
        dialogs: Vec<DialogRecord>,
        requests: Vec<(u64, String, String, bool)>,
        responses: Vec<NetworkLogEntry>,
        finished: Vec<(u64, usize)>,
        failed: Vec<(u64, String, bool)>,
    }

    struct CaptureObserver(Arc<Mutex<RecordedEvents>>);

    impl BrokerEventObserver for CaptureObserver {
        fn on_console(&self, entry: &ConsoleLogEntry) {
            self.0.lock().unwrap().console.push(entry.clone());
        }
        fn on_exception(&self, record: &ExceptionRecord) {
            self.0.lock().unwrap().exceptions.push(record.clone());
        }
        fn on_dialog(&self, record: &DialogRecord) {
            self.0.lock().unwrap().dialogs.push(record.clone());
        }
        fn on_network_request_will_be_sent(
            &self,
            id: u64,
            method: &str,
            url: &str,
            _headers: &[(String, String)],
            is_subresource: bool,
            _timestamp_ms: u64,
        ) {
            self.0
                .lock()
                .unwrap()
                .requests
                .push((id, method.to_owned(), url.to_owned(), is_subresource));
        }
        fn on_network_response_received(&self, entry: &NetworkLogEntry) {
            self.0.lock().unwrap().responses.push(entry.clone());
        }
        fn on_network_loading_finished(
            &self,
            id: u64,
            encoded_data_length: usize,
            _timestamp_ms: u64,
        ) {
            self.0
                .lock()
                .unwrap()
                .finished
                .push((id, encoded_data_length));
        }
        fn on_network_loading_failed(
            &self,
            id: u64,
            error: &str,
            blocked: bool,
            _timestamp_ms: u64,
        ) {
            self.0
                .lock()
                .unwrap()
                .failed
                .push((id, error.to_owned(), blocked));
        }
    }

    let png_bytes = solid_png(8, 8, 12, 34, 56);
    let png_clone = png_bytes.clone();
    let server = TestHttpServer::start(move |req| match req.path.as_str() {
        "/" => HttpReply::new(
            "200 OK",
            "text/html; charset=utf-8",
            concat!(
                "<!doctype html><html><head><title>Events</title></head><body>",
                "<img src=\"/pixel.png\" width=\"8\" height=\"8\">",
                "<script>",
                "console.log('hello-stream');",
                "window.confirm('proceed?');",
                "fetch('/data.json').then(r => r.text()).then(t => { window.__fetched = t; });",
                "throw new TypeError('stream-boom');",
                "</script>",
                "</body></html>",
            ),
        ),
        "/data.json" => HttpReply::new("200 OK", "application/json", r#"{"ok":true}"#),
        "/pixel.png" => HttpReply::new("200 OK", "image/png", png_clone.clone()),
        _ => HttpReply::new("404 Not Found", "text/plain", "missing"),
    });

    let mut session = BrowserSession::new("FeatherTest/0.1").unwrap();
    let blocklist = Arc::new(DomainBlocklist::parse("blocked.invalid").with_enabled(true));
    session.set_blocklist(Some(blocklist));

    let worker_exe = Path::new(env!("CARGO_BIN_EXE_feather-viewer"));
    let mut tab =
        SandboxedTab::spawn(worker_exe, SandboxedTabConfig::default(), session).unwrap();
    let events = Arc::new(Mutex::new(RecordedEvents::default()));
    tab.set_observer(Some(Arc::new(CaptureObserver(Arc::clone(&events)))));

    tab.set_dialog_policy(true, None).unwrap();
    tab.navigate(&format!("{}/", server.origin), 640, 480, 1.0)
        .unwrap();

    // Pump ticks until async fetch('/data.json') completes.
    for _ in 0..20 {
        let _ = tab.script_tick();
        if tab
            .evaluate_js("window.__fetched || ''")
            .unwrap()
            .value_json
            .contains("ok")
        {
            break;
        }
        thread::sleep(Duration::from_millis(20));
    }

    // Trigger a blocked subresource fetch to verify on_network_loading_failed.
    let _ = tab
        .evaluate_js("fetch('http://blocked.invalid/pixel.js').catch(() => {})")
        .unwrap();
    for _ in 0..10 {
        let _ = tab.script_tick();
        if !events.lock().unwrap().failed.is_empty() {
            break;
        }
        thread::sleep(Duration::from_millis(20));
    }

    // Verify observer received live streamed events.
    let snap = events.lock().unwrap();
    assert!(
        snap.console
            .iter()
            .any(|c| c.level == "log" && c.text.contains("hello-stream")),
        "expected console log event, got {:?}",
        snap.console
    );
    assert!(
        snap.exceptions
            .iter()
            .any(|e| e.name == "TypeError" && e.message == "stream-boom"),
        "expected structured exception event, got {:?}",
        snap.exceptions
    );
    assert!(
        snap.dialogs
            .iter()
            .any(|d| d.kind == "confirm" && d.message == "proceed?" && d.accepted),
        "expected dialog event, got {:?}",
        snap.dialogs
    );

    let json_resp = snap
        .responses
        .iter()
        .find(|r| r.url.ends_with("/data.json"))
        .expect("expected /data.json response event");
    let png_resp = snap
        .responses
        .iter()
        .find(|r| r.url.ends_with("/pixel.png"))
        .expect("expected /pixel.png response event");
    assert!(snap.requests.iter().any(|(id, _, _, _)| *id == json_resp.id));
    assert!(snap.finished.iter().any(|(id, _)| *id == json_resp.id));
    assert!(
        snap.failed.iter().any(|(_, _, blocked)| *blocked),
        "expected blocked failure event, got {:?}",
        snap.failed
    );
    let json_id = json_resp.id;
    let png_id = png_resp.id;
    drop(snap);

    // Verify response bodies: UTF-8 JSON (not base64) and binary PNG (base64).
    let (json_body, json_b64) = tab
        .network_response_body(json_id)
        .expect("json response body");
    assert!(!json_b64);
    assert_eq!(json_body, r#"{"ok":true}"#);

    let (png_body_b64, png_is_b64) = tab
        .network_response_body(png_id)
        .expect("png response body");
    assert!(png_is_b64);
    assert_eq!(base64_decode(&png_body_b64).as_deref(), Some(png_bytes.as_slice()));

    // Verify existing Feather.* polling helpers remain populated.
    let polled_console = tab.console_messages(false).unwrap();
    assert!(polled_console.iter().any(|c| c.text.contains("hello-stream")));
    let polled_dialogs = tab.dialogs(false).unwrap();
    assert!(polled_dialogs.iter().any(|d| d.message == "proceed?"));

    tab.shutdown();
}
