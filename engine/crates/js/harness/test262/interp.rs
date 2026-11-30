//! The interpreter as an engine under test: a fresh agent and realm per
//! scenario, the host-defined functions of `INTERPRETING.md` (`print`,
//! `$262`), and the translation of how a run ended into an [`Outcome`].
//!
//! Everything here goes through the public native interface of
//! `feather_js`, like any embedder.

use super::engine::{Engine, Host, Outcome, Scenario};
use super::meta::Phase;
use feather_js::{
    ATTR_HIDDEN, Agent, Args, CompileError, Cx, Failure, JsResult, Limits, NativeSpec, Script,
    SourceKind, Termination, Value, compile_module, compile_script,
};
use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;
use std::time::Instant;

/// The interpreter. With `stress` the collector runs at every instruction
/// boundary that follows an allocation; with `incremental` too, each of
/// those runs is a tiny slice of incremental marking (which tests the
/// write barrier).
pub struct Interp {
    pub stress: bool,
    pub incremental: bool,
}

/// What the host functions need: what was printed; where the test file
/// is, for the modules it imports.
#[derive(Default)]
struct TestHost {
    printed: Vec<String>,
    file: PathBuf,
}

/// `path` without `.` and `..` components.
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

impl feather_js::Host for TestHost {
    fn as_any(&mut self) -> &mut dyn std::any::Any {
        self
    }

    /// A module key is the normalized path of its file; a specifier is a
    /// path relative to the importing file (the test file for a script).
    fn resolve_module(&mut self, referrer: Option<&str>, specifier: &str) -> Result<String, String> {
        let from = match referrer {
            Some(key) => PathBuf::from(key),
            None => self.file.clone(),
        };
        let dir = from.parent().unwrap_or(Path::new("."));
        Ok(normalize(&dir.join(specifier)).to_string_lossy().into_owned())
    }

    fn fetch_module(&mut self, key: &str) -> Result<String, String> {
        std::fs::read_to_string(key).map_err(|e| format!("Cannot load module '{key}': {e}"))
    }
}

/// Harness files are the same for every test: compile each once.
static HARNESS: Mutex<Option<HashMap<String, Result<Script, String>>>> = Mutex::new(None);

fn harness_script(name: &str, source: &str) -> Result<Script, String> {
    let mut guard = match HARNESS.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    let cache = guard.get_or_insert_with(HashMap::new);
    if let Some(known) = cache.get(name) {
        return known.clone();
    }
    let compiled = compile_script(source).map_err(|e| e.to_string());
    cache.insert(name.to_string(), compiled.clone());
    compiled
}

fn print(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let text = cx.to_rust_string(args.get(cx, 0))?;
    if let Some(host) = cx.host.as_any().downcast_mut::<TestHost>() {
        host.printed.push(text);
    }
    Ok(Value::UNDEFINED)
}

fn create_realm(cx: &mut Cx<'_>, _this: Value, _args: Args) -> JsResult<Value> {
    let realm = cx.create_realm();
    Ok(install(cx, realm))
}

fn eval_script(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let source = cx.to_rust_string(args.get(cx, 0))?;
    let realm = cx.current_realm();
    cx.eval_script_nested(&source, realm)
}

fn gc(cx: &mut Cx<'_>, _this: Value, _args: Args) -> JsResult<Value> {
    cx.collect();
    Ok(Value::UNDEFINED)
}

fn detach_array_buffer(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let buffer = args.get(cx, 0);
    cx.detach_array_buffer(buffer)?;
    Ok(Value::NULL)
}

static PRINT: NativeSpec = NativeSpec::function("print", 1, print);
static HOST_262: &[NativeSpec] = &[
    NativeSpec::function("createRealm", 0, create_realm),
    NativeSpec::function("detachArrayBuffer", 1, detach_array_buffer),
    NativeSpec::function("evalScript", 1, eval_script),
    NativeSpec::function("gc", 0, gc),
];

/// Defines `print` and `$262` in `realm` and returns its `$262`.
fn install(cx: &mut Cx<'_>, realm: feather_js::RealmId) -> Value {
    cx.in_realm(realm, |cx| {
        let global = cx.global_object();
        let print = cx.native_function(&PRINT);
        cx.define_value(global, "print", Value::object(print), ATTR_HIDDEN);
        let host = cx.new_object();
        cx.define_functions(host, HOST_262);
        cx.define_value(host, "global", Value::object(global), ATTR_HIDDEN);
        cx.define_value(global, "$262", Value::object(host), ATTR_HIDDEN);
        Value::object(host)
    })
}

fn threw(cx: &mut Cx<'_>, value: Value, context: &str) -> Outcome {
    let (constructor, message) = cx.describe_exception(value);
    Outcome::Threw {
        phase: Phase::Runtime,
        constructor,
        message: format!("{context}{message}"),
    }
}

fn failed(cx: &mut Cx<'_>, failure: Failure, context: &str) -> Outcome {
    match failure {
        Failure::Thrown(value) => threw(cx, value, context),
        Failure::Terminated(why) => Outcome::LimitExceeded(match why {
            Termination::Internal(what) => format!("internal error: {what}"),
            other => other.to_string(),
        }),
    }
}

impl Engine for Interp {
    fn name(&self) -> &'static str {
        if self.incremental {
            "interp-istress"
        } else if self.stress {
            "interp-stress"
        } else {
            "interp"
        }
    }

    fn last_phase(&self) -> Phase {
        Phase::Runtime
    }

    fn run(&self, scenario: &Scenario<'_>, host: &mut dyn Host) -> Outcome {
        let is_module = scenario.goal == SourceKind::Module;
        // Compile first: a syntax error is reported before anything runs.
        let compiled = if is_module {
            compile_module(scenario.source)
        } else {
            compile_script(scenario.source)
        };
        let script = match compiled {
            Ok(script) => script,
            Err(CompileError::Syntax(error)) => {
                return Outcome::Threw {
                    phase: Phase::Parse,
                    constructor: "SyntaxError".to_string(),
                    message: format!(
                        "{} at {}..{}",
                        error.message, error.span.start, error.span.end
                    ),
                };
            }
            Err(CompileError::Limit(what)) => return Outcome::LimitExceeded(what),
        };
        let mut agent = Agent::new(Limits {
            heap_bytes: scenario.limits.heap_bytes,
            ..Limits::default()
        });
        agent.set_deadline(Some(Instant::now() + scenario.limits.time));
        agent.set_gc_stress(self.stress);
        if self.incremental {
            agent.set_gc_stress_incremental(true);
        }
        agent.set_can_block(scenario.can_block);
        let mut test_host = TestHost {
            printed: Vec::new(),
            file: normalize(scenario.file),
        };
        let key = test_host.file.to_string_lossy().into_owned();
        let outcome = {
            let mut cx = agent.cx(&mut test_host);
            let realm = cx.create_realm();
            install(&mut cx, realm);
            let mut outcome = None;
            for file in scenario.harness {
                let result = match harness_script(file.name, file.source) {
                    Ok(compiled) => cx.run_script(&compiled, realm),
                    Err(message) => {
                        outcome = Some(Outcome::LimitExceeded(format!(
                            "harness file {} does not compile: {message}",
                            file.name
                        )));
                        break;
                    }
                };
                if let Err(failure) = result {
                    let context = format!("in harness file {}: ", file.name);
                    outcome = Some(failed(&mut cx, failure, &context));
                    break;
                }
            }
            match outcome {
                Some(outcome) => outcome,
                // A module is loaded and linked (errors of the resolution
                // phase), then evaluated; the promise of its evaluation
                // tells how that ended once the jobs have run.
                None if is_module => match cx.load_module(&key, &script, realm) {
                    Err(Failure::Thrown(value)) => {
                        let (constructor, message) = cx.describe_exception(value);
                        Outcome::Threw {
                            phase: Phase::Resolution,
                            constructor,
                            message,
                        }
                    }
                    Err(failure) => failed(&mut cx, failure, ""),
                    Ok(module) => match cx.evaluate_module(module) {
                        Err(failure) => failed(&mut cx, failure, ""),
                        // The module record keeps the promise alive.
                        Ok(promise) => {
                            match cx.run_jobs() {
                                Err(failure) => failed(&mut cx, failure, ""),
                                Ok(()) => {
                                    match cx.promise_settled(promise) {
                                        Some(Err(reason)) => threw(&mut cx, reason, ""),
                                        _ => Outcome::Completed,
                                    }
                                }
                            }
                        }
                    },
                },
                // After the script, the jobs it queued (promise reactions,
                // async continuations) run until none is left; an `async`
                // test reports its result from one of them.
                None => match cx.run_script(&script, realm).and_then(|_| cx.run_jobs()) {
                    Ok(()) => Outcome::Completed,
                    Err(failure) => failed(&mut cx, failure, ""),
                },
            }
        };
        for line in &test_host.printed {
            host.print(line);
        }
        outcome
    }
}
