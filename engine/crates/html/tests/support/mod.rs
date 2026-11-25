//! Shared by `tests/conformance.rs`, `tests/robustness.rs` and
//! `examples/conformance.rs`: reads the html5lib test files and runs them.

#![allow(dead_code)]

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use feather_html::tokenizer::{SinkResult, State, Token, TokenSink, Tokenizer};
use feather_html::{LineIndex, ParseError, input_stream_errors};
use serde_json::Value;

pub fn conformance_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance")
}

pub fn tokenizer_dir() -> PathBuf {
    conformance_dir().join("html5lib-tests/tokenizer")
}

pub fn tree_dir() -> PathBuf {
    conformance_dir().join("html5lib-tests-tree/tree-construction")
}

/// The files in `dir` with this extension, sorted by name.
pub fn files(dir: &Path, extension: &str) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = fs::read_dir(dir)
        .unwrap_or_else(|e| panic!("cannot read {}: {e}", dir.display()))
        .filter_map(|entry| entry.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x == extension))
        .collect();
    found.sort();
    found
}

pub fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

// ===== tokenizer tests =====

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TestToken {
    Doctype {
        name: Option<String>,
        public_id: Option<String>,
        system_id: Option<String>,
        correctness: bool,
    },
    StartTag {
        name: String,
        attrs: BTreeMap<String, String>,
        self_closing: bool,
    },
    EndTag {
        name: String,
    },
    Comment(String),
    ProcessingInstruction {
        target: String,
        data: String,
    },
    Character(String),
}

/// A sink that records tokens the way the test files write them.
#[derive(Default)]
pub struct Recorder {
    pub tokens: Vec<TestToken>,
    pub errors: Vec<ParseError>,
    pub want_errors: bool,
}

impl TokenSink for Recorder {
    fn process_token(&mut self, token: Token<'_>, _offset: usize) -> SinkResult {
        match token {
            Token::Doctype(d) => self.tokens.push(TestToken::Doctype {
                name: d.name().map(str::to_string),
                public_id: d.public_id().map(str::to_string),
                system_id: d.system_id().map(str::to_string),
                correctness: !d.force_quirks(),
            }),
            Token::StartTag(tag) => self.tokens.push(TestToken::StartTag {
                name: tag.name().to_string(),
                attrs: tag
                    .attributes()
                    .map(|(k, v)| (k.to_string(), v.to_string()))
                    .collect(),
                self_closing: tag.is_self_closing(),
            }),
            Token::EndTag(tag) => self.tokens.push(TestToken::EndTag {
                name: tag.name().to_string(),
            }),
            Token::Comment(data) => self.tokens.push(TestToken::Comment(data.to_string())),
            Token::ProcessingInstruction(pi) => {
                self.tokens.push(TestToken::ProcessingInstruction {
                    target: pi.target().to_string(),
                    data: pi.data().to_string(),
                })
            }
            Token::Characters(data) => {
                if let Some(TestToken::Character(last)) = self.tokens.last_mut() {
                    last.push_str(data);
                } else {
                    self.tokens.push(TestToken::Character(data.to_string()));
                }
            }
            Token::Eof => {}
        }
        SinkResult::Continue
    }

    fn wants_parse_errors(&self) -> bool {
        self.want_errors
    }

    fn parse_error(&mut self, error: ParseError) {
        self.errors.push(error);
    }
}

/// Undoes the extra `\uXXXX` escaping of a `doubleEscaped` test. `None` if
/// the result holds a lone surrogate, which a Rust string cannot.
fn unescape(s: &str) -> Option<String> {
    let mut units: Vec<u16> = Vec::new();
    let chars: Vec<char> = s.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '\\' && chars.get(i + 1) == Some(&'u') && i + 6 <= chars.len() {
            let hex: String = chars[i + 2..i + 6].iter().collect();
            if let Ok(unit) = u16::from_str_radix(&hex, 16) {
                units.push(unit);
                i += 6;
                continue;
            }
        }
        let mut buf = [0u16; 2];
        units.extend_from_slice(chars[i].encode_utf16(&mut buf));
        i += 1;
    }
    String::from_utf16(&units).ok()
}

fn expected_string(v: &Value, double_escaped: bool) -> Option<Option<String>> {
    match v {
        Value::Null => Some(None),
        Value::String(s) if double_escaped => Some(Some(unescape(s)?)),
        Value::String(s) => Some(Some(s.clone())),
        _ => None,
    }
}

/// Reads one expected token. `None` if it cannot be represented.
fn expected_token(v: &Value, double_escaped: bool) -> Option<TestToken> {
    let items = v.as_array()?;
    let s = |i: usize| -> Option<String> { expected_string(items.get(i)?, double_escaped)? };
    Some(match items.first()?.as_str()? {
        "DOCTYPE" => TestToken::Doctype {
            name: expected_string(items.get(1)?, double_escaped)?,
            public_id: expected_string(items.get(2)?, double_escaped)?,
            system_id: expected_string(items.get(3)?, double_escaped)?,
            correctness: items.get(4)?.as_bool()?,
        },
        "StartTag" => {
            let mut attrs = BTreeMap::new();
            if let Some(map) = items.get(2).and_then(Value::as_object) {
                for (k, v) in map {
                    let k = if double_escaped {
                        unescape(k)?
                    } else {
                        k.clone()
                    };
                    attrs.insert(k, expected_string(v, double_escaped)??);
                }
            }
            TestToken::StartTag {
                name: s(1)?,
                attrs,
                self_closing: items.get(3).and_then(Value::as_bool).unwrap_or(false),
            }
        }
        "EndTag" => TestToken::EndTag { name: s(1)? },
        "Comment" => TestToken::Comment(s(1)?),
        "ProcessingInstruction" => TestToken::ProcessingInstruction {
            target: s(1)?,
            data: s(2)?,
        },
        "Character" => TestToken::Character(s(1)?),
        _ => return None,
    })
}

fn state_by_name(name: &str) -> Option<State> {
    Some(match name {
        "Data state" => State::Data,
        "PLAINTEXT state" => State::Plaintext,
        "RCDATA state" => State::Rcdata,
        "RAWTEXT state" => State::Rawtext,
        "Script data state" => State::ScriptData,
        "CDATA section state" => State::CdataSection,
        _ => return None,
    })
}

pub type ErrorTriple = (String, usize, usize);

/// Tokenizes `input` and returns the tokens and the errors as
/// `(code, line, col)`, sorted.
pub fn tokenize(
    input: &str,
    state: State,
    last_start_tag: Option<&str>,
) -> (Vec<TestToken>, Vec<ErrorTriple>) {
    let mut recorder = Recorder {
        want_errors: true,
        ..Recorder::default()
    };
    let mut tokenizer = Tokenizer::new(input);
    tokenizer.set_state(state);
    if let Some(tag) = last_start_tag {
        tokenizer.set_last_start_tag(tag);
    }
    tokenizer.run(&mut recorder);
    let mut errors = recorder.errors;
    input_stream_errors(input, |e| errors.push(e));
    errors.sort_by_key(|e| e.offset);
    let mut index = LineIndex::new(input);
    let mut triples: Vec<ErrorTriple> = errors
        .iter()
        .map(|e| {
            let p = index.position(e.offset);
            (e.code.as_str().to_string(), p.line, p.col)
        })
        .collect();
    triples.sort();
    (recorder.tokens, triples)
}

/// Why a case did not pass.
#[derive(Clone, Debug)]
pub struct Failure {
    pub file: String,
    pub description: String,
    pub input: String,
    pub detail: String,
}

#[derive(Default, Debug)]
pub struct FileReport {
    pub file: String,
    pub total: usize,
    pub passed: usize,
    /// Cases whose error list (code, line, column) matched as well.
    pub errors_matched: usize,
    pub failures: Vec<Failure>,
    pub error_mismatches: Vec<Failure>,
    /// Cases left out of `total`.
    pub skipped: usize,
}

/// Runs one tokenizer test file. A case passes when the tokens match for
/// every one of its initial states.
pub fn run_tokenizer_file(path: &Path) -> FileReport {
    let file = file_name(path);
    let text = fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let json: Value = serde_json::from_str(&text).unwrap_or_else(|e| panic!("{file}: {e}"));
    let mut report = FileReport {
        file: file.clone(),
        ..FileReport::default()
    };
    let Some(groups) = json.as_object() else {
        return report;
    };
    for tests in groups.values().filter_map(Value::as_array) {
        for test in tests {
            report.total += 1;
            let description = test["description"].as_str().unwrap_or("").to_string();
            let double_escaped = test["doubleEscaped"].as_bool().unwrap_or(false);
            let raw_input = test["input"].as_str().unwrap_or("");
            let fail = |detail: String| Failure {
                file: file.clone(),
                description: description.clone(),
                input: raw_input.to_string(),
                detail,
            };
            let input = if double_escaped {
                unescape(raw_input)
            } else {
                Some(raw_input.to_string())
            };
            let expected: Option<Vec<TestToken>> = test["output"]
                .as_array()
                .map(|items| {
                    items
                        .iter()
                        .map(|v| expected_token(v, double_escaped))
                        .collect()
                })
                .unwrap_or(Some(Vec::new()));
            let (Some(input), Some(expected)) = (input, expected) else {
                report.failures.push(fail(
                    "not runnable: the input or output holds a lone surrogate, which &str cannot"
                        .to_string(),
                ));
                continue;
            };
            // The files coalesce character tokens already, but be sure.
            let mut merged: Vec<TestToken> = Vec::new();
            for token in expected {
                match (merged.last_mut(), token) {
                    (Some(TestToken::Character(a)), TestToken::Character(b)) => a.push_str(&b),
                    (_, token) => merged.push(token),
                }
            }
            let mut expected_errors: Vec<ErrorTriple> = test["errors"]
                .as_array()
                .map(|errors| {
                    errors
                        .iter()
                        .map(|e| {
                            (
                                e["code"].as_str().unwrap_or("").to_string(),
                                e["line"].as_u64().unwrap_or(0) as usize,
                                e["col"].as_u64().unwrap_or(0) as usize,
                            )
                        })
                        .collect()
                })
                .unwrap_or_default();
            expected_errors.sort();
            let states: Vec<String> = match test["initialStates"].as_array() {
                Some(names) => names
                    .iter()
                    .filter_map(|n| n.as_str().map(str::to_string))
                    .collect(),
                None => vec!["Data state".to_string()],
            };
            let last_start_tag = test["lastStartTag"].as_str();
            let mut tokens_ok = true;
            let mut errors_ok = true;
            for state_name in &states {
                let Some(state) = state_by_name(state_name) else {
                    tokens_ok = false;
                    report
                        .failures
                        .push(fail(format!("unknown initial state {state_name:?}")));
                    continue;
                };
                let (tokens, errors) = tokenize(&input, state, last_start_tag);
                if tokens != merged {
                    if tokens_ok {
                        report.failures.push(fail(format!(
                            "[{state_name}]\n  expected {merged:?}\n  actual   {tokens:?}"
                        )));
                    }
                    tokens_ok = false;
                }
                if errors != expected_errors {
                    if errors_ok {
                        report.error_mismatches.push(fail(format!(
                            "[{state_name}]\n  expected {expected_errors:?}\n  actual   {errors:?}"
                        )));
                    }
                    errors_ok = false;
                }
            }
            if tokens_ok {
                report.passed += 1;
                if errors_ok {
                    report.errors_matched += 1;
                }
            }
        }
    }
    report
}

pub fn run_tokenizer_suite() -> Vec<FileReport> {
    files(&tokenizer_dir(), "test")
        .iter()
        .map(|p| run_tokenizer_file(p))
        .collect()
}

/// Every input string of the tokenizer suite (for the robustness tests).
pub fn tokenizer_inputs() -> Vec<String> {
    let mut inputs = Vec::new();
    for path in files(&tokenizer_dir(), "test") {
        let Ok(text) = fs::read_to_string(&path) else {
            continue;
        };
        let Ok(json) = serde_json::from_str::<Value>(&text) else {
            continue;
        };
        let Some(groups) = json.as_object() else {
            continue;
        };
        for tests in groups.values().filter_map(Value::as_array) {
            for test in tests {
                let Some(input) = test["input"].as_str() else {
                    continue;
                };
                if test["doubleEscaped"].as_bool().unwrap_or(false)
                    && let Some(unescaped) = unescape(input)
                {
                    inputs.push(unescaped);
                }
                inputs.push(input.to_string());
            }
        }
    }
    inputs
}

// ===== tree-construction tests =====

/// One case of a tree-construction `.dat` file.
#[derive(Clone, Debug, Default)]
pub struct TreeTest {
    /// 1-based line of the `#data` marker.
    pub line: usize,
    pub data: String,
    pub errors: Vec<String>,
    pub new_errors: Vec<String>,
    /// The `#document-fragment` context, e.g. `td` or `svg path`.
    pub fragment_context: Option<String>,
    /// `Some(true)` for `#script-on`, `Some(false)` for `#script-off`.
    pub script: Option<bool>,
    pub expected: String,
}

/// Splits a `.dat` file into its cases.
pub fn parse_dat(text: &str) -> Vec<TreeTest> {
    #[derive(PartialEq)]
    enum Section {
        Description,
        Data,
        Errors,
        NewErrors,
        Fragment,
        Script,
        Document,
    }
    let lines: Vec<&str> = text.split('\n').collect();
    // A case starts at `#data`, or at the `#description` that newer copies
    // of the suite put in front of it.
    let starts: Vec<usize> = (0..lines.len())
        .filter(|&i| {
            (lines[i] == "#data" || lines[i] == "#description")
                && (i == 0 || lines[i - 1].is_empty())
        })
        .collect();
    let mut tests = Vec::new();
    for (n, &start) in starts.iter().enumerate() {
        let end = starts.get(n + 1).copied().unwrap_or(lines.len());
        let mut section = if lines[start] == "#description" {
            Section::Description
        } else {
            Section::Data
        };
        let mut test = TreeTest {
            line: start + 1,
            ..TreeTest::default()
        };
        let mut data: Vec<&str> = Vec::new();
        let mut document: Vec<&str> = Vec::new();
        for &line in &lines[start + 1..end] {
            if section == Section::Document {
                document.push(line);
                continue;
            }
            if section == Section::Description {
                if line == "#data" {
                    section = Section::Data;
                }
                continue;
            }
            if section == Section::Data {
                if line == "#errors" {
                    section = Section::Errors;
                } else {
                    data.push(line);
                }
                continue;
            }
            match line {
                "#new-errors" => section = Section::NewErrors,
                "#document-fragment" => section = Section::Fragment,
                "#script-off" => {
                    test.script = Some(false);
                    section = Section::Script;
                }
                "#script-on" => {
                    test.script = Some(true);
                    section = Section::Script;
                }
                "#document" => section = Section::Document,
                _ => match section {
                    Section::Errors => test.errors.push(line.to_string()),
                    Section::NewErrors => test.new_errors.push(line.to_string()),
                    Section::Fragment => test.fragment_context = Some(line.to_string()),
                    _ => {}
                },
            }
        }
        test.data = data.join("\n");
        test.expected = document.join("\n").trim_end_matches('\n').to_string();
        tests.push(test);
    }
    tests
}

/// Parses a case's input and dumps the tree in the test format, together
/// with the number of parse errors reported.
pub fn run_tree_test(test: &TreeTest, scripting: bool) -> (String, usize) {
    use feather_dom::Namespace;
    use feather_html::{FragmentContext, ParseOptions};
    let options = ParseOptions {
        scripting,
        collect_errors: true,
        ..ParseOptions::default()
    };
    match &test.fragment_context {
        None => {
            let out = feather_html::parse_document_with(&test.data, &options);
            let dump = out.document.to_test_format(out.document.root());
            (dump, out.errors.len())
        }
        Some(context) => {
            let (ns, name) = if let Some(name) = context.strip_prefix("svg ") {
                (Namespace::Svg, name)
            } else if let Some(name) = context.strip_prefix("math ") {
                (Namespace::MathMl, name)
            } else {
                (Namespace::Html, context.as_str())
            };
            let parsed = feather_html::parse_fragment_with(
                &test.data,
                &FragmentContext::new(ns, name),
                &options,
            );
            let dump = parsed.document.to_test_format(parsed.fragment);
            (dump, parsed.errors.len())
        }
    }
}

/// Runs one tree-construction file with the scripting flag off. Cases
/// marked `#script-on` are skipped (counted in `skipped`, not in `total`).
/// `errors_matched` counts the passing cases whose number of parse errors
/// equals the number of lines under `#errors`.
pub fn run_tree_file(path: &Path) -> FileReport {
    let file = file_name(path);
    let text = fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let mut report = FileReport {
        file: file.clone(),
        ..FileReport::default()
    };
    for test in parse_dat(&text) {
        if test.script == Some(true) {
            report.skipped += 1;
            continue;
        }
        report.total += 1;
        let (actual, error_count) = run_tree_test(&test, false);
        if actual == test.expected {
            report.passed += 1;
            if error_count == test.errors.len() {
                report.errors_matched += 1;
            }
        } else {
            report.failures.push(Failure {
                file: file.clone(),
                description: match &test.fragment_context {
                    Some(context) => format!("line {} (fragment in {context})", test.line),
                    None => format!("line {}", test.line),
                },
                input: test.data.clone(),
                detail: format!("expected:\n{}\nactual:\n{}", test.expected, actual),
            });
        }
    }
    report
}

pub fn run_tree_suite() -> Vec<FileReport> {
    run_tree_suite_in(&tree_dir())
}

/// Runs every `.dat` file of a directory: the pinned suite, or another
/// copy of the tree-construction tests.
pub fn run_tree_suite_in(dir: &Path) -> Vec<FileReport> {
    files(dir, "dat").iter().map(|p| run_tree_file(p)).collect()
}

/// The `#script-on` cases of a directory, run with the scripting flag on:
/// how many pass, and how many there are. They are not part of the score
/// (scripts are never run), but the flag's effect on parsing is implemented.
pub fn run_script_on_cases(dir: &Path) -> (usize, usize) {
    let (mut passed, mut total) = (0, 0);
    for path in files(dir, "dat") {
        let Ok(text) = fs::read_to_string(&path) else {
            continue;
        };
        for test in parse_dat(&text) {
            if test.script == Some(true) {
                total += 1;
                if run_tree_test(&test, true).0 == test.expected {
                    passed += 1;
                }
            }
        }
    }
    (passed, total)
}

/// Every case of the tree-construction suite.
pub fn tree_tests() -> Vec<TreeTest> {
    let mut tests = Vec::new();
    for path in files(&tree_dir(), "dat") {
        if let Ok(text) = fs::read_to_string(&path) {
            tests.extend(parse_dat(&text));
        }
    }
    tests
}
