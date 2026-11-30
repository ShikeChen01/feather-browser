//! Runs JavaScript with the interpreter, for trying things out.
//!
//! ```text
//! cargo run -p feather-js --example js --target-dir target/js -- [options] <file.js | -e code> ...
//!
//! --dump         print the bytecode instead of running
//! --stress       collect garbage at every opportunity
//! --stats        print time, heap size and collections afterwards
//! --budget <n>   stop after n loop iterations and calls
//! --module       run the files as modules (imports are paths relative
//!                to the importing file)
//! ```
//!
//! The scripts run in one realm, in order. `print(x)` writes a line. The
//! completion value of the last script is printed.

use feather_js::{
    ATTR_HIDDEN, Agent, Args, Cx, Failure, JsResult, Limits, NativeSpec, Value, compile_module,
    compile_script,
};
use std::path::{Component, Path, PathBuf};
use std::time::Instant;

/// Loads modules from files: a key is a normalized path.
struct FileHost;

fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

impl feather_js::Host for FileHost {
    fn as_any(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn resolve_module(&mut self, referrer: Option<&str>, specifier: &str) -> Result<String, String> {
        let dir = referrer
            .and_then(|r| Path::new(r).parent())
            .unwrap_or(Path::new("."))
            .to_path_buf();
        Ok(normalize(&dir.join(specifier)).to_string_lossy().into_owned())
    }

    fn fetch_module(&mut self, key: &str) -> Result<String, String> {
        std::fs::read_to_string(key).map_err(|e| format!("Cannot load module '{key}': {e}"))
    }
}

fn print(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let mut line = String::new();
    for index in 0..args.len() {
        if index > 0 {
            line.push(' ');
        }
        line.push_str(&cx.to_rust_string(args.get(cx, index))?);
    }
    println!("{line}");
    Ok(Value::UNDEFINED)
}

static PRINT: NativeSpec = NativeSpec::function("print", 1, print);

fn show(cx: &mut Cx<'_>, value: Value) -> String {
    match value.as_string() {
        Some(s) => format!("{:?}", cx.string_lossy(s)),
        None if value.is_object() => match cx.to_rust_string(value) {
            Ok(text) => text,
            Err(_) => {
                let thrown = cx.take_exception();
                let (name, message) = cx.describe_exception(thrown);
                format!("(cannot be shown: {name}: {message})")
            }
        },
        None => cx.to_rust_string(value).unwrap_or_else(|_| "?".to_string()),
    }
}

fn main() {
    let mut sources: Vec<(String, String)> = Vec::new();
    let (mut dump, mut stress, mut stats, mut module) = (false, false, false, false);
    let mut budget = None;
    let mut words = std::env::args().skip(1);
    while let Some(word) = words.next() {
        match word.as_str() {
            "--dump" => dump = true,
            "--stress" => stress = true,
            "--stats" => stats = true,
            "--module" => module = true,
            "--budget" => budget = words.next().and_then(|n| n.parse().ok()),
            "-e" => match words.next() {
                Some(code) => sources.push(("-e".to_string(), code)),
                None => {
                    eprintln!("-e needs code");
                    std::process::exit(2);
                }
            },
            path => match std::fs::read_to_string(path) {
                Ok(text) => sources.push((path.to_string(), text)),
                Err(error) => {
                    eprintln!("cannot read {path}: {error}");
                    std::process::exit(2);
                }
            },
        }
    }
    if sources.is_empty() {
        eprintln!("usage: js [--dump] [--stress] [--stats] [--budget <n>] <file.js | -e code> ...");
        std::process::exit(2);
    }
    let mut agent = Agent::new(Limits {
        budget,
        ..Limits::default()
    });
    agent.set_gc_stress(stress);
    let mut host = FileHost;
    let started = Instant::now();
    let mut status = 0;
    {
        let mut cx = agent.cx(&mut host);
        let realm = cx.create_realm();
        let global = cx.global_object();
        let print = cx.native_function(&PRINT);
        cx.define_value(global, "print", Value::object(print), ATTR_HIDDEN);
        let count = sources.len();
        for (index, (name, source)) in sources.iter().enumerate() {
            let compiled = if module {
                compile_module(source)
            } else {
                compile_script(source)
            };
            let script = match compiled {
                Ok(script) => script,
                Err(error) => {
                    eprintln!("{name}: SyntaxError: {error}");
                    status = 1;
                    break;
                }
            };
            if dump {
                print!("{}", script.code().disassemble());
                continue;
            }
            if module {
                let key = normalize(Path::new(name)).to_string_lossy().into_owned();
                let result = cx
                    .load_module(&key, &script, realm)
                    .and_then(|m| cx.evaluate_module(m))
                    .and_then(|promise| cx.run_jobs().map(|()| promise));
                let result = match result {
                    Ok(promise) => match cx.promise_settled(promise) {
                        Some(Err(reason)) => Err(Failure::Thrown(reason)),
                        _ => Ok(()),
                    },
                    Err(failure) => Err(failure),
                };
                if let Err(failure) = result {
                    match failure {
                        Failure::Thrown(value) => {
                            let (constructor, message) = cx.describe_exception(value);
                            eprintln!("{name}: uncaught {constructor}: {message}");
                        }
                        Failure::Terminated(why) => eprintln!("{name}: stopped: {why}"),
                    }
                    status = 1;
                    break;
                }
                continue;
            }
            // The completion value is shown before the jobs the script
            // queued run (promise reactions, async continuations).
            let result = cx
                .run_script(&script, realm)
                .map(|value| {
                    if index + 1 == count && !value.is_undefined() {
                        let text = show(&mut cx, value);
                        println!("{text}");
                    }
                })
                .and_then(|()| cx.run_jobs());
            match result {
                Ok(()) => {}
                Err(Failure::Thrown(value)) => {
                    let (constructor, message) = cx.describe_exception(value);
                    eprintln!("{name}: uncaught {constructor}: {message}");
                    status = 1;
                    break;
                }
                Err(Failure::Terminated(why)) => {
                    eprintln!("{name}: stopped: {why}");
                    status = 1;
                    break;
                }
            }
        }
    }
    if stats {
        eprintln!(
            "{:.3} s, heap {} bytes, {} collections",
            started.elapsed().as_secs_f64(),
            agent.heap_bytes(),
            agent.collections()
        );
    }
    std::process::exit(status);
}
