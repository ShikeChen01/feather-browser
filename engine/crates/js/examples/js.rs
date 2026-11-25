//! Runs JavaScript with the interpreter, for trying things out.
//!
//! ```text
//! cargo run -p feather-js --example js --target-dir target/js -- [options] <file.js | -e code> ...
//!
//! --dump         print the bytecode instead of running
//! --stress       collect garbage at every opportunity
//! --stats        print time, heap size and collections afterwards
//! --budget <n>   stop after n loop iterations and calls
//! ```
//!
//! The scripts run in one realm, in order. `print(x)` writes a line. The
//! completion value of the last script is printed.

use feather_js::{
    ATTR_HIDDEN, Agent, Args, Cx, Failure, JsResult, Limits, NativeSpec, NoHost, Value,
    compile_script,
};
use std::time::Instant;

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
    let (mut dump, mut stress, mut stats) = (false, false, false);
    let mut budget = None;
    let mut words = std::env::args().skip(1);
    while let Some(word) = words.next() {
        match word.as_str() {
            "--dump" => dump = true,
            "--stress" => stress = true,
            "--stats" => stats = true,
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
    let mut host = NoHost;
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
            let script = match compile_script(source) {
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
            match cx.run_script(&script, realm) {
                Ok(value) => {
                    if index + 1 == count && !value.is_undefined() {
                        let text = show(&mut cx, value);
                        println!("{text}");
                    }
                }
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
