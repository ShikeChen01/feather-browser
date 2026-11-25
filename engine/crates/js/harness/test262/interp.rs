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
    SourceKind, Termination, Value, compile_script,
};
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Instant;

/// The interpreter. With `stress` the collector runs at every instruction
/// boundary that follows an allocation.
pub struct Interp {
    pub stress: bool,
}

/// What the host functions need: what was printed.
#[derive(Default)]
struct TestHost {
    printed: Vec<String>,
}

impl feather_js::Host for TestHost {
    fn as_any(&mut self) -> &mut dyn std::any::Any {
        self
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

fn detach_array_buffer(cx: &mut Cx<'_>, _this: Value, _args: Args) -> JsResult<Value> {
    Err(cx.type_error("ArrayBuffer is not implemented"))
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
        if self.stress {
            "interp-stress"
        } else {
            "interp"
        }
    }

    fn last_phase(&self) -> Phase {
        Phase::Runtime
    }

    fn run(&self, scenario: &Scenario<'_>, host: &mut dyn Host) -> Outcome {
        if scenario.goal == SourceKind::Module {
            // Modules are not executed yet; their syntax still counts.
            return match feather_js::parse(scenario.source, scenario.goal) {
                Ok(_) => Outcome::LimitExceeded("not supported yet: modules".to_string()),
                Err(errors) => Outcome::Threw {
                    phase: Phase::Parse,
                    constructor: "SyntaxError".to_string(),
                    message: errors
                        .first()
                        .map(|e| e.message.clone())
                        .unwrap_or_default(),
                },
            };
        }
        // Compile first: a syntax error is reported before anything runs.
        let script = match compile_script(scenario.source) {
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
        let mut test_host = TestHost::default();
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
                None => match cx.run_script(&script, realm) {
                    Ok(_) => Outcome::Completed,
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
