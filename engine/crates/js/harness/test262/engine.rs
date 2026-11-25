//! What the runner asks of a JavaScript engine, and the one engine that
//! exists today: the parser on its own.
//!
//! The runner prepares a [`Scenario`] (one test in one mode), hands it to
//! [`Engine::run`] and compares the [`Outcome`] with what the test's
//! metadata expects (`judge` in `runner.rs`). An engine knows nothing about
//! test262: it evaluates harness files and a source text in a fresh realm and
//! says how that ended. The interpreter becomes the second implementation.

use super::meta::Phase;
use feather_js::SourceKind;
use std::path::Path;
use std::time::Duration;

/// A harness file (`harness/assert.js`, ...) to evaluate as a sloppy script
/// in the global scope of the test's realm before the test itself.
#[derive(Clone, Copy, Debug)]
pub struct HarnessFile<'a> {
    /// Name as written in `includes`, such as `propertyHelper.js`. Stable, so
    /// an engine may cache the compiled script under it.
    pub name: &'a str,
    pub source: &'a str,
}

/// Bounds an engine must keep to, so that one test cannot stall or exhaust
/// the run. The parse-only engine has its own (`MAX_NESTING_DEPTH`).
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    /// Wall-clock time for the whole scenario, pending jobs included.
    pub time: Duration,
    /// Bytes of JavaScript heap.
    pub heap_bytes: usize,
}

impl Default for Limits {
    fn default() -> Limits {
        Limits {
            time: Duration::from_secs(10),
            heap_bytes: 256 * 1024 * 1024,
        }
    }
}

/// One test in one mode.
#[derive(Clone, Copy, Debug)]
pub struct Scenario<'a> {
    /// Path below the suite's `test/` folder, with forward slashes.
    pub name: &'a str,
    /// The test file. Module specifiers (`./x.js`) name files beside it.
    pub file: &'a Path,
    /// The text to evaluate: the file's content, after `"use strict";\n` in
    /// the strict run.
    pub source: &'a str,
    /// Script or module goal.
    pub goal: SourceKind,
    /// The strict run of a script (modules are strict by themselves).
    pub strict: bool,
    /// To evaluate first, in this order. Empty for `raw` tests.
    pub harness: &'a [HarnessFile<'a>],
    /// The test finishes when it calls `print`; keep running jobs until then.
    pub is_async: bool,
    /// [[CanBlock]] of the agent the test wants (`CanBlockIsFalse` clears it).
    pub can_block: bool,
    pub limits: Limits,
}

/// What the runner provides to the realm of a test: the host-defined parts
/// of `INTERPRETING.md`.
pub trait Host {
    /// The `print` function: `text` is the string value of its argument.
    fn print(&mut self, text: &str);

    /// HostLoadImportedModule: the content of the file `specifier` names,
    /// relative to the folder of the file `referrer`. `None` if it does not
    /// exist or is not UTF-8.
    fn load(&mut self, referrer: &Path, specifier: &str) -> Option<String>;
}

/// How a scenario ended.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Outcome {
    /// Every phase the engine carries out finished without an uncaught
    /// exception. For an `async` test the runner then looks at what was
    /// printed.
    Completed,
    /// An exception was not caught.
    Threw {
        /// Where: a syntax or early error is `Parse` when it is in the test
        /// source, `Resolution` when it is in an imported module.
        phase: Phase,
        /// Name of the error's constructor (`SyntaxError`), or empty if the
        /// thrown value is not an object with one.
        constructor: String,
        /// The error's message, for the failure listing.
        message: String,
    },
    /// The engine stopped the test because it went over a limit.
    LimitExceeded(String),
}

/// A JavaScript engine under test.
pub trait Engine: Sync {
    /// Short name, used in the report and in result file names.
    fn name(&self) -> &'static str;

    /// The last phase this engine carries out. A test whose expected error
    /// belongs to a later phase passes if the engine gets that far cleanly.
    fn last_phase(&self) -> Phase;

    /// Features (as tagged in test metadata) the engine does not attempt.
    /// Tests that need one are reported as skipped, not as failed.
    fn unsupported_features(&self) -> &[&str] {
        &[]
    }

    /// Runs one scenario in a realm of its own. Must not panic; the runner
    /// counts a panic as a crash of that scenario and carries on.
    fn run(&self, scenario: &Scenario<'_>, host: &mut dyn Host) -> Outcome;
}

/// The parser alone: every test is parsed and checked for early errors,
/// nothing is evaluated and imported modules are not looked at.
pub struct ParseOnly;

impl Engine for ParseOnly {
    fn name(&self) -> &'static str {
        "parse-only"
    }

    fn last_phase(&self) -> Phase {
        Phase::Parse
    }

    fn run(&self, scenario: &Scenario<'_>, _host: &mut dyn Host) -> Outcome {
        // Harness files are the same for every test; the runner checks once
        // that each of them parses and reports it separately.
        match feather_js::parse(scenario.source, scenario.goal) {
            Ok(_) => Outcome::Completed,
            Err(errors) => Outcome::Threw {
                phase: Phase::Parse,
                constructor: "SyntaxError".to_string(),
                message: errors
                    .first()
                    .map(|e| format!("{} at {}..{}", e.message, e.span.start, e.span.end))
                    .unwrap_or_default(),
            },
        }
    }
}
