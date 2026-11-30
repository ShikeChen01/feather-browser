//! A web-platform-tests testharness.js runner over the real pipeline.
//!
//! Each test page is parsed with scripting on, its scripts fetched from
//! the WPT checkout (`http://web-platform.test:8000/<path>` maps to
//! `<root>/<path>`), and the event loop is run until testharness.js
//! reports completion. `/resources/testharnessreport.js` is replaced by a
//! reporter that keeps the results for the runner; the harness runs with
//! `explicit_timeout`, and the runner calls `timeout()` when the page has
//! no work left or its time is up.
//!
//! ```text
//! cargo run -p feather-runtime --release --example wpt -- [options] [path ...]
//!   path              folders or files under the root (default: dom)
//!   --root DIR        the WPT checkout (default: conformance/wpt-features)
//!   --threads N       worker threads (default 2, at most 4)
//!   --timeout MS      wall time per test file (default 6000; x3 for timeout=long)
//!   --status FILE     where to write the status file
//!                     (default: target/runtime/wpt/<name>.status.txt)
//!   --name NAME       the run's name (default: wpt)
//!   --compare FILE    list subtests whose status changed from FILE
//!   --verbose         print each failing subtest with its message
//! ```
//!
//! The status file has one line per subtest, `pass|fail|timeout|notrun
//! <file> :: <subtest>`, plus `error <file> :: (harness) <message>` when a
//! file's harness status is not OK and `crash <file>` if the runner
//! panicked on it.

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use feather_runtime::{Runtime, RuntimeOptions, ScriptLoader};

const ORIGIN: &str = "http://web-platform.test:8000";

const REPORT: &str = r#"
setup({ explicit_timeout: true, output: false });
add_completion_callback(function (tests, status) {
  var clean = function (s) { return String(s === undefined || s === null ? '' : s).replace(/[\t\n\r]+/g, ' ').slice(0, 300); };
  var lines = ['H\t' + status.status + '\t' + clean(status.message)];
  for (var i = 0; i < tests.length; i++) {
    lines.push('T\t' + tests[i].status + '\t' + clean(tests[i].name) + '\t' + clean(tests[i].message));
  }
  window.__wpt_result = lines.join('\n');
});
"#;

/// `/resources/testdriver-vendor.js`: testdriver.js's actions, clicks and
/// keys as trusted input through the runtime's `__featherAutomation`.
/// There is no layout here, so a pointer moved to an element is over that
/// element, and one moved to viewport coordinates is over the body.
const VENDOR: &str = r##"(function () {
  'use strict';
  const A = window.__featherAutomation;
  const internal = window.test_driver_internal;
  if (!A || !internal) return;
  internal.in_automation = true;
  const mods = { shift: false, ctrl: false, alt: false, meta: false };
  const bits = () => (mods.shift ? 1 : 0) | (mods.ctrl ? 2 : 0) | (mods.alt ? 4 : 0) | (mods.meta ? 8 : 0);
  const special = {
    '': ['Unidentified', '', 0, 0], '': ['Cancel', 'Abort', 3, 0], '': ['Help', 'Help', 6, 0],
    '': ['Backspace', 'Backspace', 8, 0], '': ['Tab', 'Tab', 9, 0], '': ['Clear', 'NumpadClear', 12, 3],
    '': ['Enter', 'Enter', 13, 0], '': ['Enter', 'NumpadEnter', 13, 3], '': ['Shift', 'ShiftLeft', 16, 1],
    '': ['Control', 'ControlLeft', 17, 1], '': ['Alt', 'AltLeft', 18, 1], '': ['Pause', 'Pause', 19, 0],
    '': ['Escape', 'Escape', 27, 0], '': [' ', 'Space', 32, 0], '': ['PageUp', 'PageUp', 33, 0],
    '': ['PageDown', 'PageDown', 34, 0], '': ['End', 'End', 35, 0], '': ['Home', 'Home', 36, 0],
    '': ['ArrowLeft', 'ArrowLeft', 37, 0], '': ['ArrowUp', 'ArrowUp', 38, 0], '': ['ArrowRight', 'ArrowRight', 39, 0],
    '': ['ArrowDown', 'ArrowDown', 40, 0], '': ['Insert', 'Insert', 45, 0], '': ['Delete', 'Delete', 46, 0],
    '': [';', 'Semicolon', 186, 0], '': ['=', 'Equal', 187, 0],
    '': ['0', 'Numpad0', 96, 3], '': ['1', 'Numpad1', 97, 3], '': ['2', 'Numpad2', 98, 3],
    '': ['3', 'Numpad3', 99, 3], '': ['4', 'Numpad4', 100, 3], '': ['5', 'Numpad5', 101, 3],
    '': ['6', 'Numpad6', 102, 3], '': ['7', 'Numpad7', 103, 3], '': ['8', 'Numpad8', 104, 3],
    '': ['9', 'Numpad9', 105, 3], '': ['*', 'NumpadMultiply', 106, 3], '': ['+', 'NumpadAdd', 107, 3],
    '': [',', 'NumpadComma', 108, 3], '': ['-', 'NumpadSubtract', 109, 3], '': ['.', 'NumpadDecimal', 110, 3],
    '': ['/', 'NumpadDivide', 111, 3],
    '': ['F1', 'F1', 112, 0], '': ['F2', 'F2', 113, 0], '': ['F3', 'F3', 114, 0], '': ['F4', 'F4', 115, 0],
    '': ['F5', 'F5', 116, 0], '': ['F6', 'F6', 117, 0], '': ['F7', 'F7', 118, 0], '': ['F8', 'F8', 119, 0],
    '': ['F9', 'F9', 120, 0], '': ['F10', 'F10', 121, 0], '': ['F11', 'F11', 122, 0], '': ['F12', 'F12', 123, 0],
    '': ['Meta', 'MetaLeft', 91, 1],
    '': ['Shift', 'ShiftRight', 16, 2], '': ['Control', 'ControlRight', 17, 2], '': ['Alt', 'AltRight', 18, 2],
    '': ['Meta', 'MetaRight', 92, 2],
    '': ['PageUp', 'Numpad9', 33, 3], '': ['PageDown', 'Numpad3', 34, 3], '': ['End', 'Numpad1', 35, 3],
    '': ['Home', 'Numpad7', 36, 3], '': ['ArrowLeft', 'Numpad4', 37, 3], '': ['ArrowUp', 'Numpad8', 38, 3],
    '': ['ArrowRight', 'Numpad6', 39, 3], '': ['ArrowDown', 'Numpad2', 40, 3], '': ['Insert', 'Numpad0', 45, 3],
    '': ['Delete', 'NumpadDecimal', 46, 3],
  };
  const punctuation = {
    '`': ['Backquote', 192], '~': ['Backquote', 192], '-': ['Minus', 189], '_': ['Minus', 189], '=': ['Equal', 187],
    '+': ['Equal', 187], '[': ['BracketLeft', 219], '{': ['BracketLeft', 219], ']': ['BracketRight', 221],
    '}': ['BracketRight', 221], '\\': ['Backslash', 220], '|': ['Backslash', 220], ';': ['Semicolon', 186],
    ':': ['Semicolon', 186], "'": ['Quote', 222], '"': ['Quote', 222], ',': ['Comma', 188], '<': ['Comma', 188],
    '.': ['Period', 190], '>': ['Period', 190], '/': ['Slash', 191], '?': ['Slash', 191], ' ': ['Space', 32],
    '!': ['Digit1', 49], '@': ['Digit2', 50], '#': ['Digit3', 51], '$': ['Digit4', 52], '%': ['Digit5', 53],
    '^': ['Digit6', 54], '&': ['Digit7', 55], '*': ['Digit8', 56], '(': ['Digit9', 57], ')': ['Digit0', 48],
  };
  function keyInfo(v) {
    const s = special[v];
    if (s) return { key: s[0], code: s[1], keyCode: s[2], location: s[3], printable: s[0].length === 1 };
    let code = '', keyCode = 0;
    if (/^[a-zA-Z]$/.test(v)) { code = 'Key' + v.toUpperCase(); keyCode = v.toUpperCase().charCodeAt(0); }
    else if (/^[0-9]$/.test(v)) { code = 'Digit' + v; keyCode = v.charCodeAt(0); }
    else if (punctuation[v]) { code = punctuation[v][0]; keyCode = punctuation[v][1]; }
    return { key: v, code, keyCode, location: 0, printable: true };
  }
  function setModifier(key, on) {
    if (key === 'Shift') mods.shift = on;
    else if (key === 'Control') mods.ctrl = on;
    else if (key === 'Alt') mods.alt = on;
    else if (key === 'Meta') mods.meta = on;
  }
  function keyDown(v) {
    const k = keyInfo(v);
    setModifier(k.key, true);
    A.key('down', k.key, k.code, k.keyCode, k.location, bits());
    if (k.printable && !mods.ctrl && !mods.alt && !mods.meta) A.text(k.key, bits());
  }
  function keyUp(v) {
    const k = keyInfo(v);
    A.key('up', k.key, k.code, k.keyCode, k.location, bits());
    setModifier(k.key, false);
  }
  const pointer = { target: null, x: 0, y: 0 };
  const fallback = () => document.body || document.documentElement;
  function moveTo(a) {
    const origin = a.origin;
    const x = a.x || 0, y = a.y || 0;
    if (origin && typeof origin === 'object' && origin.nodeType === 1) {
      pointer.target = origin;
      pointer.x = x; pointer.y = y;
    } else if (origin === 'pointer') {
      pointer.x += x; pointer.y += y;
      if (!pointer.target) pointer.target = fallback();
    } else {
      pointer.x = x; pointer.y = y;
      pointer.target = document.elementFromPoint(x, y) || fallback();
    }
    A.pointer('move', pointer.target, pointer.x, pointer.y, 0, bits());
  }
  const tick = (ms) => new Promise((resolve) => setTimeout(resolve, Math.min(ms || 0, 50)));
  internal.click = function (element) {
    pointer.target = element;
    A.pointer('move', element, 0, 0, 0, bits());
    A.pointer('down', element, 0, 0, 0, bits());
    A.pointer('up', element, 0, 0, 0, bits());
    return Promise.resolve();
  };
  internal.send_keys = function (element, keys) {
    if (document.activeElement !== element) element.focus();
    // As WebDriver's Element Send Keys: a modifier stays held until the
    // end of the string.
    const held = [];
    for (const c of keys) {
      const k = keyInfo(c);
      if (['Shift', 'Control', 'Alt', 'Meta'].includes(k.key)) {
        if (!held.includes(c)) { keyDown(c); held.push(c); }
        continue;
      }
      keyDown(c); keyUp(c);
    }
    for (const c of held.reverse()) keyUp(c);
    return Promise.resolve();
  };
  internal.action_sequence = async function (actions) {
    const ticks = Math.max(0, ...actions.map((s) => (s.actions || []).length));
    for (let t = 0; t < ticks; t++) {
      let duration = 0;
      for (const source of actions) {
        const a = (source.actions || [])[t];
        if (!a) continue;
        if (a.type === 'pause') { duration = Math.max(duration, a.duration || 0); continue; }
        if (source.type === 'key') {
          if (a.type === 'keyDown') keyDown(a.value);
          else if (a.type === 'keyUp') keyUp(a.value);
        } else if (source.type === 'pointer') {
          if (a.type === 'pointerMove') { moveTo(a); duration = Math.max(duration, a.duration || 0); }
          else if (a.type === 'pointerDown') A.pointer('down', pointer.target || fallback(), pointer.x, pointer.y, a.button || 0, bits());
          else if (a.type === 'pointerUp') A.pointer('up', pointer.target || fallback(), pointer.x, pointer.y, a.button || 0, bits());
        } else if (source.type === 'wheel') {
          if (a.type === 'scroll') {
            const target = (a.origin && typeof a.origin === 'object') ? a.origin : (document.elementFromPoint(a.x || 0, a.y || 0) || fallback());
            A.pointer('wheel', target, a.x || 0, a.y || 0, 0, bits(), a.deltaX || 0, a.deltaY || 0);
          }
        }
      }
      await tick(duration);
    }
  };
  const driver = window.test_driver;
  if (driver) {
    // Plain functions: tests call `new test_driver.click(...)`.
    driver.click = function (element) { return internal.click(element, { x: 0, y: 0 }); };
    driver.send_keys = function (element, keys) { return internal.send_keys(element, keys); };
  }
})();
"##;

struct Options {
    root: PathBuf,
    paths: Vec<String>,
    threads: usize,
    timeout: Duration,
    status: Option<PathBuf>,
    name: String,
    compare: Option<PathBuf>,
    verbose: bool,
}

fn parse_args() -> Result<Options, String> {
    let mut o = Options {
        root: PathBuf::from("conformance/wpt-features"),
        paths: Vec::new(),
        threads: 2,
        timeout: Duration::from_millis(6000),
        status: None,
        name: "wpt".into(),
        compare: None,
        verbose: false,
    };
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        let mut value = |what: &str| args.next().ok_or_else(|| format!("{what} needs a value"));
        match a.as_str() {
            "--root" => o.root = PathBuf::from(value("--root")?),
            "--threads" => {
                o.threads = value("--threads")?.parse().map_err(|_| "bad --threads")?;
                o.threads = o.threads.clamp(1, 4);
            }
            "--timeout" => {
                let ms: u64 = value("--timeout")?.parse().map_err(|_| "bad --timeout")?;
                o.timeout = Duration::from_millis(ms);
            }
            "--status" => o.status = Some(PathBuf::from(value("--status")?)),
            "--name" => o.name = value("--name")?,
            "--compare" => o.compare = Some(PathBuf::from(value("--compare")?)),
            "--verbose" => o.verbose = true,
            s if s.starts_with("--") => return Err(format!("unknown option {s}")),
            _ => o.paths.push(a.replace('\\', "/").trim_end_matches('/').to_string()),
        }
    }
    if o.paths.is_empty() {
        o.paths.push("dom".into());
    }
    Ok(o)
}

/// A test file and how to make its page.
#[derive(Clone)]
struct TestFile {
    /// Path under the root, with `/`.
    path: String,
    /// The page URL path (`.any.js` runs as `.any.html`).
    page: String,
    long: bool,
}

fn skip_dir(name: &str) -> bool {
    matches!(name, "resources" | "support" | "crashtests" | "tools" | "reference" | "META.yml") || name.starts_with('.')
}

fn collect(root: &Path, rel: &str, out: &mut Vec<TestFile>) {
    let full = root.join(rel);
    if full.is_file() {
        if let Some(t) = classify(root, rel) {
            out.push(t);
        }
        return;
    }
    let Ok(entries) = std::fs::read_dir(&full) else {
        eprintln!("cannot read {}", full.display());
        return;
    };
    let mut names: Vec<(String, bool)> = entries
        .flatten()
        .map(|e| (e.file_name().to_string_lossy().into_owned(), e.path().is_dir()))
        .collect();
    names.sort();
    for (name, is_dir) in names {
        let child = if rel.is_empty() { name.clone() } else { format!("{rel}/{name}") };
        if is_dir {
            if !skip_dir(&name) {
                collect(root, &child, out);
            }
        } else if let Some(t) = classify(root, &child) {
            out.push(t);
        }
    }
}

fn classify(root: &Path, rel: &str) -> Option<TestFile> {
    let name = rel.rsplit('/').next().unwrap_or(rel);
    if name.contains("-manual.") || name.contains("-ref.") || name.contains("-notref.") {
        return None;
    }
    let js_test = name.ends_with(".any.js") || name.ends_with(".window.js");
    if js_test {
        let text = std::fs::read_to_string(root.join(rel)).ok()?;
        if let Some(globals) = meta(&text, "global").first()
            && !globals.split(',').any(|g| matches!(g.trim(), "window" | "default"))
        {
            return None;
        }
        let page = format!("{}.html", rel.trim_end_matches(".js"));
        let long = meta(&text, "timeout").iter().any(|t| t == "long");
        return Some(TestFile { path: rel.into(), page, long });
    }
    if !(name.ends_with(".html") || name.ends_with(".htm")) {
        return None;
    }
    let text = std::fs::read(root.join(rel)).ok()?;
    let text = String::from_utf8_lossy(&text);
    if !text.contains("/resources/testharness.js") {
        return None;
    }
    let long = text.contains("name=\"timeout\" content=\"long\"") || text.contains("name=timeout content=long");
    Some(TestFile { path: rel.into(), page: rel.into(), long })
}

/// The values of `// META: key=value` lines.
fn meta(text: &str, key: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        let Some(rest) = line.strip_prefix("// META:") else {
            if !line.is_empty() && !line.starts_with("//") {
                break;
            }
            continue;
        };
        if let Some((k, v)) = rest.trim().split_once('=')
            && k.trim() == key
        {
            out.push(v.trim().to_string());
        }
    }
    out
}

/// The page of a `.any.js` / `.window.js` test.
fn js_page(root: &Path, test: &TestFile) -> String {
    let text = std::fs::read_to_string(root.join(&test.path)).unwrap_or_default();
    let mut page = String::from("<!doctype html>\n<meta charset=utf-8>\n");
    if let Some(title) = meta(&text, "title").first() {
        page.push_str(&format!("<title>{title}</title>\n"));
    }
    page.push_str("<script src=/resources/testharness.js></script>\n<script src=/resources/testharnessreport.js></script>\n");
    for script in meta(&text, "script") {
        page.push_str(&format!("<script src=\"{script}\"></script>\n"));
    }
    let file = test.path.rsplit('/').next().unwrap_or(&test.path);
    page.push_str(&format!("<div id=log></div>\n<script src=\"{file}\"></script>\n"));
    page
}

/// `{{host}}`-style substitutions of `.sub.` files.
fn substitute(text: &str) -> String {
    text.replace("{{host}}", "web-platform.test")
        .replace("{{hosts[][]}}", "web-platform.test")
        .replace("{{domains[]}}", "web-platform.test")
        .replace("{{domains[www]}}", "www.web-platform.test")
        .replace("{{hosts[][www]}}", "www.web-platform.test")
        .replace("{{ports[http][0]}}", "8000")
        .replace("{{ports[http][1]}}", "8001")
        .replace("{{ports[https][0]}}", "8443")
        .replace("{{location[host]}}", "web-platform.test:8000")
        .replace("{{location[scheme]}}", "http")
}

struct WptLoader {
    root: PathBuf,
    cache: Arc<Mutex<HashMap<String, Arc<String>>>>,
}

impl ScriptLoader for WptLoader {
    fn fetch(&mut self, url: &str) -> Result<String, String> {
        let Some(rest) = url.strip_prefix(ORIGIN) else {
            return Err(format!("not on the test server: {url}"));
        };
        let path = rest.split(['?', '#']).next().unwrap_or("").trim_start_matches('/');
        let path = percent_decode(path);
        if path == "resources/testharnessreport.js" {
            return Ok(REPORT.to_string());
        }
        if path == "resources/testdriver-vendor.js" {
            return Ok(VENDOR.to_string());
        }
        if path.split('/').any(|p| p == "..") {
            return Err("bad path".into());
        }
        if let Ok(cache) = self.cache.lock()
            && let Some(text) = cache.get(&path)
        {
            return Ok(text.as_str().to_string());
        }
        let bytes = std::fs::read(self.root.join(&path)).map_err(|e| format!("{path}: {e}"))?;
        let mut text = String::from_utf8_lossy(&bytes).into_owned();
        if path.contains(".sub.") {
            text = substitute(&text);
        }
        if (path.starts_with("resources/") || path.starts_with("common/"))
            && let Ok(mut cache) = self.cache.lock()
        {
            cache.insert(path, Arc::new(text.clone()));
        }
        Ok(text)
    }
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && let (Some(a), Some(b)) = (hex(bytes.get(i + 1)), hex(bytes.get(i + 2)))
        {
            out.push(a * 16 + b);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex(b: Option<&u8>) -> Option<u8> {
    match b? {
        b @ b'0'..=b'9' => Some(b - b'0'),
        b @ b'a'..=b'f' => Some(b - b'a' + 10),
        b @ b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
enum Status {
    Pass,
    Fail,
    Timeout,
    NotRun,
    Error,
    Crash,
}

impl Status {
    fn as_str(self) -> &'static str {
        match self {
            Status::Pass => "pass",
            Status::Fail => "fail",
            Status::Timeout => "timeout",
            Status::NotRun => "notrun",
            Status::Error => "error",
            Status::Crash => "crash",
        }
    }

    fn of_subtest(code: &str) -> Status {
        match code {
            "0" => Status::Pass,
            "2" => Status::Timeout,
            "3" => Status::NotRun,
            _ => Status::Fail,
        }
    }
}

struct Subtest {
    name: String,
    status: Status,
    message: String,
}

struct FileResult {
    path: String,
    /// `None`: the harness finished OK.
    harness: Option<(Status, String)>,
    subtests: Vec<Subtest>,
    elapsed: Duration,
}

fn run_file(root: &Path, cache: &Arc<Mutex<HashMap<String, Arc<String>>>>, test: &TestFile, timeout: Duration) -> FileResult {
    let started = Instant::now();
    let url = format!("{ORIGIN}/{}", test.page);
    let loader = WptLoader {
        root: root.to_path_buf(),
        cache: Arc::clone(cache),
    };
    let options = RuntimeOptions {
        url,
        task_time: Duration::from_secs(3),
        heap_bytes: 256 << 20,
        viewport: (800, 600),
        automation: true,
        ..RuntimeOptions::default()
    };
    let fail = |status: Status, message: String| FileResult {
        path: test.path.clone(),
        harness: Some((status, message)),
        subtests: Vec::new(),
        elapsed: started.elapsed(),
    };
    let mut rt = match Runtime::new(options, Some(Box::new(loader))) {
        Ok(rt) => rt,
        Err(e) => return fail(Status::Error, e),
    };
    let html = if test.path.ends_with(".js") {
        js_page(root, test)
    } else {
        let bytes = std::fs::read(root.join(&test.path)).unwrap_or_default();
        let text = String::from_utf8_lossy(&bytes).into_owned();
        if test.path.contains(".sub.") { substitute(&text) } else { text }
    };
    let mut doc = rt.parse_document(&html);
    rt.finish_parsing(&mut doc);
    let limit = if test.long { timeout * 3 } else { timeout };
    let mut forced = false;
    let mut result = None;
    loop {
        rt.run_until_idle(&mut doc, Duration::from_millis(200));
        rt.run_animation_frame(&mut doc);
        let done = rt.evaluate(&mut doc, "typeof __wpt_result === 'string' ? __wpt_result : ''");
        if !done.text.is_empty() {
            result = Some(done.text);
            break;
        }
        let idle = !rt.has_pending_work();
        let out_of_time = started.elapsed() >= limit;
        if forced {
            if idle || started.elapsed() >= limit + Duration::from_secs(2) {
                break;
            }
        } else if idle || out_of_time {
            // Nothing can happen any more (or the time is up): the
            // harness reports what it has, as timeouts.
            rt.evaluate(&mut doc, "typeof timeout === 'function' && timeout()");
            forced = true;
            continue;
        }
        match rt.next_wakeup_ms() {
            Some(0) => {}
            Some(ms) => std::thread::sleep(Duration::from_millis(ms.min(10))),
            None if rt.wants_animation_frame() => std::thread::sleep(Duration::from_millis(4)),
            None => std::thread::sleep(Duration::from_millis(1)),
        }
    }
    let Some(text) = result else {
        let errors = rt.errors().first().cloned().unwrap_or_default();
        return fail(Status::Timeout, format!("no result ({errors})"));
    };
    let mut harness = None;
    let mut subtests = Vec::new();
    for line in text.lines() {
        let parts: Vec<&str> = line.split('\t').collect();
        match parts.first() {
            Some(&"H") => {
                let code = parts.get(1).copied().unwrap_or("1");
                let message = parts.get(2).copied().unwrap_or("").to_string();
                harness = match code {
                    "0" => None,
                    "2" => Some((Status::Timeout, message)),
                    _ => Some((Status::Error, message)),
                };
            }
            Some(&"T") => subtests.push(Subtest {
                status: Status::of_subtest(parts.get(1).copied().unwrap_or("1")),
                name: parts.get(2).copied().unwrap_or("").to_string(),
                message: parts.get(3).copied().unwrap_or("").to_string(),
            }),
            _ => {}
        }
    }
    if forced && harness.is_none() && subtests.iter().any(|s| s.status != Status::Pass) {
        harness = Some((Status::Timeout, "the page stopped making progress".into()));
    }
    FileResult {
        path: test.path.clone(),
        harness,
        subtests,
        elapsed: started.elapsed(),
    }
}

fn status_lines(results: &[FileResult]) -> Vec<String> {
    let mut lines = Vec::new();
    for r in results {
        if let Some((status, message)) = &r.harness
            && *status != Status::Crash
        {
            lines.push(format!("{} {} :: (harness) {}", status.as_str(), r.path, message));
        }
        if let Some((Status::Crash, _)) = &r.harness {
            lines.push(format!("crash {}", r.path));
        }
        for s in &r.subtests {
            lines.push(format!("{} {} :: {}", s.status.as_str(), r.path, s.name));
        }
    }
    lines
}

/// The status of each line's key (`<file> :: <subtest>`).
fn parse_status(text: &str) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for line in text.lines() {
        if let Some((status, key)) = line.split_once(' ') {
            let key = match key.split_once(" :: (harness)") {
                Some((file, _)) => format!("{file} :: (harness)"),
                None => key.to_string(),
            };
            map.insert(key, status.to_string());
        }
    }
    map
}

fn main() {
    let options = match parse_args() {
        Ok(o) => o,
        Err(e) => {
            eprintln!("wpt: {e}");
            std::process::exit(2);
        }
    };
    let mut tests = Vec::new();
    for p in &options.paths {
        collect(&options.root, p, &mut tests);
    }
    if tests.is_empty() {
        eprintln!("wpt: no testharness tests under {:?} in {}", options.paths, options.root.display());
        std::process::exit(2);
    }
    eprintln!("wpt: {} test files, {} threads", tests.len(), options.threads);
    let started = Instant::now();
    let tests = Arc::new(tests);
    let next = Arc::new(AtomicUsize::new(0));
    let results: Arc<Mutex<Vec<FileResult>>> = Arc::new(Mutex::new(Vec::new()));
    let cache = Arc::new(Mutex::new(HashMap::new()));
    let mut workers = Vec::new();
    for _ in 0..options.threads {
        let (tests, next, results, cache) = (Arc::clone(&tests), Arc::clone(&next), Arc::clone(&results), Arc::clone(&cache));
        let root = options.root.clone();
        let timeout = options.timeout;
        let worker = std::thread::Builder::new().stack_size(64 << 20).spawn(move || {
            loop {
                let i = next.fetch_add(1, Ordering::Relaxed);
                let Some(test) = tests.get(i) else {
                    break;
                };
                let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run_file(&root, &cache, test, timeout)));
                let result = outcome.unwrap_or_else(|_| FileResult {
                    path: test.path.clone(),
                    harness: Some((Status::Crash, "panic".into())),
                    subtests: Vec::new(),
                    elapsed: Duration::ZERO,
                });
                if let Ok(mut r) = results.lock() {
                    r.push(result);
                }
            }
        });
        match worker {
            Ok(w) => workers.push(w),
            Err(e) => eprintln!("wpt: cannot start a thread: {e}"),
        }
    }
    for w in workers {
        let _ = w.join();
    }
    let mut results = match Arc::try_unwrap(results) {
        Ok(m) => m.into_inner().unwrap_or_default(),
        Err(_) => Vec::new(),
    };
    results.sort_by(|a, b| a.path.cmp(&b.path));

    // Per-directory scores.
    let mut dirs: BTreeMap<String, [usize; 4]> = BTreeMap::new();
    let (mut files_ok, mut sub_pass, mut sub_total, mut crashes, mut timeouts) = (0, 0, 0, 0, 0);
    for r in &results {
        let dir = r.path.rsplit_once('/').map_or("", |(d, _)| d).to_string();
        let entry = dirs.entry(dir).or_default();
        let passed = r.subtests.iter().filter(|s| s.status == Status::Pass).count();
        let file_ok = r.harness.is_none() && !r.subtests.is_empty() && passed == r.subtests.len();
        entry[0] += usize::from(file_ok);
        entry[1] += 1;
        entry[2] += passed;
        // A file whose harness failed with no subtests counts as one failure.
        let total = r.subtests.len().max(usize::from(r.harness.is_some()));
        entry[3] += total;
        files_ok += usize::from(file_ok);
        sub_pass += passed;
        sub_total += total;
        if matches!(r.harness, Some((Status::Crash, _))) {
            crashes += 1;
        }
        if matches!(r.harness, Some((Status::Timeout, _))) {
            timeouts += 1;
        }
        if options.verbose {
            if let Some((status, message)) = &r.harness {
                println!("  {} {} (harness): {}", status.as_str().to_uppercase(), r.path, message);
            }
            for s in r.subtests.iter().filter(|s| s.status != Status::Pass) {
                println!("  {} {} :: {}: {}", s.status.as_str().to_uppercase(), r.path, s.name, s.message);
            }
        }
    }
    let pct = |a: usize, b: usize| if b == 0 { 0.0 } else { a as f64 * 100.0 / b as f64 };
    println!("{:<44} {:>13} {:>19}", "directory", "files", "subtests");
    for (dir, [fo, ft, sp, st]) in &dirs {
        println!("{dir:<44} {fo:>5}/{ft:<5} {sp:>6}/{st:<6} {:>6.2}%", pct(*sp, *st));
    }
    println!(
        "total: {files_ok}/{} files pass entirely, {sub_pass}/{sub_total} subtests pass ({:.2}%), {timeouts} files timed out, {crashes} crashes, {:.1} s",
        results.len(),
        pct(sub_pass, sub_total),
        started.elapsed().as_secs_f64()
    );
    let slow: Vec<&FileResult> = {
        let mut v: Vec<&FileResult> = results.iter().collect();
        v.sort_by(|a, b| b.elapsed.cmp(&a.elapsed));
        v.into_iter().take(5).collect()
    };
    for r in slow {
        eprintln!("  slow: {:.1}s {}", r.elapsed.as_secs_f64(), r.path);
    }

    let lines = status_lines(&results);
    let status_path = options
        .status
        .clone()
        .unwrap_or_else(|| PathBuf::from(format!("target/runtime/wpt/{}.status.txt", options.name)));
    if let Some(dir) = status_path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let mut text = lines.join("\n");
    text.push('\n');
    match std::fs::write(&status_path, text.as_bytes()) {
        Ok(()) => println!("status: {}", status_path.display()),
        Err(e) => eprintln!("wpt: cannot write {}: {e}", status_path.display()),
    }

    if let Some(compare) = &options.compare {
        let Ok(earlier) = std::fs::read_to_string(compare) else {
            eprintln!("wpt: cannot read {}", compare.display());
            std::process::exit(2);
        };
        let earlier = parse_status(&earlier);
        let now = parse_status(&text);
        let (mut better, mut worse) = (Vec::new(), Vec::new());
        // Only the files this run covered are compared.
        let files: std::collections::HashSet<&str> = results.iter().map(|r| r.path.as_str()).collect();
        for (key, status) in &now {
            let was = earlier.get(key).map(String::as_str);
            match (was, status.as_str()) {
                (Some(w), s) if w == s => {}
                (Some("pass"), _) => worse.push(format!("{key} (pass -> {status})")),
                (_, "pass") => better.push(format!("{key} ({} -> pass)", was.unwrap_or("new"))),
                _ => {}
            }
        }
        for (key, status) in &earlier {
            let file = key.split(" :: ").next().unwrap_or("");
            if status == "pass" && files.contains(file) && !now.contains_key(key) {
                worse.push(format!("{key} (pass -> missing)"));
            }
        }
        println!("compared with {}: {} newly passing, {} regressions", compare.display(), better.len(), worse.len());
        for w in &worse {
            println!("  REGRESSION {w}");
        }
        for b in better.iter().take(50) {
            println!("  fixed {b}");
        }
        if !worse.is_empty() {
            std::process::exit(1);
        }
    }
}
