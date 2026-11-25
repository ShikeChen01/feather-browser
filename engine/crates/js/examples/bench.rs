//! Times the design's benchmark loops (`harness/spike/*.js`) on the
//! interpreter and prints nanoseconds per iteration, next to the figures
//! the design measured for its register-machine prototype.
//!
//! ```text
//! cargo run -p feather-js --release --example bench --target-dir target/js [-- <name> ...]
//! ```
//!
//! Each file defines `main()`; its first line says how many iterations
//! that is. The best of five runs counts. Also prints what a realm costs:
//! the heap after creating one, and after the test262 harness basics ran.

use feather_js::{Agent, Failure, Limits, NoHost, compile_script};
use std::path::PathBuf;
use std::time::Instant;

/// Name, and the design's figure for the register machine (DESIGN.md, 2).
const LOOPS: [(&str, f64); 4] = [
    ("int_loop", 17.6),
    ("float_loop", 18.1),
    ("call_loop", 21.3),
    ("fib", 14.5),
];

fn spike_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("harness")
        .join("spike")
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
    let path = spike_dir().join(format!("{name}.js"));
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
    println!(
        "{name:<12} {best:>7.1} ns per iteration   design {design:>5.1}   ratio {:.2}   result {result}",
        best / design
    );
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

fn main() {
    let wanted: Vec<String> = std::env::args().skip(1).collect();
    for (name, design) in LOOPS {
        if wanted.is_empty() || wanted.iter().any(|w| w == name) {
            time(name, design);
        }
    }
    if wanted.is_empty() || wanted.iter().any(|w| w == "memory") {
        memory();
    }
}
