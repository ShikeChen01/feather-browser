//! Finds the tests of a test262 checkout, runs each in the modes its
//! metadata asks for, and judges the outcomes.

use super::engine::{Engine, HarnessFile, Host, Limits, Outcome, Scenario};
use super::meta::{Metadata, Phase};
use feather_js::SourceKind;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

/// The directive the strict run puts in front of a test (`INTERPRETING.md`,
/// "Strict Mode").
pub const STRICT_PROLOGUE: &str = "\"use strict\";\n";

/// Harness files every test gets, unless it is `raw`.
pub const ALWAYS_INCLUDED: [&str; 2] = ["assert.js", "sta.js"];
/// The additional harness file of `async` tests.
pub const ASYNC_INCLUDE: &str = "doneprintHandle.js";

/// Files that hold CR LF line endings in the suite's repository at the
/// pinned commit (`git ls-files --eol` says `i/crlf`). When git converted the
/// checkout to CR LF (see [`Suite::crlf_checkout`]) these cannot be told
/// from converted files by their content, so they are named here.
const CRLF_IN_REPOSITORY: [&str; 11] = [
    "test/built-ins/Error/prototype/toString/tostring-get-throws.js",
    "test/built-ins/Function/prototype/toString/line-terminator-normalisation-CR-LF.js",
    "test/built-ins/String/prototype/lastIndexOf/not-a-substring.js",
    "test/language/expressions/arrow-function/arrow/binding-tests-1.js",
    "test/language/expressions/arrow-function/arrow/binding-tests-2.js",
    "test/language/expressions/arrow-function/arrow/binding-tests-3.js",
    "test/language/expressions/arrow-function/arrow/capturing-closure-variables-1.js",
    "test/language/expressions/arrow-function/arrow/capturing-closure-variables-2.js",
    "test/language/expressions/arrow-function/arrow/concisebody-lookahead-assignmentexpression-1.js",
    "test/language/expressions/arrow-function/arrow/concisebody-lookahead-assignmentexpression-2.js",
    "test/language/statements/using/syntax/using-for-statement.js",
];

/// A test262 checkout.
pub struct Suite {
    pub root: PathBuf,
    /// Commit of the checkout, or `unknown`.
    pub commit: String,
    /// The working tree has CR LF where the repository has LF, because git
    /// checked it out with `core.autocrlf=true` (the default of Git for
    /// Windows). The runner undoes that when it reads a file, since some
    /// tests depend on their line terminators.
    pub crlf_checkout: bool,
    /// Every file below `harness/`, by the name `includes` uses.
    harness: BTreeMap<String, String>,
}

impl Suite {
    /// `engine/conformance/test262`, where `conformance/fetch.mjs` puts it.
    pub fn default_dir() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance/test262")
    }

    pub fn open(root: &Path) -> Result<Suite, String> {
        let probe = root.join("harness").join("assert.js");
        let assert_js = std::fs::read(&probe)
            .map_err(|e| format!("{} is not a test262 checkout: {e}", root.display()))?;
        let mut suite = Suite {
            root: root.to_path_buf(),
            commit: read_commit(root),
            // In the repository this file has no carriage return at all.
            crlf_checkout: assert_js.windows(2).any(|w| w == b"\r\n"),
            harness: BTreeMap::new(),
        };
        let mut names = Vec::new();
        walk(&root.join("harness"), "", &mut names)?;
        for name in names {
            if !name.ends_with(".js") {
                continue;
            }
            let (text, _) = suite.read(&format!("harness/{name}"))?;
            suite.harness.insert(name, text);
        }
        Ok(suite)
    }

    /// Reads a file of the suite as text. `relative` is its path below the
    /// root, with forward slashes. The flag tells whether the bytes were
    /// valid UTF-8 (if not, the bad sequences became U+FFFD).
    pub fn read(&self, relative: &str) -> Result<(String, bool), String> {
        let path = self.root.join(relative);
        let bytes = std::fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        let (text, valid) = match String::from_utf8(bytes) {
            Ok(text) => (text, true),
            Err(error) => (
                String::from_utf8_lossy(error.as_bytes()).into_owned(),
                false,
            ),
        };
        if self.crlf_checkout && !CRLF_IN_REPOSITORY.contains(&relative) {
            return Ok((undo_autocrlf(text), valid));
        }
        Ok((text, valid))
    }

    /// The harness file `name` (`assert.js`, `sm/non262.js`).
    pub fn harness_file(&self, name: &str) -> Option<&str> {
        self.harness.get(name).map(String::as_str)
    }

    /// Names of all harness files, sorted.
    pub fn harness_names(&self) -> impl Iterator<Item = &str> {
        self.harness.keys().map(String::as_str)
    }

    /// Every test: the `.js` files below `test/` that are not fixtures, as
    /// paths below `test/` with forward slashes, sorted.
    pub fn tests(&self) -> Result<Vec<String>, String> {
        let mut names = Vec::new();
        walk(&self.root.join("test"), "", &mut names)?;
        names.retain(|name| name.ends_with(".js") && !name.contains("_FIXTURE"));
        names.sort();
        Ok(names)
    }
}

/// Collects the files below `dir` as `prefix`-relative names.
fn walk(dir: &Path, prefix: &str, out: &mut Vec<String>) -> Result<(), String> {
    let entries = std::fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("{}: {e}", dir.display()))?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let relative = if prefix.is_empty() {
            name
        } else {
            format!("{prefix}/{name}")
        };
        let kind = entry
            .file_type()
            .map_err(|e| format!("{}: {e}", entry.path().display()))?;
        if kind.is_dir() {
            walk(&entry.path(), &relative, out)?;
        } else {
            out.push(relative);
        }
    }
    Ok(())
}

/// The commit a checkout is at, from `.git/HEAD` (detached, as
/// `conformance/fetch.mjs` leaves it) or the branch it names.
fn read_commit(root: &Path) -> String {
    let git = root.join(".git");
    let head = std::fs::read_to_string(git.join("HEAD")).unwrap_or_default();
    let head = head.trim();
    let commit = match head.strip_prefix("ref: ") {
        Some(reference) => std::fs::read_to_string(git.join(reference)).unwrap_or_default(),
        None => head.to_string(),
    };
    let commit = commit.trim();
    if commit.len() >= 7 && commit.bytes().all(|b| b.is_ascii_hexdigit()) {
        commit.to_string()
    } else {
        "unknown".to_string()
    }
}

/// Reverses git's LF to CR LF conversion. Git converts a file only if it has
/// no carriage return at all, so a converted file has CR LF everywhere and
/// neither a lone CR nor a lone LF; any other file is returned unchanged.
pub fn undo_autocrlf(text: String) -> String {
    let bytes = text.as_bytes();
    let mut pairs = 0usize;
    for (at, &byte) in bytes.iter().enumerate() {
        match byte {
            b'\r' if bytes.get(at + 1) == Some(&b'\n') => pairs += 1,
            b'\r' => return text,
            b'\n' if at == 0 || bytes[at - 1] != b'\r' => return text,
            _ => {}
        }
    }
    if pairs == 0 {
        text
    } else {
        text.replace("\r\n", "\n")
    }
}

/// The mode of one run of a test.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Mode {
    /// As a script, unmodified.
    Sloppy,
    /// As a script, after the `"use strict"` directive.
    Strict,
    /// As a module.
    Module,
    /// As a script, unmodified and without the harness.
    Raw,
}

impl Mode {
    pub fn name(self) -> &'static str {
        match self {
            Mode::Sloppy => "sloppy",
            Mode::Strict => "strict",
            Mode::Module => "module",
            Mode::Raw => "raw",
        }
    }
}

/// The runs a test's flags ask for (`INTERPRETING.md`, "Strict Mode" and
/// "flags"). `module` decides the goal; a test that is `raw` as well is
/// still a module, only without the harness files.
pub fn modes_of(meta: &Metadata) -> &'static [Mode] {
    let flags = &meta.flags;
    if flags.module {
        &[Mode::Module]
    } else if flags.raw {
        &[Mode::Raw]
    } else if flags.only_strict {
        &[Mode::Strict]
    } else if flags.no_strict {
        &[Mode::Sloppy]
    } else {
        &[Mode::Sloppy, Mode::Strict]
    }
}

/// Why a run did not pass.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Failure {
    pub expected: String,
    pub got: String,
    /// The engine panicked.
    pub crash: bool,
}

/// Compares how a run ended with what the test's metadata expects.
///
/// `last_phase` is how far the engine goes. An error expected in a later
/// phase cannot be observed, so such a test passes when the engine finishes
/// its own phases cleanly: with a parse-only engine a `negative.phase:
/// parse` test must be rejected and every other test must parse.
pub fn judge(
    meta: &Metadata,
    last_phase: Phase,
    outcome: &Outcome,
    printed: &[String],
) -> Result<(), Failure> {
    let fail = |expected: String, got: String| {
        Err(Failure {
            expected,
            got,
            crash: false,
        })
    };
    let describe = |outcome: &Outcome| match outcome {
        Outcome::Completed if last_phase == Phase::Parse => "parsed without error".to_string(),
        Outcome::Completed => "completed without error".to_string(),
        Outcome::Threw {
            phase,
            constructor,
            message,
        } => {
            let name = if constructor.is_empty() {
                "a value that is not an error"
            } else {
                constructor
            };
            format!("{name} in the {} phase: {message}", phase.name())
        }
        Outcome::LimitExceeded(what) => format!("stopped: {what}"),
    };
    if let Outcome::LimitExceeded(_) = outcome {
        return fail("to finish within the limits".to_string(), describe(outcome));
    }
    match &meta.negative {
        Some(negative) if negative.phase <= last_phase => {
            let expected = format!(
                "{} in the {} phase",
                negative.error_type,
                negative.phase.name()
            );
            match outcome {
                Outcome::Threw {
                    phase, constructor, ..
                } if *phase == negative.phase && *constructor == negative.error_type => Ok(()),
                _ => fail(expected, describe(outcome)),
            }
        }
        // Negative in a phase the engine does not reach, or not negative.
        negative => {
            let expected = match negative {
                Some(n) => format!(
                    "no error before the {} phase ({} expected there)",
                    n.phase.name(),
                    n.error_type
                ),
                None => "no error".to_string(),
            };
            if *outcome != Outcome::Completed {
                return fail(expected, describe(outcome));
            }
            if negative.is_none() && meta.flags.is_async && last_phase == Phase::Runtime {
                return judge_async(printed);
            }
            Ok(())
        }
    }
}

/// The protocol of `async` tests: success is `Test262:AsyncTestComplete`
/// printed, failure is a line starting with `Test262:AsyncTestFailure:`.
fn judge_async(printed: &[String]) -> Result<(), Failure> {
    let expected = "print('Test262:AsyncTestComplete')".to_string();
    if let Some(line) = printed
        .iter()
        .find(|line| line.starts_with("Test262:AsyncTestFailure:"))
    {
        return Err(Failure {
            expected,
            got: line.clone(),
            crash: false,
        });
    }
    if printed.iter().any(|l| l == "Test262:AsyncTestComplete") {
        return Ok(());
    }
    Err(Failure {
        expected,
        got: "the test ended without reporting".to_string(),
        crash: false,
    })
}

/// What happened to one test.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Status {
    /// Every run passed.
    Pass,
    /// At least one run failed; each failing mode with its reason.
    Fail(Vec<(Mode, Failure)>),
    /// Not run, and why.
    Skip(String),
}

#[derive(Clone, Debug)]
pub struct TestResult {
    /// Path below `test/`.
    pub name: String,
    pub features: Vec<String>,
    /// Number of runs (modes) carried out.
    pub runs: usize,
    pub status: Status,
    /// What the metadata reader did not understand in this file.
    pub metadata_problems: Vec<String>,
}

/// Which tests to run and how.
#[derive(Clone, Debug, Default)]
pub struct Options {
    /// Keep tests whose path below `test/` starts with one of these.
    /// Empty: all.
    pub paths: Vec<String>,
    /// Keep tests whose path contains every one of these.
    pub grep: Vec<String>,
    /// Keep tests tagged with one of these features. Empty: all.
    pub features: Vec<String>,
    /// Skip tests tagged with one of these features.
    pub skip_features: Vec<String>,
    /// Worker threads; 0 picks the number of processors.
    pub threads: usize,
    pub limits: Limits,
}

impl Options {
    fn selects_path(&self, name: &str) -> bool {
        (self.paths.is_empty() || self.paths.iter().any(|p| name.starts_with(p.as_str())))
            && self.grep.iter().all(|g| name.contains(g.as_str()))
    }
}

/// The outcome of a whole run.
pub struct Run {
    pub engine: &'static str,
    pub last_phase: Phase,
    pub commit: String,
    pub crlf_checkout: bool,
    /// One entry per selected test, sorted by name.
    pub results: Vec<TestResult>,
    /// Each harness file and, if it does not parse as a script, why.
    pub harness: Vec<(String, Option<String>)>,
    pub elapsed: Duration,
}

/// Runs the selected tests of `suite` on `engine`.
pub fn run(suite: &Suite, engine: &dyn Engine, options: &Options) -> Result<Run, String> {
    let started = Instant::now();
    let names: Vec<String> = suite
        .tests()?
        .into_iter()
        .filter(|name| options.selects_path(name))
        .collect();

    let harness = suite
        .harness_names()
        .map(|name| {
            let source = suite.harness_file(name).unwrap_or("");
            let error = feather_js::parse_script(source)
                .err()
                .and_then(|errors| errors.into_iter().next())
                .map(|e| e.to_string());
            (name.to_string(), error)
        })
        .collect();

    let threads = match options.threads {
        0 => std::thread::available_parallelism().map_or(4, |n| n.get()),
        n => n,
    };
    let next = AtomicUsize::new(0);
    let work = || {
        let mut done = Vec::new();
        loop {
            let index = next.fetch_add(1, Ordering::Relaxed);
            let Some(name) = names.get(index) else { break };
            if let Some(result) = run_test(suite, engine, options, name) {
                done.push((index, result));
            }
        }
        done
    };
    let mut indexed = std::thread::scope(|scope| {
        let mut workers = Vec::new();
        for id in 1..threads {
            let spawned = std::thread::Builder::new()
                .name(format!("test262-{id}"))
                .stack_size(8 * 1024 * 1024)
                .spawn_scoped(scope, work);
            // If a thread cannot be started the others do its share.
            if let Ok(handle) = spawned {
                workers.push(handle);
            }
        }
        let mut all = work();
        for worker in workers {
            if let Ok(part) = worker.join() {
                all.extend(part);
            }
        }
        all
    });
    indexed.sort_by_key(|(index, _)| *index);

    Ok(Run {
        engine: engine.name(),
        last_phase: engine.last_phase(),
        commit: suite.commit.clone(),
        crlf_checkout: suite.crlf_checkout,
        results: indexed.into_iter().map(|(_, result)| result).collect(),
        harness,
        elapsed: started.elapsed(),
    })
}

struct TestHost<'a> {
    suite: &'a Suite,
    printed: Vec<String>,
}

impl Host for TestHost<'_> {
    fn print(&mut self, text: &str) {
        self.printed.push(text.to_string());
    }

    fn load(&mut self, referrer: &Path, specifier: &str) -> Option<String> {
        let file = referrer.parent()?.join(specifier);
        let relative = file.strip_prefix(&self.suite.root).ok()?;
        let relative = relative
            .components()
            .filter_map(|c| match c {
                std::path::Component::Normal(part) => part.to_str(),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("/");
        match self.suite.read(&relative) {
            Ok((text, true)) => Some(text),
            _ => None,
        }
    }
}

/// Runs one test in each of its modes. `None` if the feature filter of
/// `options` leaves the test out.
fn run_test(
    suite: &Suite,
    engine: &dyn Engine,
    options: &Options,
    name: &str,
) -> Option<TestResult> {
    let relative = format!("test/{name}");
    let (source, valid_utf8) = match suite.read(&relative) {
        Ok(read) => read,
        Err(error) => {
            return Some(TestResult {
                name: name.to_string(),
                features: Vec::new(),
                runs: 0,
                status: Status::Fail(vec![(
                    Mode::Sloppy,
                    Failure {
                        expected: "a readable file".to_string(),
                        got: error,
                        crash: false,
                    },
                )]),
                metadata_problems: Vec::new(),
            });
        }
    };
    let mut meta = Metadata::of_source(&source);
    if !valid_utf8 {
        meta.problems.push("the file is not UTF-8".to_string());
    }
    let tagged = |list: &[String]| list.iter().any(|f| meta.features.contains(f));
    if !options.features.is_empty() && !tagged(&options.features) {
        return None;
    }

    let mut result = TestResult {
        name: name.to_string(),
        features: meta.features.clone(),
        runs: 0,
        status: Status::Pass,
        metadata_problems: std::mem::take(&mut meta.problems),
    };
    let unsupported = engine
        .unsupported_features()
        .iter()
        .find(|f| meta.features.iter().any(|have| have == *f));
    if let Some(feature) = unsupported {
        result.status = Status::Skip(format!("the engine does not support {feature}"));
        return Some(result);
    }
    if let Some(feature) = options
        .skip_features
        .iter()
        .find(|f| meta.features.contains(f))
    {
        result.status = Status::Skip(format!("--skip-feature {feature}"));
        return Some(result);
    }

    // The harness files, in the order INTERPRETING.md prescribes.
    let mut harness = Vec::new();
    let mut missing = None;
    if !meta.flags.raw {
        let mut wanted: Vec<&str> = ALWAYS_INCLUDED.to_vec();
        if meta.flags.is_async {
            wanted.push(ASYNC_INCLUDE);
        }
        wanted.extend(meta.includes.iter().map(String::as_str));
        for include in wanted {
            match suite.harness_file(include) {
                Some(source) => harness.push(HarnessFile {
                    name: include,
                    source,
                }),
                None => missing = Some(include.to_string()),
            }
        }
    }

    let file = suite.root.join(&relative);
    let mut failures = Vec::new();
    for &mode in modes_of(&meta) {
        result.runs += 1;
        if let Some(include) = &missing {
            failures.push((
                mode,
                Failure {
                    expected: "every included harness file to exist".to_string(),
                    got: format!("harness/{include} is missing"),
                    crash: false,
                },
            ));
            continue;
        }
        let strict_source;
        let text = if mode == Mode::Strict {
            strict_source = format!("{STRICT_PROLOGUE}{source}");
            strict_source.as_str()
        } else {
            source.as_str()
        };
        let scenario = Scenario {
            name,
            file: &file,
            source: text,
            goal: if mode == Mode::Module {
                SourceKind::Module
            } else {
                SourceKind::Script
            },
            strict: mode == Mode::Strict,
            harness: &harness,
            is_async: meta.flags.is_async,
            can_block: !meta.flags.can_block_is_false,
            limits: options.limits,
        };
        let mut host = TestHost {
            suite,
            printed: Vec::new(),
        };
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            engine.run(&scenario, &mut host)
        }));
        let verdict = match outcome {
            Ok(outcome) => judge(&meta, engine.last_phase(), &outcome, &host.printed),
            Err(_) => Err(Failure {
                expected: "no panic".to_string(),
                got: "the engine panicked".to_string(),
                crash: true,
            }),
        };
        if let Err(failure) = verdict {
            failures.push((mode, failure));
        }
    }
    if !failures.is_empty() {
        result.status = Status::Fail(failures);
    }
    Some(result)
}
