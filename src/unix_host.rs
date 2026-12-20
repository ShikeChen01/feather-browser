//! Cross-platform AI Agent Browser Host for Linux & macOS.
//!
//! Launches a memory-tuned Chromium runtime with Feather's 4,805-domain
//! ad/tracker blocker (zero-overhead O(1) loopback PAC + instant sink),
//! exposes Chrome DevTools Protocol (`--remote-debugging-port`) cleanly for
//! Playwright / Puppeteer / Browser-Use / MCP agents, provides Feather's
//! loopback JSON tab-control API (`--control-port`), tracks exact full
//! process-tree RAM, and automatically reaps excess idle background tabs to
//! stay inside `--memory-budget-mb`.

#![forbid(unsafe_code)]

use std::collections::{BTreeSet, HashMap, HashSet};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitCode, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use feather_cdp::CdpServerConfig;
use feather_fetch::DomainBlocklist;
use feather_viewer::{CdpViewerOptions, start_cdp_server_with_options};
use serde_json::{Value, json};

const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
const BUILTIN_BLOCKLIST: &str = include_str!("../assets/blocklist.txt");

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum EngineKind {
    #[default]
    Chromium,
    Feather,
}

fn parse_engine_kind(value: &str) -> Result<EngineKind, String> {
    if value.eq_ignore_ascii_case("feather") {
        Ok(EngineKind::Feather)
    } else if value.eq_ignore_ascii_case("chromium") {
        Ok(EngineKind::Chromium)
    } else {
        Err(format!(
            "invalid --engine value '{value}' (expected 'feather' or 'chromium')"
        ))
    }
}

fn push_csv_origins(out: &mut Vec<String>, raw: &str) {
    for part in raw.split(',') {
        let trimmed = part.trim();
        if !trimmed.is_empty() {
            out.push(trimmed.to_owned());
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct CliOptions {
    engine: EngineKind,
    headless: bool,
    remote_debugging_port: u16,
    remote_allow_origins: Vec<String>,
    control_port: Option<u16>,
    browser_bin: Option<PathBuf>,
    worker_exe: Option<PathBuf>,
    data_dir: Option<PathBuf>,
    discard_after_secs: u64,
    memory_budget_mb: u64,
    renderer_limit: u32,
    block_trackers: bool,
    no_sandbox: bool,
    extra_blocklist: Option<PathBuf>,
    close_after_ms: Option<u64>,
    show_help: bool,
    show_version: bool,
    urls: Vec<String>,
}

impl Default for CliOptions {
    fn default() -> Self {
        Self {
            engine: EngineKind::Chromium,
            headless: false,
            remote_debugging_port: 9222,
            remote_allow_origins: Vec::new(),
            control_port: None,
            browser_bin: None,
            worker_exe: None,
            data_dir: None,
            discard_after_secs: 600,
            memory_budget_mb: 1200,
            renderer_limit: 6,
            block_trackers: true,
            no_sandbox: false,
            extra_blocklist: None,
            close_after_ms: None,
            show_help: false,
            show_version: false,
            urls: Vec::new(),
        }
    }
}

fn parse_cli<I, S>(args: I) -> Result<CliOptions, String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut opts = CliOptions::default();
    let mut iter = args.into_iter();
    let mut positional_only = false;
    while let Some(raw) = iter.next() {
        let arg = raw.as_ref();
        if positional_only {
            opts.urls.push(arg.to_owned());
            continue;
        }
        if arg == "--" {
            positional_only = true;
            continue;
        }
        match arg {
            "-h" | "--help" => opts.show_help = true,
            "-V" | "--version" => opts.show_version = true,
            "--headless" => opts.headless = true,
            "--no-blocker" => opts.block_trackers = false,
            "--no-sandbox" => opts.no_sandbox = true,
            "--engine" => {
                let val = iter.next().ok_or_else(|| {
                    "--engine requires a value ('feather' or 'chromium')".to_owned()
                })?;
                opts.engine = parse_engine_kind(val.as_ref())?;
            }
            s if s.starts_with("--engine=") => {
                let val = &s["--engine=".len()..];
                opts.engine = parse_engine_kind(val)?;
            }
            "--remote-debugging-port" => {
                let val = iter
                    .next()
                    .ok_or_else(|| "--remote-debugging-port requires a port".to_owned())?;
                opts.remote_debugging_port = val
                    .as_ref()
                    .parse::<u16>()
                    .map_err(|_| format!("invalid --remote-debugging-port '{}'", val.as_ref()))?;
            }
            s if s.starts_with("--remote-debugging-port=") => {
                let val = &s["--remote-debugging-port=".len()..];
                opts.remote_debugging_port = val
                    .parse::<u16>()
                    .map_err(|_| format!("invalid --remote-debugging-port '{val}'"))?;
            }
            "--remote-allow-origins" => {
                let val = iter
                    .next()
                    .ok_or_else(|| "--remote-allow-origins requires an origin list".to_owned())?;
                push_csv_origins(&mut opts.remote_allow_origins, val.as_ref());
            }
            s if s.starts_with("--remote-allow-origins=") => {
                push_csv_origins(
                    &mut opts.remote_allow_origins,
                    &s["--remote-allow-origins=".len()..],
                );
            }
            "--worker-exe" => {
                let val = iter
                    .next()
                    .ok_or_else(|| "--worker-exe requires a path".to_owned())?;
                if val.as_ref().is_empty() {
                    return Err("--worker-exe cannot be empty".to_owned());
                }
                opts.worker_exe = Some(PathBuf::from(val.as_ref()));
            }
            s if s.starts_with("--worker-exe=") => {
                let val = &s["--worker-exe=".len()..];
                if val.is_empty() {
                    return Err("--worker-exe cannot be empty".to_owned());
                }
                opts.worker_exe = Some(PathBuf::from(val));
            }
            "--control-port" => {
                let val = iter
                    .next()
                    .ok_or_else(|| "--control-port requires a port".to_owned())?;
                let port = val
                    .as_ref()
                    .parse::<u16>()
                    .map_err(|_| format!("invalid --control-port '{}'", val.as_ref()))?;
                opts.control_port = (port != 0).then_some(port);
            }
            s if s.starts_with("--control-port=") => {
                let val = &s["--control-port=".len()..];
                let port = val
                    .parse::<u16>()
                    .map_err(|_| format!("invalid --control-port '{val}'"))?;
                opts.control_port = (port != 0).then_some(port);
            }
            "--browser-bin" => {
                let val = iter
                    .next()
                    .ok_or_else(|| "--browser-bin requires a path".to_owned())?;
                if val.as_ref().is_empty() {
                    return Err("--browser-bin cannot be empty".to_owned());
                }
                opts.browser_bin = Some(PathBuf::from(val.as_ref()));
            }
            s if s.starts_with("--browser-bin=") => {
                let val = &s["--browser-bin=".len()..];
                if val.is_empty() {
                    return Err("--browser-bin cannot be empty".to_owned());
                }
                opts.browser_bin = Some(PathBuf::from(val));
            }
            "--data-dir" => {
                let val = iter
                    .next()
                    .ok_or_else(|| "--data-dir requires a directory path".to_owned())?;
                opts.data_dir = Some(PathBuf::from(val.as_ref()));
            }
            s if s.starts_with("--data-dir=") => {
                opts.data_dir = Some(PathBuf::from(&s["--data-dir=".len()..]));
            }
            "--discard-after-secs" => {
                let val = iter
                    .next()
                    .ok_or_else(|| "--discard-after-secs requires seconds".to_owned())?;
                opts.discard_after_secs = val
                    .as_ref()
                    .parse::<u64>()
                    .map_err(|_| format!("invalid --discard-after-secs '{}'", val.as_ref()))?;
            }
            s if s.starts_with("--discard-after-secs=") => {
                let val = &s["--discard-after-secs=".len()..];
                opts.discard_after_secs = val
                    .parse::<u64>()
                    .map_err(|_| format!("invalid --discard-after-secs '{val}'"))?;
            }
            "--memory-budget-mb" => {
                let val = iter
                    .next()
                    .ok_or_else(|| "--memory-budget-mb requires MiB".to_owned())?;
                opts.memory_budget_mb = val
                    .as_ref()
                    .parse::<u64>()
                    .map_err(|_| format!("invalid --memory-budget-mb '{}'", val.as_ref()))?;
            }
            s if s.starts_with("--memory-budget-mb=") => {
                let val = &s["--memory-budget-mb=".len()..];
                opts.memory_budget_mb = val
                    .parse::<u64>()
                    .map_err(|_| format!("invalid --memory-budget-mb '{val}'"))?;
            }
            "--renderer-limit" => {
                let val = iter
                    .next()
                    .ok_or_else(|| "--renderer-limit requires a positive integer".to_owned())?;
                opts.renderer_limit = val
                    .as_ref()
                    .parse::<u32>()
                    .map_err(|_| format!("invalid --renderer-limit '{}'", val.as_ref()))?
                    .max(1);
            }
            s if s.starts_with("--renderer-limit=") => {
                let val = &s["--renderer-limit=".len()..];
                opts.renderer_limit = val
                    .parse::<u32>()
                    .map_err(|_| format!("invalid --renderer-limit '{val}'"))?
                    .max(1);
            }
            "--extra-blocklist" => {
                let val = iter
                    .next()
                    .ok_or_else(|| "--extra-blocklist requires a file path".to_owned())?;
                opts.extra_blocklist = Some(PathBuf::from(val.as_ref()));
            }
            s if s.starts_with("--extra-blocklist=") => {
                opts.extra_blocklist = Some(PathBuf::from(&s["--extra-blocklist=".len()..]));
            }
            "--close-after-ms" => {
                let val = iter
                    .next()
                    .ok_or_else(|| "--close-after-ms requires milliseconds".to_owned())?;
                opts.close_after_ms = Some(
                    val.as_ref()
                        .parse::<u64>()
                        .map_err(|_| format!("invalid --close-after-ms '{}'", val.as_ref()))?,
                );
            }
            s if s.starts_with("--close-after-ms=") => {
                let val = &s["--close-after-ms=".len()..];
                opts.close_after_ms = Some(
                    val.parse::<u64>()
                        .map_err(|_| format!("invalid --close-after-ms '{val}'"))?,
                );
            }
            s if s.starts_with("--") => return Err(format!("unknown option '{s}'")),
            _ => opts.urls.push(arg.to_owned()),
        }
    }
    Ok(opts)
}

fn print_help() {
    println!(
        "\
Feather Browser v{APP_VERSION} ({os}-{arch}) — Low-RAM Browser Host for AI Agent Automations

Usage:
  feather [OPTIONS] [URL ...]

Options:
  --engine <feather|chromium>    Engine backend: native pure-Rust 'feather' or 'chromium' (default: chromium)
  --headless                     Run headless for agent swarms & servers
  --remote-debugging-port <PORT> Expose Chrome DevTools Protocol on 127.0.0.1:<PORT> (default: 9222, 0 = auto)
  --remote-allow-origins <LIST>  Comma-separated allowed Origin values for CDP WebSockets (feather engine)
  --control-port <PORT>          Enable loopback HTTP tab-control API (/state, /open, /unload_others, /memory, /quit)
  --browser-bin <PATH>           Path to Chromium/Chrome binary (or set FEATHER_BROWSER_BIN)
  --worker-exe <PATH>            Path to feather-viewer worker binary (or set FEATHER_VIEWER_BIN)
  --data-dir <PATH>              Profile directory (or set FEATHER_DATA_DIR; defaults to isolated temp profile)
  --memory-budget-mb <MB>        Auto-close idle background tabs above budget (default: 1200, 0 = off)
  --discard-after-secs <SECS>    Auto-close idle background tabs after SECS (default: 600, 0 = off)
  --renderer-limit <N>           Cap Chromium renderer processes (default: 6)
  --no-blocker                   Disable built-in 4,805-domain ad/tracker blocker
  --no-sandbox                   Pass --no-sandbox to Chromium (for Docker / Linux CI containers)
  --extra-blocklist <FILE>       Append custom ad/tracker domains (one per line or hosts format)
  --close-after-ms <MS>          Exit cleanly after MS milliseconds (useful for CI/smoke tests)
  -V, --version                  Print version and platform
  -h, --help                     Print this help message

Quickstart:
  feather --engine feather --headless --remote-debugging-port 9222
  feather --headless --remote-debugging-port 9222
  const browser = await chromium.connectOverCDP('http://127.0.0.1:9222');
",
        os = std::env::consts::OS,
        arch = std::env::consts::ARCH
    );
}

fn parse_blocklist_domains(raw: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for line in raw.lines() {
        let trimmed = line.split('#').next().unwrap_or("").trim();
        if trimmed.is_empty() {
            continue;
        }
        let mut parts = trimmed.split_whitespace();
        let candidate = match (parts.next(), parts.next()) {
            (Some(ip), Some(host))
                if ip == "0.0.0.0" || ip == "127.0.0.1" || ip == "::" || ip == "::1" =>
            {
                host
            }
            (Some(host), _) => host,
            _ => continue,
        };
        let host = candidate.trim().trim_end_matches('.').to_ascii_lowercase();
        if host.is_empty()
            || host == "localhost"
            || !host.contains('.')
            || host
                .bytes()
                .any(|b| !(b.is_ascii_alphanumeric() || b == b'-' || b == b'.'))
        {
            continue;
        }
        out.insert(host);
    }
    out
}

#[cfg(test)]
fn is_blocked_host(host: &str, domains: &BTreeSet<String>) -> bool {
    let lower = host.trim().trim_end_matches('.').to_ascii_lowercase();
    if domains.contains(&lower) {
        return true;
    }
    let mut rest = lower.as_str();
    while let Some(dot) = rest.find('.') {
        rest = &rest[dot + 1..];
        if domains.contains(rest) {
            return true;
        }
    }
    false
}

/// Generates a compact O(1)-lookup PAC script directing blocked ad/tracker
/// domains (and their subdomains) to Feather's instant-reject loopback sink
/// while allowing every legitimate website to connect `"DIRECT"`.
fn build_pac_script(domains: &BTreeSet<String>, sink_port: u16) -> String {
    let mut js = String::with_capacity(domains.len() * 24 + 512);
    js.push_str("var B=Object.create(null);");
    for d in domains {
        js.push_str("B[\"");
        js.push_str(d);
        js.push_str("\"]=1;");
    }
    js.push_str(&format!(
        "function FindProxyForURL(u,h){{\
         h=h.toLowerCase();\
         if(B[h])return\"PROXY 127.0.0.1:{sink_port}\";\
         var i=0;\
         while((i=h.indexOf('.',i))!==-1){{\
           i++;\
           if(B[h.slice(i)])return\"PROXY 127.0.0.1:{sink_port}\";\
         }}\
         return\"DIRECT\";\
        }}"
    ));
    js
}

fn find_free_port() -> Result<u16, String> {
    let listener =
        TcpListener::bind("127.0.0.1:0").map_err(|e| format!("failed to allocate port: {e}"))?;
    let port = listener
        .local_addr()
        .map_err(|e| format!("failed to query port: {e}"))?
        .port();
    Ok(port)
}

/// Starts Feather's zero-overhead loopback PAC server & instant-403 blackhole
/// sink for blocked ad/tracker hosts. Returns the PAC URL for Chromium.
fn start_blocker_servers(
    domains: &BTreeSet<String>,
    stop: Arc<AtomicBool>,
) -> Result<String, String> {
    let sink_listener = TcpListener::bind("127.0.0.1:0")
        .map_err(|e| format!("failed to bind blocker sink: {e}"))?;
    sink_listener
        .set_nonblocking(true)
        .map_err(|e| format!("failed to configure sink socket: {e}"))?;
    let sink_port = sink_listener
        .local_addr()
        .map_err(|e| format!("failed to query sink addr: {e}"))?
        .port();

    let pac_listener =
        TcpListener::bind("127.0.0.1:0").map_err(|e| format!("failed to bind PAC server: {e}"))?;
    pac_listener
        .set_nonblocking(true)
        .map_err(|e| format!("failed to configure PAC socket: {e}"))?;
    let pac_port = pac_listener
        .local_addr()
        .map_err(|e| format!("failed to query PAC addr: {e}"))?
        .port();

    let pac_body = Arc::new(build_pac_script(domains, sink_port));
    let stop_sink = Arc::clone(&stop);
    thread::spawn(move || {
        while !stop_sink.load(Ordering::Acquire) {
            match sink_listener.accept() {
                Ok((mut stream, _)) => {
                    let _ = stream.set_read_timeout(Some(Duration::from_millis(50)));
                    let mut line = String::new();
                    let _ = BufReader::new(&stream).read_line(&mut line);
                    let _ = stream.write_all(
                        b"HTTP/1.1 403 Forbidden\r\nConnection: close\r\nContent-Length: 0\r\n\r\n",
                    );
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(15));
                }
                Err(_) => break,
            }
        }
    });

    thread::spawn(move || {
        while !stop.load(Ordering::Acquire) {
            match pac_listener.accept() {
                Ok((mut stream, _)) => {
                    let _ = stream.set_read_timeout(Some(Duration::from_millis(200)));
                    let mut line = String::new();
                    let _ = BufReader::new(&stream).read_line(&mut line);
                    let header = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/x-ns-proxy-autoconfig\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        pac_body.len()
                    );
                    let _ = stream.write_all(header.as_bytes());
                    let _ = stream.write_all(pac_body.as_bytes());
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(15));
                }
                Err(_) => break,
            }
        }
    });

    Ok(format!("http://127.0.0.1:{pac_port}/feather.pac"))
}

fn find_in_path(name: &str) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

fn find_playwright_chromium() -> Option<PathBuf> {
    let home = std::env::var_os("HOME").map(PathBuf::from)?;
    let cache_roots = [
        home.join(".cache").join("ms-playwright"),
        home.join("Library").join("Caches").join("ms-playwright"),
    ];
    for root in cache_roots {
        let Ok(entries) = std::fs::read_dir(root) else {
            continue;
        };
        let mut dirs: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with("chromium"))
            })
            .collect();
        dirs.sort();
        dirs.reverse();
        for dir in dirs {
            let candidates = [
                dir.join("chrome-linux").join("chrome"),
                dir.join("chrome-linux64").join("chrome"),
                dir.join("chrome-mac")
                    .join("Chromium.app")
                    .join("Contents")
                    .join("MacOS")
                    .join("Chromium"),
                dir.join("chrome-mac-arm64")
                    .join("Google Chrome for Testing.app")
                    .join("Contents")
                    .join("MacOS")
                    .join("Google Chrome for Testing"),
            ];
            for c in candidates {
                if c.is_file() {
                    return Some(c);
                }
            }
        }
    }
    None
}

fn discover_browser_binary(explicit: Option<&Path>) -> Result<PathBuf, String> {
    if let Some(path) = explicit {
        if path.is_file() {
            return Ok(path.to_path_buf());
        }
        return Err(format!(
            "specified --browser-bin not found: {}",
            path.display()
        ));
    }
    if let Ok(env_bin) = std::env::var("FEATHER_BROWSER_BIN")
        && !env_bin.trim().is_empty()
    {
        let p = PathBuf::from(env_bin.trim());
        if p.is_file() {
            return Ok(p);
        }
    }

    let mac_candidates = [
        "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
        "/Applications/Chromium.app/Contents/MacOS/Chromium",
        "/Applications/Brave Browser.app/Contents/MacOS/Brave Browser",
        "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
    ];
    for path in mac_candidates {
        let p = Path::new(path);
        if p.is_file() {
            return Ok(p.to_path_buf());
        }
    }

    let path_names = [
        "chromium",
        "chromium-browser",
        "google-chrome",
        "google-chrome-stable",
        "brave-browser",
        "microsoft-edge",
    ];
    for name in path_names {
        if let Some(found) = find_in_path(name) {
            return Ok(found);
        }
    }

    if let Some(pw) = find_playwright_chromium() {
        return Ok(pw);
    }

    Err(
        "no Chromium/Chrome binary found. Install Chromium/Chrome (or Playwright Chromium) \
         or pass --browser-bin /path/to/chromium"
            .to_owned(),
    )
}

fn build_chromium_args(
    opts: &CliOptions,
    cdp_port: u16,
    user_data_dir: &Path,
    pac_url: Option<&str>,
) -> Vec<String> {
    let mut args = vec![
        format!("--user-data-dir={}", user_data_dir.display()),
        format!("--remote-debugging-port={cdp_port}"),
        "--remote-debugging-address=127.0.0.1".to_owned(),
        "--js-flags=--optimize-for-size".to_owned(),
        format!("--renderer-process-limit={}", opts.renderer_limit.max(1)),
        "--disable-features=BackForwardCache,SpareRendererForSitePerProcess,Prerender2,OptimizationHints,MediaRouter,Translate,InterestFeedContentSuggestions".to_owned(),
        "--disable-background-networking".to_owned(),
        "--disable-sync".to_owned(),
        "--disable-default-apps".to_owned(),
        "--disable-component-update".to_owned(),
        "--disable-domain-reliability".to_owned(),
        "--disable-breakpad".to_owned(),
        "--no-first-run".to_owned(),
        "--no-default-browser-check".to_owned(),
        "--metrics-recording-only".to_owned(),
        "--password-store=basic".to_owned(),
        "--use-mock-keychain".to_owned(),
    ];
    if opts.headless {
        args.push("--headless=new".to_owned());
        args.push("--disable-gpu".to_owned());
        args.push("--hide-scrollbars".to_owned());
    }
    if opts.no_sandbox {
        args.push("--no-sandbox".to_owned());
        args.push("--disable-dev-shm-usage".to_owned());
    }
    if let Some(pac) = pac_url {
        args.push(format!("--proxy-pac-url={pac}"));
    }
    if opts.urls.is_empty() {
        args.push("about:blank".to_owned());
    } else {
        args.extend(opts.urls.iter().cloned());
    }
    args
}

fn cdp_http_request(cdp_port: u16, method: &str, path: &str) -> Result<String, String> {
    let addr: SocketAddr = ([127, 0, 0, 1], cdp_port).into();
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(2))
        .map_err(|e| format!("CDP HTTP connect failed: {e}"))?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
    let req = format!(
        "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{cdp_port}\r\nConnection: close\r\n\r\n"
    );
    stream
        .write_all(req.as_bytes())
        .map_err(|e| format!("CDP HTTP write failed: {e}"))?;

    // Read headers line-by-line and honor Content-Length so keep-alive responses
    // from Chromium's CDP HTTP server return in <1ms instead of blocking for EOF.
    let mut reader = BufReader::new(stream);
    let mut content_length: Option<usize> = None;
    let mut saw_status = false;
    loop {
        let mut line = String::new();
        let n = reader
            .read_line(&mut line)
            .map_err(|e| format!("CDP HTTP header read failed: {e}"))?;
        if n == 0 {
            break;
        }
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if !saw_status {
            saw_status = true;
            continue;
        }
        if trimmed.is_empty() {
            break;
        }
        if let Some((k, v)) = trimmed.split_once(':')
            && k.trim().eq_ignore_ascii_case("content-length")
            && let Ok(len) = v.trim().parse::<usize>()
        {
            content_length = Some(len);
        }
    }

    if let Some(len) = content_length {
        let mut body = vec![0u8; len];
        reader
            .read_exact(&mut body)
            .map_err(|e| format!("CDP HTTP body read failed: {e}"))?;
        return Ok(String::from_utf8_lossy(&body).into_owned());
    }

    let mut body = Vec::new();
    let _ = reader.read_to_end(&mut body);
    Ok(String::from_utf8_lossy(&body).into_owned())
}

fn wait_for_cdp_ready(cdp_port: u16, timeout: Duration) -> Result<Value, String> {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if let Ok(body) = cdp_http_request(cdp_port, "GET", "/json/version")
            && let Ok(val) = serde_json::from_str::<Value>(&body)
            && val.get("webSocketDebuggerUrl").is_some()
        {
            return Ok(val);
        }
        thread::sleep(Duration::from_millis(120));
    }
    Err(format!(
        "Chromium CDP endpoint on 127.0.0.1:{cdp_port} did not become ready within {}s",
        timeout.as_secs()
    ))
}

#[derive(Debug, Clone, Default)]
struct TreeMemory {
    rss_kb: u64,
    procs: usize,
}

#[cfg(any(not(target_os = "linux"), test))]
fn parse_ps_tree_memory_kb(ps_output: &str, root_pid: u32) -> TreeMemory {
    let mut children: HashMap<u32, Vec<u32>> = HashMap::new();
    let mut rss_by_pid: HashMap<u32, u64> = HashMap::new();
    for line in ps_output.lines() {
        let mut parts = line.split_whitespace();
        let (Some(pid_s), Some(ppid_s), Some(rss_s)) = (parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        if let (Ok(pid), Ok(ppid), Ok(rss)) = (
            pid_s.parse::<u32>(),
            ppid_s.parse::<u32>(),
            rss_s.parse::<u64>(),
        ) {
            rss_by_pid.insert(pid, rss);
            children.entry(ppid).or_default().push(pid);
        }
    }
    let mut visited = HashSet::new();
    let mut stack = vec![root_pid];
    let mut total_kb = 0u64;
    while let Some(pid) = stack.pop() {
        if !visited.insert(pid) {
            continue;
        }
        if let Some(&kb) = rss_by_pid.get(&pid) {
            total_kb = total_kb.saturating_add(kb);
        }
        if let Some(kids) = children.get(&pid) {
            stack.extend(kids.iter().copied());
        }
    }
    TreeMemory {
        rss_kb: total_kb,
        procs: visited
            .iter()
            .filter(|p| rss_by_pid.contains_key(p))
            .count(),
    }
}

#[cfg(target_os = "linux")]
fn sample_tree_memory(root_pid: u32) -> TreeMemory {
    let mut children: HashMap<u32, Vec<u32>> = HashMap::new();
    let mut alive = HashSet::new();
    if let Ok(entries) = std::fs::read_dir("/proc") {
        for entry in entries.flatten() {
            let Some(pid) = entry
                .file_name()
                .to_str()
                .and_then(|s| s.parse::<u32>().ok())
            else {
                continue;
            };
            let stat_path = entry.path().join("stat");
            let Ok(stat) = std::fs::read_to_string(stat_path) else {
                continue;
            };
            // Fields after the last ')' are: state ppid ...
            let Some(rparen) = stat.rfind(')') else {
                continue;
            };
            let mut rest = stat[rparen + 1..].split_whitespace();
            let _state = rest.next();
            if let Some(ppid) = rest.next().and_then(|s| s.parse::<u32>().ok()) {
                alive.insert(pid);
                children.entry(ppid).or_default().push(pid);
            }
        }
    }

    let mut visited = HashSet::new();
    let mut stack = vec![root_pid];
    let mut total_kb = 0u64;
    let mut count = 0usize;
    while let Some(pid) = stack.pop() {
        if !visited.insert(pid) || !alive.contains(&pid) {
            continue;
        }
        count += 1;
        total_kb = total_kb.saturating_add(read_linux_pid_private_kb(pid));
        if let Some(kids) = children.get(&pid) {
            stack.extend(kids.iter().copied());
        }
    }
    TreeMemory {
        rss_kb: total_kb,
        procs: count,
    }
}

#[cfg(target_os = "linux")]
fn read_linux_pid_private_kb(pid: u32) -> u64 {
    if let Ok(smaps) = std::fs::read_to_string(format!("/proc/{pid}/smaps_rollup")) {
        let mut priv_clean = 0u64;
        let mut priv_dirty = 0u64;
        let mut rss = 0u64;
        for line in smaps.lines() {
            let mut parts = line.split_whitespace();
            let (Some(key), Some(val_s)) = (parts.next(), parts.next()) else {
                continue;
            };
            let Ok(val) = val_s.parse::<u64>() else {
                continue;
            };
            match key {
                "Private_Clean:" => priv_clean = val,
                "Private_Dirty:" => priv_dirty = val,
                "Rss:" => rss = val,
                _ => {}
            }
        }
        let priv_total = priv_clean.saturating_add(priv_dirty);
        if priv_total > 0 {
            return priv_total;
        }
        if rss > 0 {
            return rss;
        }
    }
    if let Ok(status) = std::fs::read_to_string(format!("/proc/{pid}/status")) {
        for line in status.lines() {
            if let Some(rest) = line.strip_prefix("VmRSS:")
                && let Some(val) = rest
                    .split_whitespace()
                    .next()
                    .and_then(|s| s.parse::<u64>().ok())
            {
                return val;
            }
        }
    }
    0
}

#[cfg(not(target_os = "linux"))]
fn sample_tree_memory(root_pid: u32) -> TreeMemory {
    let Ok(out) = Command::new("ps")
        .args(["-axo", "pid=,ppid=,rss="])
        .output()
    else {
        return TreeMemory::default();
    };
    let text = String::from_utf8_lossy(&out.stdout);
    parse_ps_tree_memory_kb(&text, root_pid)
}

fn list_page_targets(cdp_port: u16) -> Vec<Value> {
    let Ok(body) = cdp_http_request(cdp_port, "GET", "/json/list") else {
        return Vec::new();
    };
    let Ok(Value::Array(arr)) = serde_json::from_str::<Value>(&body) else {
        return Vec::new();
    };
    arr.into_iter()
        .filter(|t| t.get("type").and_then(Value::as_str) == Some("page"))
        .collect()
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(h1), Some(h2)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2]))
        {
            out.push((h1 << 4) | h2);
            i += 3;
            continue;
        }
        out.push(if bytes[i] == b'+' { b' ' } else { bytes[i] });
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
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

fn handle_control_request(
    req_line: &str,
    cdp_port: u16,
    root_pid: u32,
    stop: &Arc<AtomicBool>,
) -> Value {
    let target = req_line.split_whitespace().nth(1).unwrap_or("/");
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    match path {
        "/state" => {
            let pages = list_page_targets(cdp_port);
            let mem = sample_tree_memory(root_pid);
            json!({
                "ok": true,
                "version": APP_VERSION,
                "os": std::env::consts::OS,
                "cdp_port": cdp_port,
                "tabs": pages.len(),
                "private_ws_mb": (mem.rss_kb as f64 / 1024.0 * 10.0).round() / 10.0,
                "procs": mem.procs,
                "targets": pages.iter().map(|p| json!({
                    "id": p.get("id").and_then(Value::as_str).unwrap_or(""),
                    "title": p.get("title").and_then(Value::as_str).unwrap_or(""),
                    "url": p.get("url").and_then(Value::as_str).unwrap_or(""),
                })).collect::<Vec<_>>(),
            })
        }
        "/memory" => {
            let mem = sample_tree_memory(root_pid);
            json!({
                "ok": true,
                "private_ws_mb": (mem.rss_kb as f64 / 1024.0 * 10.0).round() / 10.0,
                "procs": mem.procs,
            })
        }
        "/open" => {
            let url = query_param(query, "url").unwrap_or_else(|| "about:blank".to_owned());
            let encoded = url.replace(' ', "%20");
            match cdp_http_request(cdp_port, "PUT", &format!("/json/new?{encoded}")) {
                Ok(body) => {
                    let target_id = serde_json::from_str::<Value>(&body)
                        .ok()
                        .and_then(|v| v.get("id").and_then(Value::as_str).map(str::to_owned))
                        .unwrap_or_default();
                    json!({ "ok": true, "targetId": target_id, "url": url })
                }
                Err(err) => json!({ "ok": false, "error": err }),
            }
        }
        "/select" => {
            let idx = query_param(query, "index")
                .and_then(|s| s.parse::<usize>().ok())
                .unwrap_or(0);
            let pages = list_page_targets(cdp_port);
            if let Some(id) = pages
                .get(idx)
                .and_then(|p| p.get("id"))
                .and_then(Value::as_str)
            {
                let _ = cdp_http_request(cdp_port, "GET", &format!("/json/activate/{id}"));
                json!({ "ok": true, "selected": idx, "targetId": id })
            } else {
                json!({ "ok": false, "error": "tab index out of range" })
            }
        }
        "/close" => {
            let idx = query_param(query, "index")
                .and_then(|s| s.parse::<usize>().ok())
                .unwrap_or(0);
            let pages = list_page_targets(cdp_port);
            if let Some(id) = pages
                .get(idx)
                .and_then(|p| p.get("id"))
                .and_then(Value::as_str)
            {
                let _ = cdp_http_request(cdp_port, "GET", &format!("/json/close/{id}"));
                json!({ "ok": true, "closed": idx, "targetId": id })
            } else {
                json!({ "ok": false, "error": "tab index out of range" })
            }
        }
        "/unload_others" => {
            let pages = list_page_targets(cdp_port);
            let mut closed = 0usize;
            for page in pages.iter().skip(1) {
                if let Some(id) = page.get("id").and_then(Value::as_str) {
                    let _ = cdp_http_request(cdp_port, "GET", &format!("/json/close/{id}"));
                    closed += 1;
                }
            }
            json!({ "ok": true, "closed_background_tabs": closed })
        }
        "/quit" => {
            stop.store(true, Ordering::Release);
            json!({ "ok": true })
        }
        _ => json!({ "ok": false, "error": format!("unknown route '{path}'") }),
    }
}

fn start_control_server(
    control_port: u16,
    cdp_port: u16,
    root_pid: u32,
    stop: Arc<AtomicBool>,
) -> Result<(), String> {
    let listener = TcpListener::bind(("127.0.0.1", control_port))
        .map_err(|e| format!("failed to bind --control-port {control_port}: {e}"))?;
    listener
        .set_nonblocking(true)
        .map_err(|e| format!("failed to configure control socket: {e}"))?;
    thread::spawn(move || {
        while !stop.load(Ordering::Acquire) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                    let mut line = String::new();
                    let mut reader = BufReader::new(&stream);
                    let _ = reader.read_line(&mut line);
                    let body = handle_control_request(&line, cdp_port, root_pid, &stop).to_string();
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = stream.write_all(resp.as_bytes());
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(20));
                }
                Err(_) => break,
            }
        }
    });
    Ok(())
}

struct ChildGuard {
    child: Child,
    cleanup_dir: Option<PathBuf>,
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        if let Some(dir) = &self.cleanup_dir {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}

const FEATHER_VIEWER_RELATIVE_CANDIDATES: [&str; 4] = [
    "engine/target/viewer/release/feather-viewer",
    "engine/target/release/feather-viewer",
    "engine/target/viewer/debug/feather-viewer",
    "engine/target/debug/feather-viewer",
];

fn discover_feather_viewer_from(
    explicit: Option<&Path>,
    env_override: Option<&Path>,
    current_exe: Option<&Path>,
    search_roots: &[PathBuf],
) -> Result<Option<PathBuf>, String> {
    if let Some(path) = explicit {
        if path.is_file() {
            return Ok(Some(path.to_path_buf()));
        }
        return Err(format!(
            "specified --worker-exe not found: {}",
            path.display()
        ));
    }
    if let Some(path) = env_override
        && path.is_file()
    {
        return Ok(Some(path.to_path_buf()));
    }
    if let Some(sibling) = current_exe
        .and_then(Path::parent)
        .map(|dir| dir.join("feather-viewer"))
        && sibling.is_file()
    {
        return Ok(Some(sibling));
    }
    for root in search_roots {
        for rel in FEATHER_VIEWER_RELATIVE_CANDIDATES {
            let candidate = root.join(rel);
            if candidate.is_file() {
                return Ok(Some(candidate));
            }
        }
    }
    Ok(None)
}

fn discover_feather_viewer(explicit: Option<&Path>) -> Result<Option<PathBuf>, String> {
    let current_exe = std::env::current_exe().ok();
    let env_override = std::env::var_os("FEATHER_VIEWER_BIN")
        .or_else(|| std::env::var_os("FEATHER_WORKER_EXE"))
        .filter(|val| !val.is_empty())
        .map(PathBuf::from);
    let mut roots = Vec::new();
    if let Ok(cwd) = std::env::current_dir() {
        roots.push(cwd);
    }
    if let Some(exe) = current_exe.as_deref() {
        let mut dir = exe.parent();
        for _ in 0..6 {
            let Some(parent) = dir else {
                break;
            };
            if !roots.iter().any(|existing| existing == parent) {
                roots.push(parent.to_path_buf());
            }
            dir = parent.parent();
        }
    }
    discover_feather_viewer_from(
        explicit,
        env_override.as_deref(),
        current_exe.as_deref(),
        &roots,
    )
}

fn resolve_profile_dir(explicit: Option<&Path>, prefix: &str) -> (PathBuf, bool) {
    if let Some(dir) = explicit {
        (dir.to_path_buf(), false)
    } else if let Ok(env_dir) = std::env::var("FEATHER_DATA_DIR")
        && !env_dir.trim().is_empty()
    {
        (PathBuf::from(env_dir.trim()), false)
    } else {
        let tmp = std::env::temp_dir().join(format!("{prefix}-{}", std::process::id()));
        (tmp, true)
    }
}

fn build_feather_blocklist(opts: &CliOptions) -> Result<Option<Arc<DomainBlocklist>>, String> {
    if !opts.block_trackers {
        return Ok(None);
    }
    let mut list = DomainBlocklist::parse(BUILTIN_BLOCKLIST);
    if let Some(extra_path) = &opts.extra_blocklist {
        let extra_text = std::fs::read_to_string(extra_path).map_err(|e| {
            format!(
                "failed to read --extra-blocklist {}: {e}",
                extra_path.display()
            )
        })?;
        list.extend_from_str(&extra_text);
    }
    Ok(Some(Arc::new(list)))
}

struct TempDirGuard(Option<PathBuf>);

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        if let Some(dir) = &self.0 {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}

fn run_feather_engine(opts: CliOptions) -> Result<(), String> {
    let _worker_bin = discover_feather_viewer(opts.worker_exe.as_deref())?;
    let (profile_dir, is_temp_profile) =
        resolve_profile_dir(opts.data_dir.as_deref(), "feather-engine");
    std::fs::create_dir_all(&profile_dir).map_err(|e| {
        format!(
            "failed to create profile dir {}: {e}",
            profile_dir.display()
        )
    })?;
    let _temp_guard = TempDirGuard(is_temp_profile.then_some(profile_dir.clone()));

    let blocklist = build_feather_blocklist(&opts)?;
    let initial_url = opts.urls.first().map(String::as_str);
    let cdp_options = CdpViewerOptions {
        server: CdpServerConfig {
            port: opts.remote_debugging_port,
            allowed_origins: opts.remote_allow_origins.clone(),
            ..CdpServerConfig::default()
        },
        profile_dir: Some(profile_dir),
        blocklist,
    };

    let handle = start_cdp_server_with_options(cdp_options, initial_url)?;
    let cdp_port = handle.port();

    for extra_url in opts.urls.iter().skip(1) {
        let encoded = extra_url.replace(' ', "%20");
        let _ = cdp_http_request(cdp_port, "PUT", &format!("/json/new?{encoded}"));
    }

    println!("DevTools listening on {}", handle.ws_browser_url());
    println!("HTTP discovery at {}/json/version", handle.http_url());
    let _ = std::io::stdout().flush();

    let stop = Arc::new(AtomicBool::new(false));
    if let Some(ctrl_port) = opts.control_port {
        start_control_server(ctrl_port, cdp_port, std::process::id(), Arc::clone(&stop))?;
        println!("Control API at http://127.0.0.1:{ctrl_port}/state");
        let _ = std::io::stdout().flush();
    }

    let start_time = Instant::now();
    while !stop.load(Ordering::Acquire) && !handle.is_closed() {
        if let Some(ms) = opts.close_after_ms
            && start_time.elapsed() >= Duration::from_millis(ms)
        {
            break;
        }
        thread::sleep(Duration::from_millis(50));
    }

    stop.store(true, Ordering::Release);
    handle.shutdown();
    Ok(())
}

fn run(opts: CliOptions) -> Result<(), String> {
    if opts.show_version {
        println!(
            "feather {APP_VERSION} ({}-{}, AI Agent CDP Host)",
            std::env::consts::OS,
            std::env::consts::ARCH
        );
        return Ok(());
    }
    if opts.show_help {
        print_help();
        return Ok(());
    }

    if opts.engine == EngineKind::Feather {
        return run_feather_engine(opts);
    }

    let browser_bin = discover_browser_binary(opts.browser_bin.as_deref())?;
    let cdp_port = if opts.remote_debugging_port == 0 {
        find_free_port()?
    } else {
        opts.remote_debugging_port
    };

    let (profile_dir, is_temp_profile) =
        resolve_profile_dir(opts.data_dir.as_deref(), "feather-agent");
    std::fs::create_dir_all(&profile_dir).map_err(|e| {
        format!(
            "failed to create profile dir {}: {e}",
            profile_dir.display()
        )
    })?;

    let stop = Arc::new(AtomicBool::new(false));
    let pac_url = if opts.block_trackers {
        let mut domains = parse_blocklist_domains(BUILTIN_BLOCKLIST);
        if let Some(extra_path) = &opts.extra_blocklist
            && let Ok(extra_text) = std::fs::read_to_string(extra_path)
        {
            domains.extend(parse_blocklist_domains(&extra_text));
        }
        Some(start_blocker_servers(&domains, Arc::clone(&stop))?)
    } else {
        None
    };

    let args = build_chromium_args(&opts, cdp_port, &profile_dir, pac_url.as_deref());
    let child = Command::new(&browser_bin)
        .args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("failed to launch {}: {e}", browser_bin.display()))?;

    let root_pid = child.id();
    let mut guard = ChildGuard {
        child,
        cleanup_dir: is_temp_profile.then_some(profile_dir),
    };

    let version_info = wait_for_cdp_ready(cdp_port, Duration::from_secs(20))?;
    let ws_url = version_info
        .get("webSocketDebuggerUrl")
        .and_then(Value::as_str)
        .unwrap_or("");
    println!("DevTools listening on {ws_url}");
    println!("HTTP discovery at http://127.0.0.1:{cdp_port}/json/version");
    let _ = std::io::stdout().flush();

    if let Some(ctrl_port) = opts.control_port {
        start_control_server(ctrl_port, cdp_port, root_pid, Arc::clone(&stop))?;
        println!("Control API at http://127.0.0.1:{ctrl_port}/state");
        let _ = std::io::stdout().flush();
    }

    let start_time = Instant::now();
    let mut last_budget_check = Instant::now();
    let mut tab_first_seen: HashMap<String, Instant> = HashMap::new();

    loop {
        if stop.load(Ordering::Acquire) {
            break;
        }
        if let Some(ms) = opts.close_after_ms
            && start_time.elapsed() >= Duration::from_millis(ms)
        {
            break;
        }
        if let Ok(Some(_status)) = guard.child.try_wait() {
            break;
        }

        // Periodic memory budget & idle background tab enforcement for long-running AI agent fleets.
        if last_budget_check.elapsed() >= Duration::from_secs(5) {
            last_budget_check = Instant::now();
            let pages = list_page_targets(cdp_port);
            let now = Instant::now();
            let active_ids: HashSet<String> = pages
                .iter()
                .filter_map(|p| p.get("id").and_then(Value::as_str).map(str::to_owned))
                .collect();
            tab_first_seen.retain(|id, _| active_ids.contains(id));
            for id in &active_ids {
                tab_first_seen.entry(id.clone()).or_insert(now);
            }

            if pages.len() > 1 {
                let over_budget = opts.memory_budget_mb > 0
                    && sample_tree_memory(root_pid).rss_kb / 1024 > opts.memory_budget_mb;
                if over_budget {
                    if let Some(oldest_bg) = pages
                        .iter()
                        .skip(1)
                        .filter_map(|p| p.get("id").and_then(Value::as_str))
                        .min_by_key(|id| tab_first_seen.get(*id).copied().unwrap_or(now))
                    {
                        let _ =
                            cdp_http_request(cdp_port, "GET", &format!("/json/close/{oldest_bg}"));
                    }
                } else if opts.discard_after_secs > 0 {
                    let cutoff = Duration::from_secs(opts.discard_after_secs);
                    for page in pages.iter().skip(1) {
                        if let Some(id) = page.get("id").and_then(Value::as_str)
                            && tab_first_seen
                                .get(id)
                                .is_some_and(|t| now.duration_since(*t) >= cutoff)
                        {
                            let _ = cdp_http_request(cdp_port, "GET", &format!("/json/close/{id}"));
                        }
                    }
                }
            }
        }

        thread::sleep(Duration::from_millis(100));
    }

    stop.store(true, Ordering::Release);
    Ok(())
}

pub(crate) fn main() -> ExitCode {
    let opts = match parse_cli(std::env::args().skip(1)) {
        Ok(opts) => opts,
        Err(err) => {
            eprintln!("feather: {err}");
            return ExitCode::from(2);
        }
    };
    match run(opts) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("feather: {err}");
            ExitCode::from(1)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cli_parses_agent_flags_and_urls() {
        let opts = parse_cli([
            "--headless",
            "--remote-debugging-port",
            "0",
            "--control-port=19333",
            "--memory-budget-mb",
            "512",
            "--discard-after-secs=120",
            "--renderer-limit",
            "4",
            "--no-blocker",
            "--close-after-ms=250",
            "https://example.com",
        ])
        .expect("parse valid CLI");

        assert!(opts.headless);
        assert_eq!(opts.remote_debugging_port, 0);
        assert_eq!(opts.control_port, Some(19333));
        assert_eq!(opts.memory_budget_mb, 512);
        assert_eq!(opts.discard_after_secs, 120);
        assert_eq!(opts.renderer_limit, 4);
        assert!(!opts.block_trackers);
        assert_eq!(opts.close_after_ms, Some(250));
        assert_eq!(opts.urls, vec!["https://example.com"]);
        assert!(parse_cli(["--unknown-flag"]).is_err());
    }

    #[test]
    fn builtin_blocklist_loads_thousands_of_domains_and_matches_subdomains() {
        let domains = parse_blocklist_domains(BUILTIN_BLOCKLIST);
        assert!(
            domains.len() > 4000,
            "expected >4000 curated domains, got {}",
            domains.len()
        );
        assert!(is_blocked_host("doubleclick.net", &domains));
        assert!(is_blocked_host("ad.doubleclick.net", &domains));
        assert!(!is_blocked_host("github.com", &domains));
        assert!(!is_blocked_host("python.org", &domains));
    }

    #[test]
    fn pac_script_embeds_blocklist_and_routes_to_sink_port() {
        let sample = parse_blocklist_domains("0.0.0.0 ads.example.com\ntracker.test # comment\n");
        let pac = build_pac_script(&sample, 45678);
        assert!(pac.contains("B[\"ads.example.com\"]=1;"));
        assert!(pac.contains("B[\"tracker.test\"]=1;"));
        assert!(pac.contains("PROXY 127.0.0.1:45678"));
        assert!(pac.contains("return\"DIRECT\""));
    }

    #[test]
    fn chromium_args_apply_memory_tuning_and_headless_mode() {
        let opts =
            parse_cli(["--headless", "--no-sandbox", "--renderer-limit", "4"]).expect("opts");
        let args = build_chromium_args(
            &opts,
            9222,
            Path::new("/tmp/feather-test"),
            Some("http://127.0.0.1:18080/feather.pac"),
        );
        assert!(args.iter().any(|a| a == "--headless=new"));
        assert!(args.iter().any(|a| a == "--no-sandbox"));
        assert!(args.iter().any(|a| a == "--js-flags=--optimize-for-size"));
        assert!(args.iter().any(|a| a == "--renderer-process-limit=4"));
        assert!(args.iter().any(|a| a.contains("BackForwardCache")));
        assert!(
            args.iter()
                .any(|a| a == "--proxy-pac-url=http://127.0.0.1:18080/feather.pac")
        );
        assert!(args.iter().any(|a| a == "about:blank"));
    }

    #[test]
    fn ps_tree_memory_sums_only_target_process_tree() {
        let sample = "\
  100    1  50000
  101  100  30000
  102  101  20000
  200    1 999999
";
        let mem = parse_ps_tree_memory_kb(sample, 100);
        assert_eq!(mem.procs, 3);
        assert_eq!(mem.rss_kb, 100_000);
    }

    #[test]
    fn percent_decode_and_query_param_handle_urls() {
        assert_eq!(
            query_param("url=https%3A%2F%2Fexample.com%2Fa%20b&foo=1", "url").as_deref(),
            Some("https://example.com/a b")
        );
        assert_eq!(query_param("index=3", "index").as_deref(), Some("3"));
        assert_eq!(query_param("index=3", "missing"), None);
    }

    #[test]
    fn cli_parses_feather_engine_flags_and_defaults_to_chromium() {
        let default_opts = parse_cli(["--headless"]).expect("default opts");
        assert_eq!(default_opts.engine, EngineKind::Chromium);
        assert!(default_opts.worker_exe.is_none());
        assert!(default_opts.remote_allow_origins.is_empty());

        let feather_opts = parse_cli([
            "--engine",
            "feather",
            "--headless",
            "--remote-debugging-port=0",
            "--worker-exe",
            "/opt/feather/feather-viewer",
            "--remote-allow-origins=http://localhost:3000,*",
            "https://example.com",
        ])
        .expect("feather opts");
        assert_eq!(feather_opts.engine, EngineKind::Feather);
        assert!(feather_opts.headless);
        assert_eq!(feather_opts.remote_debugging_port, 0);
        assert_eq!(
            feather_opts.worker_exe,
            Some(PathBuf::from("/opt/feather/feather-viewer"))
        );
        assert_eq!(
            feather_opts.remote_allow_origins,
            vec!["http://localhost:3000".to_owned(), "*".to_owned()]
        );
        assert_eq!(feather_opts.urls, vec!["https://example.com"]);

        let eq_opts = parse_cli(["--engine=chromium", "--worker-exe=/tmp/fv"]).expect("eq opts");
        assert_eq!(eq_opts.engine, EngineKind::Chromium);
        assert_eq!(eq_opts.worker_exe, Some(PathBuf::from("/tmp/fv")));

        assert!(parse_cli(["--engine=gecko"]).is_err());
        assert!(parse_cli(["--worker-exe="]).is_err());
    }

    #[test]
    fn discover_feather_viewer_checks_explicit_sibling_env_and_engine_targets() {
        let base = std::env::temp_dir().join(format!(
            "feather-viewer-discover-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&base);
        let sibling_dir = base.join("bin");
        let target_dir = base.join("engine/target/viewer/release");
        std::fs::create_dir_all(&sibling_dir).expect("mkdir bin");
        std::fs::create_dir_all(&target_dir).expect("mkdir target");

        let fake_exe = sibling_dir.join("feather");
        let sibling_viewer = sibling_dir.join("feather-viewer");
        let target_viewer = target_dir.join("feather-viewer");
        std::fs::write(&target_viewer, b"").expect("touch target viewer");

        // Falls back to engine/target/viewer/release/feather-viewer when no sibling/env exists.
        let found =
            discover_feather_viewer_from(None, None, Some(&fake_exe), std::slice::from_ref(&base))
                .expect("discover target");
        assert_eq!(found, Some(target_viewer.clone()));

        // Sibling next to current_exe takes priority over engine/target/*.
        std::fs::write(&sibling_viewer, b"").expect("touch sibling viewer");
        let found_sibling =
            discover_feather_viewer_from(None, None, Some(&fake_exe), std::slice::from_ref(&base))
                .expect("discover sibling");
        assert_eq!(found_sibling, Some(sibling_viewer.clone()));

        // FEATHER_VIEWER_BIN takes priority over sibling.
        let env_viewer = base.join("custom-viewer");
        std::fs::write(&env_viewer, b"").expect("touch env viewer");
        let found_env = discover_feather_viewer_from(
            None,
            Some(&env_viewer),
            Some(&fake_exe),
            std::slice::from_ref(&base),
        )
        .expect("discover env");
        assert_eq!(found_env, Some(env_viewer));

        // Explicit missing --worker-exe errors cleanly.
        let missing = base.join("does-not-exist");
        assert!(discover_feather_viewer_from(Some(&missing), None, Some(&fake_exe), &[]).is_err());

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn feather_engine_headless_cdp_serves_version_list_and_shuts_down_cleanly() {
        let blocklist = Arc::new(DomainBlocklist::parse(BUILTIN_BLOCKLIST));
        assert!(blocklist.len() > 4000);

        let handle = start_cdp_server_with_options(
            CdpViewerOptions {
                server: CdpServerConfig::with_port(0),
                profile_dir: None,
                blocklist: Some(blocklist),
            },
            Some("data:text/html;charset=utf-8,<!doctype html><title>Unix Feather</title><h1>OK</h1>"),
        )
        .expect("start feather headless CDP server");

        let port = handle.port();
        assert!(
            handle
                .ws_browser_url()
                .starts_with(&format!("ws://127.0.0.1:{port}/devtools/browser/"))
        );

        let ver_body = cdp_http_request(port, "GET", "/json/version").expect("GET /json/version");
        let ver_json: Value = serde_json::from_str(&ver_body).expect("parse /json/version JSON");
        assert_eq!(
            ver_json.get("webSocketDebuggerUrl").and_then(Value::as_str),
            Some(handle.ws_browser_url().as_str())
        );
        assert!(
            ver_json
                .get("Browser")
                .and_then(Value::as_str)
                .is_some_and(|b| b.contains("Feather"))
        );

        let targets = list_page_targets(port);
        assert_eq!(targets.len(), 1);
        assert_eq!(
            targets[0].get("title").and_then(Value::as_str),
            Some("Unix Feather")
        );

        handle.shutdown();
    }
}
