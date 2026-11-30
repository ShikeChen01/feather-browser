//! Times benchmark loops on the interpreter and prints nanoseconds per
//! iteration, next to the figures the design measured for its
//! register-machine prototype where there is one; then measures memory.
//!
//! ```text
//! cargo run -p feather-js --release --example bench --target-dir target/js [-- <name> ...]
//! ```
//!
//! Each loop file defines `main()`; its first line says how many
//! iterations that is. The best of five runs counts. The loops are the
//! four of the design (`harness/spike/`) and four more that exercise
//! properties, methods, constructors and closures (`harness/bench/`).
//!
//! Then the memory sections (each can be named alone):
//!
//! * `memory`: what a realm costs.
//! * `alloc`: heap bytes per object, closure, string and array element.
//! * `gc`: collector pauses with a large live set, and with churn.
//! * `retained`: the heap after a large structure is dropped and collected.
//! * `page`: compiles the scripts of the saved pages under
//!   `conformance-local/memory-pages` (source and code bytes, time), and
//!   runs a synthetic page-like script (a tree of node objects with
//!   attributes, text and listeners): peak and retained heap, pauses.

use feather_js::{Agent, Failure, Limits, NoHost, compile_script};
use std::path::PathBuf;
use std::time::Instant;

/// Name, and the design's figure for the register machine (DESIGN.md, 2;
/// 0 for the loops the design did not measure).
const LOOPS: [(&str, f64); 8] = [
    ("int_loop", 17.6),
    ("float_loop", 18.1),
    ("call_loop", 21.3),
    ("fib", 14.5),
    ("prop_get", 0.0),
    ("method_call", 0.0),
    ("construct", 0.0),
    ("closures", 0.0),
];

fn loop_path(name: &str) -> PathBuf {
    let harness = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("harness");
    let spike = harness.join("spike").join(format!("{name}.js"));
    if spike.exists() {
        spike
    } else {
        harness.join("bench").join(format!("{name}.js"))
    }
}

fn iterations(source: &str) -> f64 {
    source
        .lines()
        .next()
        .and_then(|line| line.strip_prefix("// iterations:"))
        .and_then(|n| n.trim().parse().ok())
        .unwrap_or(1.0)
}

fn time(name: &str, design: f64) {
    let path = loop_path(name);
    let Ok(source) = std::fs::read_to_string(&path) else {
        println!("{name:<12} cannot read {}", path.display());
        return;
    };
    let count = iterations(&source);
    let script = match compile_script(&source) {
        Ok(script) => script,
        Err(error) => {
            println!("{name:<12} does not compile: {error}");
            return;
        }
    };
    let call = match compile_script("main()") {
        Ok(script) => script,
        Err(error) => {
            println!("{name:<12} does not compile: {error}");
            return;
        }
    };
    let mut best = f64::INFINITY;
    let mut result = String::new();
    for _ in 0..5 {
        let mut agent = Agent::new(Limits::default());
        let mut host = NoHost;
        let mut cx = agent.cx(&mut host);
        let realm = cx.create_realm();
        if let Err(failure) = cx.run_script(&script, realm) {
            println!("{name:<12} failed: {}", describe(&mut cx, failure));
            return;
        }
        let started = Instant::now();
        let value = match cx.run_script(&call, realm) {
            Ok(value) => value,
            Err(failure) => {
                println!("{name:<12} failed: {}", describe(&mut cx, failure));
                return;
            }
        };
        let seconds = started.elapsed().as_secs_f64();
        best = best.min(seconds * 1e9 / count);
        result = cx.to_rust_string(value).unwrap_or_default();
    }
    if design > 0.0 {
        println!(
            "{name:<12} {best:>7.1} ns per iteration   design {design:>5.1}   ratio {:.2}   result {result}",
            best / design
        );
    } else {
        println!("{name:<12} {best:>7.1} ns per iteration   result {result}");
    }
}

fn describe(cx: &mut feather_js::Cx<'_>, failure: Failure) -> String {
    match failure {
        Failure::Thrown(value) => {
            let (name, message) = cx.describe_exception(value);
            format!("{name}: {message}")
        }
        Failure::Terminated(why) => why.to_string(),
    }
}

fn memory() {
    let mut agent = Agent::new(Limits::default());
    let mut host = NoHost;
    let empty = agent.heap_bytes();
    let realm = {
        let mut cx = agent.cx(&mut host);
        cx.create_realm()
    };
    let fresh = agent.heap_bytes();
    let source = "var o = {a: 1}; var a = [1, 2, 3].map(function (x) { return x * 2; }); \
                  var s = 'x'.concat(String(a.length), JSON.stringify(o)); \
                  try { null.x; } catch (e) { s += e.message; } Math.max(1, 2) + parseInt('3');";
    {
        let mut cx = agent.cx(&mut host);
        let _ = cx.eval_script(source, realm);
    }
    let used = agent.heap_bytes();
    {
        let mut cx = agent.cx(&mut host);
        let _ = cx.create_realm();
    }
    let second = agent.heap_bytes();
    println!(
        "memory: empty agent {empty} bytes; first realm +{} bytes; after a small script that touches \
         Object, Array, String, JSON, Math, errors +{} bytes; a second realm +{} bytes",
        fresh - empty,
        used - fresh,
        second.saturating_sub(used)
    );
}

/// Runs `source` in a fresh agent and realm; the agent is returned for
/// inspection (or the failure, described).
fn run_in_agent(source: &str) -> Result<Agent, String> {
    let mut agent = Agent::new(Limits::default());
    let mut host = NoHost;
    {
        let mut cx = agent.cx(&mut host);
        let realm = cx.create_realm();
        if let Err(failure) = cx.eval_script(source, realm) {
            return Err(describe(&mut cx, failure));
        }
    }
    Ok(agent)
}

/// Collects in `agent` and returns the heap's size afterwards.
fn collected_bytes(agent: &mut Agent) -> usize {
    let mut host = NoHost;
    agent.cx(&mut host).collect();
    agent.heap_bytes()
}

/// Heap bytes per thing: the heap after `N` of them were made, minus the
/// heap after none were, divided by `N`; both measured after a collection.
fn alloc() {
    const N: usize = 100_000;
    let cases: [(&str, &str); 7] = [
        ("empty object {}", "for (var i = 0; i < N; i++) keep.push({});"),
        (
            "object {a, b, c}",
            "for (var i = 0; i < N; i++) keep.push({a: i, b: i, c: i});",
        ),
        (
            "instance, 3 fields",
            "function P(i) { this.x = i; this.y = i; this.z = i; } \
             for (var i = 0; i < N; i++) keep.push(new P(i));",
        ),
        (
            "closure",
            "for (var i = 0; i < N; i++) keep.push(function () { return 1; });",
        ),
        (
            "closure + its env",
            "for (let i = 0; i < N; i++) keep.push(function () { return i; });",
        ),
        (
            "string, 8 units",
            "for (var i = 0; i < N; i++) keep.push('s' + (1000000 + i));",
        ),
        (
            "array element",
            "keep = new Array(N); for (var i = 0; i < N; i++) keep[i] = i + 0.5;",
        ),
    ];
    println!(
        "alloc: heap bytes per thing after a collection ({N} made; each includes its element of \
         the array that holds them)"
    );
    for (what, body) in cases {
        let measure = |n: usize| -> Result<usize, String> {
            let source = format!("var N = {n}; var keep = []; {body}");
            let mut agent = run_in_agent(&source)?;
            Ok(collected_bytes(&mut agent))
        };
        match (measure(0), measure(N)) {
            (Ok(zero), Ok(full)) => println!(
                "  {what:<22} {:>7.1}",
                full.saturating_sub(zero) as f64 / N as f64
            ),
            (Err(e), _) | (_, Err(e)) => println!("  {what:<22} failed: {e}"),
        }
    }
}

fn ms(ns: u64) -> f64 {
    ns as f64 / 1e6
}

/// Pauses: a full collection with a large live set, and the pauses of a
/// program that allocates mostly short-lived objects.
fn gc() {
    let tree = "var nodes = []; for (var i = 0; i < 300000; i++) { \
                nodes.push({tag: 'div', id: i, attrs: {cls: 'c' + (i % 50)}, kids: []}); \
                if (i > 0) nodes[(i - 1) >> 1].kids.push(nodes[i]); }";
    for incremental in [false, true] {
        let mut agent = Agent::new(Limits::default());
        agent.set_incremental_gc(incremental);
        let mut host = NoHost;
        let started = Instant::now();
        let failed = {
            let mut cx = agent.cx(&mut host);
            let realm = cx.create_realm();
            cx.eval_script(tree, realm).err().map(|f| describe(&mut cx, f))
        };
        if let Some(e) = failed {
            println!("gc: building the tree failed: {e}");
            continue;
        }
        let t = agent.gc_time();
        println!(
            "gc: building that tree, {}: {:.0} ms in all, {} collections ({} more slices), {:.2} ms total pause, {:.2} ms longest",
            if incremental { "marking incrementally" } else { "every collection whole" },
            started.elapsed().as_secs_f64() * 1e3,
            t.collections,
            t.slices,
            ms(t.total_ns),
            ms(t.max_pause_ns)
        );
    }
    match run_in_agent(tree) {
        Ok(mut agent) => {
            let mut host = NoHost;
            let mut best = u64::MAX;
            for _ in 0..5 {
                agent.cx(&mut host).collect();
                best = best.min(agent.last_gc().pause_ns);
            }
            println!(
                "gc: full collection with 300,000 live nodes (900,000 objects, {} KB): {:.2} ms (best of 5)",
                agent.heap_bytes() / 1024,
                ms(best)
            );
        }
        Err(e) => println!("gc: live tree failed: {e}"),
    }
    let churn = "var keep = []; for (var i = 0; i < 3000000; i++) { \
                 var o = {a: i, b: [i, i + 1], c: 'x' + (i & 255)}; \
                 if ((i & 255) === 0) keep.push(o); }";
    let started = Instant::now();
    match run_in_agent(churn) {
        Ok(agent) => {
            let t = agent.gc_time();
            println!(
                "gc: churn of 3M short-lived objects: {:.0} ms in all, {} collections, {:.2} ms \
                 total pause, {:.2} ms longest, peak heap {} KB, heap at the end {} KB",
                started.elapsed().as_secs_f64() * 1e3,
                t.collections,
                ms(t.total_ns),
                ms(t.max_pause_ns),
                t.peak_bytes / 1024,
                agent.heap_bytes() / 1024
            );
        }
        Err(e) => println!("gc: churn failed: {e}"),
    }
}

/// The heap after a large structure is built, dropped and collected.
fn retained() {
    let source = "var big = []; for (var i = 0; i < 400000; i++) big.push({i: i, s: 'v' + i, a: [i]}); \
                  var small = []; for (var i = 0; i < 1000; i++) small.push({i: i}); big = null;";
    match run_in_agent(source) {
        Ok(mut agent) => {
            let peak = agent.heap_peak_bytes();
            let before = agent.heap_bytes();
            let after = collected_bytes(&mut agent);
            let stats = agent.last_gc();
            println!(
                "retained: peak {} KB; {} KB before the last collection, {} KB after it ({} KB \
                 live), {:.2} ms",
                peak / 1024,
                before / 1024,
                after / 1024,
                stats.live_bytes / 1024,
                ms(stats.pause_ns)
            );
            if std::env::var_os("BENCH_REPORT").is_some() {
                print!("{}", agent.heap_report());
            }
        }
        Err(e) => println!("retained: failed: {e}"),
    }
}

/// A script in the shape of a page's: a tree of nodes with attributes,
/// text and listeners, walked, half of it removed, and string work.
const SYNTHETIC_PAGE: &str = r#"
function Node(tag, parent) {
  this.tag = tag; this.parent = parent; this.children = [];
  this.attrs = null; this.text = null; this.listeners = null;
}
Node.prototype.append = function (child) { this.children.push(child); return child; };
Node.prototype.setAttribute = function (k, v) { if (!this.attrs) this.attrs = {}; this.attrs[k] = v; };
Node.prototype.addEventListener = function (type, f) {
  (this.listeners || (this.listeners = [])).push({ type: type, f: f });
};
var root = new Node('body', null);
var all = [root];
for (var i = 1; i < 60000; i++) {
  var parent = all[(i - 1) >> 2];
  var n = parent.append(new Node(i % 3 ? 'div' : 'span', parent));
  all.push(n);
  n.setAttribute('class', 'item item-' + (i % 40));
  if (i % 5 === 0) n.setAttribute('id', 'n' + i);
  if (i % 2) n.text = 'Text of node ' + i + ' with some words in it';
  if (i % 10 === 0) (function (k) { n.addEventListener('click', function (e) { return k + e; }); })(i);
}
var count = 0;
function walk(n) { count++; for (var j = 0; j < n.children.length; j++) walk(n.children[j]); }
for (var r = 0; r < 5; r++) { count = 0; walk(root); }
for (var i = 2; i < all.length; i += 2) {
  var gone = all[i];
  var siblings = gone.parent.children;
  var at = siblings.indexOf(gone);
  if (at >= 0) siblings.splice(at, 1);
}
all = all.filter(function (n, i) { return i % 2 === 1; });
for (var i = 0; i < 20000; i++) { var html = '<div class="x">' + i + '</div>'; html = html.toUpperCase(); }
"#;

/// The scripts of the saved pages, compiled; and the synthetic page.
fn page() {
    let pages = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("conformance-local")
        .join("memory-pages");
    let (mut files, mut source_bytes, mut code_bytes, mut words, mut seconds, mut failed) =
        (0usize, 0usize, 0usize, 0usize, 0f64, 0usize);
    let mut parts: Vec<(&'static str, usize)> = Vec::new();
    let mut functions = 0usize;
    let (mut first_body_seconds, mut all_seconds, mut state_bytes, mut all_bytes) =
        (0f64, 0f64, 0usize, 0usize);
    if let Ok(dirs) = std::fs::read_dir(&pages) {
        let mut dirs: Vec<PathBuf> = dirs.filter_map(|d| d.ok().map(|d| d.path())).collect();
        dirs.sort();
        for dir in dirs {
            let Ok(entries) = std::fs::read_dir(dir.join("res")) else {
                continue;
            };
            let mut paths: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
            paths.sort();
            for path in paths {
                if path.extension().and_then(|e| e.to_str()) != Some("js") {
                    continue;
                }
                let Ok(source) = std::fs::read_to_string(&path) else {
                    continue;
                };
                let started = Instant::now();
                match compile_script(&source) {
                    Ok(script) => {
                        seconds += started.elapsed().as_secs_f64();
                        for (name, bytes) in script.code().memory_parts() {
                            match parts.iter_mut().find(|(n, _)| *n == name) {
                                Some(part) => part.1 += bytes,
                                None => parts.push((name, bytes)),
                            }
                        }
                        functions += script.code().function_count();
                        files += 1;
                        source_bytes += source.len();
                        code_bytes += script.code().heap_bytes().saturating_sub(source.len());
                        words += script.code().instruction_words();
                        // What making one body costs (the script parsed and
                        // analysed again, kept for the next), and what the
                        // script keeps once every body is made.
                        let code = script.code();
                        if code.function_count() > 1 {
                            let started = Instant::now();
                            code.compile_body(1);
                            first_body_seconds += started.elapsed().as_secs_f64();
                            state_bytes += code.compile_state_bytes();
                            let started = Instant::now();
                            for index in 1..code.function_count() as u32 {
                                code.compile_body(index);
                            }
                            all_seconds += started.elapsed().as_secs_f64();
                            code.release_compile_state();
                        }
                        all_bytes += code.memory_parts().iter().map(|p| p.1).sum::<usize>();
                    }
                    Err(_) => failed += 1,
                }
            }
        }
    }
    let kept: usize = parts.iter().map(|p| p.1).sum();
    if files > 0 {
        println!(
            "page: what the compiled scripts keep ({functions} functions), {} KB in all ({:.2} bytes per source byte):",
            kept / 1024,
            kept as f64 / source_bytes.max(1) as f64
        );
        for (name, bytes) in &parts {
            println!("  {name:<18} {:>7} KB", bytes / 1024);
        }
        println!(
            "page: the first body of each script takes {:.0} ms in all (parsing it again) and              keeps {} KB of parse state until it is let go of; every body made: {} KB kept              ({:.2} bytes per source byte), {:.0} ms",
            first_body_seconds * 1000.0,
            state_bytes / 1024,
            all_bytes / 1024,
            all_bytes as f64 / source_bytes.max(1) as f64,
            all_seconds * 1000.0
        );
        println!(
            "page: {files} scripts of the saved pages ({} KB of source; {failed} did not compile) \
             compile in {:.0} ms to {} KB of code and tables besides the source ({:.2} bytes per \
             source byte, {words} instruction words)",
            source_bytes / 1024,
            seconds * 1e3,
            code_bytes / 1024,
            code_bytes as f64 / source_bytes as f64,
        );
    } else {
        println!("page: no saved pages under {}", pages.display());
    }
    let started = Instant::now();
    match run_in_agent(SYNTHETIC_PAGE) {
        Ok(mut agent) => {
            let elapsed = started.elapsed().as_secs_f64();
            let t = agent.gc_time();
            let before = agent.heap_bytes();
            let after = collected_bytes(&mut agent);
            println!(
                "page: synthetic page script {:.0} ms; peak heap {} KB; {} KB at the end, {} KB \
                 after a collection; {} collections, {:.2} ms total pause, {:.2} ms longest",
                elapsed * 1e3,
                t.peak_bytes / 1024,
                before / 1024,
                after / 1024,
                t.collections,
                ms(t.total_ns),
                ms(t.max_pause_ns)
            );
        }
        Err(e) => println!("page: synthetic script failed: {e}"),
    }
}

fn main() {
    let wanted: Vec<String> = std::env::args().skip(1).collect();
    let wants = |name: &str| wanted.is_empty() || wanted.iter().any(|w| w == name);
    for (name, design) in LOOPS {
        if wants(name) {
            time(name, design);
        }
    }
    if wants("memory") {
        memory();
    }
    if wants("alloc") {
        alloc();
    }
    if wants("gc") {
        gc();
    }
    if wants("retained") {
        retained();
    }
    if wants("page") {
        page();
    }
}
