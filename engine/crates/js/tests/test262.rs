//! Tests of the test262 runner itself (`harness/test262`): the front-matter
//! reader, the modes of a test, the verdicts, and a slice of the suite when
//! it is on disk. The whole suite is `examples/test262.rs`; the last test
//! here runs all of it when asked to (`-- --ignored`).

#[path = "../harness/test262/mod.rs"]
mod test262;

use test262::engine::{Engine, Outcome, ParseOnly};
use test262::meta::{Flags, Metadata, Negative, Phase, Yaml, front_matter, parse_yaml};
use test262::report::{self, directory_of};
use test262::runner::{self, Mode, Options, Status, Suite, judge, modes_of, undo_autocrlf};

fn meta(front: &str) -> Metadata {
    let meta = Metadata::of_front_matter(front);
    assert!(meta.problems.is_empty(), "{:?}", meta.problems);
    meta
}

fn scalar(text: &str) -> Yaml {
    Yaml::Scalar(text.to_string())
}

#[test]
fn front_matter_is_found_between_the_markers() {
    let source = "// Copyright\n/*---\ndescription: x\n---*/\nvar a;\n/*---\nnot: this\n---*/";
    assert_eq!(front_matter(source), Some("\ndescription: x\n"));
    assert_eq!(front_matter("var a; /* --- */"), None);
    assert_eq!(front_matter("/*--- never closed"), None);
    let none = Metadata::of_source("var a;");
    assert_eq!(none.problems.len(), 1);
    assert!(none.negative.is_none() && none.includes.is_empty());
}

#[test]
fn reads_a_typical_test() {
    let m = meta(
        "
esid: sec-if-statement
description: >
    using declarations with initialisers in statement positions:
    if ( Expression ) Statement
info: |
    IfStatement :
      if ( Expression ) Statement

    second paragraph
negative:
  phase: parse
  type: SyntaxError
includes: [propertyHelper.js, compareArray.js]
flags: [onlyStrict, async]
features: [explicit-resource-management, Symbol.dispose]
locale: [en-US]
",
    );
    assert_eq!(m.esid, "sec-if-statement");
    assert_eq!(
        m.description,
        "using declarations with initialisers in statement positions: if ( Expression ) Statement"
    );
    assert_eq!(
        m.info,
        "IfStatement :\n  if ( Expression ) Statement\n\nsecond paragraph"
    );
    assert_eq!(
        m.negative,
        Some(Negative {
            phase: Phase::Parse,
            error_type: "SyntaxError".to_string()
        })
    );
    assert_eq!(m.includes, ["propertyHelper.js", "compareArray.js"]);
    assert_eq!(
        m.features,
        ["explicit-resource-management", "Symbol.dispose"]
    );
    assert_eq!(m.locale, ["en-US"]);
    assert_eq!(
        m.flags,
        Flags {
            only_strict: true,
            is_async: true,
            ..Flags::default()
        }
    );
}

#[test]
fn reads_every_flag() {
    let m = meta(
        "flags: [onlyStrict, noStrict, module, raw, async, generated, CanBlockIsFalse, CanBlockIsTrue, non-deterministic]",
    );
    assert_eq!(
        m.flags,
        Flags {
            only_strict: true,
            no_strict: true,
            module: true,
            raw: true,
            is_async: true,
            generated: true,
            can_block_is_false: true,
            can_block_is_true: true,
            non_deterministic: true,
        }
    );
    let unknown = Metadata::of_front_matter("flags: [onlyStrict, sometimes]");
    assert!(unknown.flags.only_strict);
    assert_eq!(unknown.problems, ["unknown flag 'sometimes'"]);
}

#[test]
fn sequences_in_block_and_flow_style() {
    let block = meta("includes:\n  - a.js\n  - 'b c.js'\n  - \"d.js\"\nfeatures:\n- x\n- y\n");
    assert_eq!(block.includes, ["a.js", "b c.js", "d.js"]);
    assert_eq!(block.features, ["x", "y"]);

    // A flow sequence may run over several lines and end with a comma.
    let flow = meta("features: [a,\n    b, 'c, d',\n  e,\n]\nincludes: []\n");
    assert_eq!(flow.features, ["a", "b", "c, d", "e"]);
    assert!(flow.includes.is_empty());

    // A single scalar stands for a list of one.
    assert_eq!(meta("includes: one.js").includes, ["one.js"]);
}

#[test]
fn negative_in_flow_style_and_old_phase_name() {
    let m = meta("negative: {phase: runtime, type: ReferenceError}");
    assert_eq!(
        m.negative,
        Some(Negative {
            phase: Phase::Runtime,
            error_type: "ReferenceError".to_string()
        })
    );
    let m = meta("negative:\n  type: SyntaxError\n  phase: early\n");
    assert_eq!(m.negative.map(|n| n.phase), Some(Phase::Parse));
    let m = meta("negative:\n  phase: resolution\n  type: SyntaxError\n");
    assert_eq!(m.negative.map(|n| n.phase), Some(Phase::Resolution));

    for bad in [
        "negative: SyntaxError",
        "negative:\n  phase: parse\n",
        "negative:\n  type: SyntaxError\n",
        "negative:\n  phase: later\n  type: SyntaxError\n",
    ] {
        let m = Metadata::of_front_matter(bad);
        assert!(m.negative.is_none() && m.problems.len() == 1, "{bad}");
    }
}

#[test]
fn scalars_plain_quoted_and_block() {
    // Plain scalars continue on more-indented lines; comments are dropped.
    let (value, problems) =
        parse_yaml("a: one   # comment\n  two\n\n  three\nb: 'it''s'\nc: \"x\\ty\\u0041\"\n");
    assert!(problems.is_empty(), "{problems:?}");
    assert_eq!(
        value,
        Yaml::Map(vec![
            ("a".to_string(), scalar("one two\nthree")),
            ("b".to_string(), scalar("it's")),
            ("c".to_string(), scalar("x\tyA")),
        ])
    );

    // Literal keeps line breaks and deeper indentation; folded joins lines.
    let (value, problems) = parse_yaml(
        "lit: |\n  a\n    b\n\n  c\nfold: >\n  a\n  b\n\n  c\n    d\n  e\nstrip: |-\n  x\nkeep: |+\n  y\n\nlast: z\n",
    );
    assert!(problems.is_empty(), "{problems:?}");
    assert_eq!(
        value,
        Yaml::Map(vec![
            ("lit".to_string(), scalar("a\n  b\n\nc\n")),
            ("fold".to_string(), scalar("a b\nc\n  d\ne\n")),
            ("strip".to_string(), scalar("x")),
            ("keep".to_string(), scalar("y\n\n")),
            ("last".to_string(), scalar("z")),
        ])
    );

    // A colon inside a value is not a key; a key may be quoted.
    let (value, _) = parse_yaml("description: a: b\n'q k': v\nurl: http://x/y\n");
    assert_eq!(
        value,
        Yaml::Map(vec![
            ("description".to_string(), scalar("a: b")),
            ("q k".to_string(), scalar("v")),
            ("url".to_string(), scalar("http://x/y")),
        ])
    );
}

#[test]
fn nested_collections() {
    let (value, problems) =
        parse_yaml("a:\n  b:\n    - 1\n    - [2, {c: 3}]\n  d: e\nf: {g: [h, i], j: k}\n");
    assert!(problems.is_empty(), "{problems:?}");
    assert_eq!(
        value,
        Yaml::Map(vec![
            (
                "a".to_string(),
                Yaml::Map(vec![
                    (
                        "b".to_string(),
                        Yaml::List(vec![
                            scalar("1"),
                            Yaml::List(vec![
                                scalar("2"),
                                Yaml::Map(vec![("c".to_string(), scalar("3"))])
                            ]),
                        ])
                    ),
                    ("d".to_string(), scalar("e")),
                ])
            ),
            (
                "f".to_string(),
                Yaml::Map(vec![
                    ("g".to_string(), Yaml::List(vec![scalar("h"), scalar("i")])),
                    ("j".to_string(), scalar("k")),
                ])
            ),
        ])
    );
}

#[test]
fn line_endings_do_not_matter() {
    let lf = "description: >\n  two\n  lines\nflags: [module]\nnegative:\n  phase: parse\n  type: SyntaxError\n";
    let expected = meta(lf);
    assert_eq!(meta(&lf.replace('\n', "\r\n")), expected);
    assert_eq!(meta(&lf.replace('\n', "\r")), expected);
    assert_eq!(expected.description, "two lines");
}

#[test]
fn malformed_front_matter_is_reported_not_fatal() {
    for text in [
        "flags: [onlyStrict",
        "includes: \"unterminated",
        "just some words\nwithout: structure\n  odd: indent",
        "- a\n- b",
        ": no key",
        "a: [[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[x]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]",
        "a: {b: [c, {d: ",
        "\u{0}\u{1}: \u{7f}",
        "a:\n\tb: c\n \t d",
        "key: |9\n text",
        "key: >x\n text",
    ] {
        // Whatever the input, a value comes back.
        let _ = Metadata::of_front_matter(text);
        let _ = parse_yaml(text);
    }
    // Deep block nesting is cut off, not recursed into without bound.
    let mut deep = String::new();
    for level in 0..200 {
        deep.push_str(&" ".repeat(level));
        deep.push_str("k:\n");
    }
    let (_, problems) = parse_yaml(&deep);
    assert!(problems.iter().any(|p| p.contains("nested too deeply")));
    // Pseudo-random bytes.
    let mut state = 0x9E37_79B9u32;
    for _ in 0..2000 {
        let mut text = String::new();
        for _ in 0..40 {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let pool = b"a: -[]{}|>'\"#\n\n  ,\\\t\r";
            text.push(pool[(state >> 24) as usize % pool.len()] as char);
        }
        let _ = Metadata::of_front_matter(&text);
    }
}

#[test]
fn modes_follow_the_flags() {
    let modes = |front: &str| modes_of(&meta(front)).to_vec();
    assert_eq!(modes(""), [Mode::Sloppy, Mode::Strict]);
    assert_eq!(modes("flags: [onlyStrict]"), [Mode::Strict]);
    assert_eq!(modes("flags: [noStrict]"), [Mode::Sloppy]);
    assert_eq!(modes("flags: [module]"), [Mode::Module]);
    assert_eq!(modes("flags: [raw]"), [Mode::Raw]);
    assert_eq!(modes("flags: [module, raw]"), [Mode::Module]);
    assert_eq!(
        modes("flags: [async, generated]"),
        [Mode::Sloppy, Mode::Strict]
    );
}

fn threw(phase: Phase, constructor: &str) -> Outcome {
    Outcome::Threw {
        phase,
        constructor: constructor.to_string(),
        message: String::new(),
    }
}

#[test]
fn verdicts_of_a_parse_only_engine() {
    let plain = meta("description: x");
    let parse = meta("negative:\n  phase: parse\n  type: SyntaxError\n");
    let resolution = meta("negative:\n  phase: resolution\n  type: SyntaxError\nflags: [module]\n");
    let runtime = meta("negative:\n  phase: runtime\n  type: TypeError\n");
    let syntax_error = threw(Phase::Parse, "SyntaxError");
    let ok = |m: &Metadata, o: &Outcome| judge(m, Phase::Parse, o, &[]).is_ok();

    assert!(ok(&plain, &Outcome::Completed));
    assert!(!ok(&plain, &syntax_error));
    // A parse-phase negative must be rejected...
    assert!(ok(&parse, &syntax_error));
    assert!(!ok(&parse, &Outcome::Completed));
    // ...and every other negative test must parse.
    assert!(ok(&resolution, &Outcome::Completed));
    assert!(!ok(&resolution, &syntax_error));
    assert!(ok(&runtime, &Outcome::Completed));
    assert!(!ok(&runtime, &syntax_error));
    // An async test cannot report without being run.
    assert!(ok(&meta("flags: [async]"), &Outcome::Completed));
    assert!(!ok(&plain, &Outcome::LimitExceeded("time".to_string())));
}

#[test]
fn verdicts_of_an_engine_that_runs_programs() {
    let ok = |m: &Metadata, o: &Outcome, printed: &[&str]| {
        let printed: Vec<String> = printed.iter().map(|s| s.to_string()).collect();
        judge(m, Phase::Runtime, o, &printed).is_ok()
    };
    let plain = meta("description: x");
    let runtime = meta("negative:\n  phase: runtime\n  type: TypeError\n");
    let parse = meta("negative:\n  phase: parse\n  type: SyntaxError\n");
    let is_async = meta("flags: [async]");

    assert!(ok(&plain, &Outcome::Completed, &[]));
    assert!(!ok(&plain, &threw(Phase::Runtime, "Test262Error"), &[]));
    assert!(ok(&runtime, &threw(Phase::Runtime, "TypeError"), &[]));
    // The right error in the wrong phase, the wrong error, or no error.
    assert!(!ok(&runtime, &threw(Phase::Parse, "TypeError"), &[]));
    assert!(!ok(&runtime, &threw(Phase::Runtime, "RangeError"), &[]));
    assert!(!ok(&runtime, &Outcome::Completed, &[]));
    assert!(!ok(&parse, &threw(Phase::Runtime, "SyntaxError"), &[]));
    assert!(ok(&parse, &threw(Phase::Parse, "SyntaxError"), &[]));

    assert!(ok(
        &is_async,
        &Outcome::Completed,
        &["Test262:AsyncTestComplete"]
    ));
    assert!(!ok(&is_async, &Outcome::Completed, &[]));
    assert!(!ok(
        &is_async,
        &Outcome::Completed,
        &[
            "Test262:AsyncTestFailure:Test262Error: x",
            "Test262:AsyncTestComplete"
        ]
    ));
    assert!(!ok(&is_async, &threw(Phase::Runtime, "Test262Error"), &[]));
}

#[test]
fn autocrlf_is_undone_only_for_converted_files() {
    let undo = |text: &str| undo_autocrlf(text.to_string());
    assert_eq!(undo("a\r\nb\r\n"), "a\nb\n");
    assert_eq!(undo("a\nb\n"), "a\nb\n");
    assert_eq!(undo("no line ends"), "no line ends");
    // Git leaves a file alone if it has a lone CR or a lone LF among CR LF.
    assert_eq!(undo("a\r\nb\rc\r\n"), "a\r\nb\rc\r\n");
    assert_eq!(undo("a\r\nb\nc\r\n"), "a\r\nb\nc\r\n");
    assert_eq!(undo("a\rb\r"), "a\rb\r");
    assert_eq!(undo("\n\r\n"), "\n\r\n");
    assert_eq!(undo("\r\n"), "\n");
}

#[test]
fn directories_are_two_levels() {
    assert_eq!(
        directory_of("language/expressions/addition/S11.6.1_A1.js"),
        "language/expressions"
    );
    assert_eq!(directory_of("built-ins/Array/length.js"), "built-ins/Array");
    assert_eq!(directory_of("staging/set-is-subset.js"), "staging");
    assert_eq!(directory_of("harness/assert-false.js"), "harness");
    assert_eq!(directory_of("x.js"), "");
}

/// The suite is optional (`node conformance/fetch.mjs test262`).
fn suite() -> Option<Suite> {
    match Suite::open(&Suite::default_dir()) {
        Ok(suite) => Some(suite),
        Err(message) => {
            println!("skipped: {message}");
            None
        }
    }
}

/// Features whose syntax the parser does not implement: proposals at stage 3
/// in the pinned commit's `features.txt`. Tests tagged with one may fail.
const UNIMPLEMENTED_SYNTAX: [&str; 5] = [
    "decorators",
    "import-defer",
    "export-defer",
    "source-phase-imports",
    "source-phase-imports-module-source",
];

fn assert_only_known_gaps(run: &runner::Run) {
    let mut unexpected = Vec::new();
    for result in &run.results {
        if let Status::Fail(failures) = &result.status {
            let known = result
                .features
                .iter()
                .any(|f| UNIMPLEMENTED_SYNTAX.contains(&f.as_str()));
            if !known {
                let (mode, failure) = &failures[0];
                unexpected.push(format!(
                    "{} [{}]: expected {}; got {}",
                    result.name,
                    mode.name(),
                    failure.expected,
                    failure.got
                ));
            }
        }
        assert!(
            result.metadata_problems.is_empty(),
            "{}: {:?}",
            result.name,
            result.metadata_problems
        );
    }
    assert!(unexpected.is_empty(), "\n{}", unexpected.join("\n"));
    assert!(run.harness.iter().all(|(_, error)| error.is_none()));
}

#[test]
fn a_slice_of_the_suite_parses_as_expected() {
    let Some(suite) = suite() else { return };
    let options = Options {
        paths: vec![
            "language/asi/".to_string(),
            "language/comments/".to_string(),
            "language/statements/using/".to_string(),
            "language/statements/await-using/".to_string(),
            "language/statements/labeled/".to_string(),
            "language/module-code/".to_string(),
        ],
        ..Options::default()
    };
    let run = runner::run(&suite, &ParseOnly, &options).expect("the suite is readable");
    let summary = report::summarize(&run);
    println!(
        "{} tests, {} runs",
        summary.tests.total, summary.scenarios.total
    );
    assert!(summary.tests.total > 900, "{}", summary.tests.total);
    assert!(summary.scenarios.total > summary.tests.total);
    assert_eq!(summary.crashes, 0);
    assert_only_known_gaps(&run);
    assert_eq!(ParseOnly.last_phase(), Phase::Parse);
}

/// The whole suite, about 54,000 files. Slow without optimisation:
///
/// ```text
/// cargo test -p feather-js --release --target-dir target/js --test test262 -- --ignored
/// ```
#[test]
#[ignore = "runs all of test262; use --release"]
fn the_whole_suite_fails_only_in_unimplemented_proposals() {
    let Some(suite) = suite() else { return };
    let run = runner::run(&suite, &ParseOnly, &Options::default()).expect("the suite is readable");
    let summary = report::summarize(&run);
    println!(
        "tests {}/{} {:.2}%",
        summary.tests.passed,
        summary.tests.total,
        summary.tests.percent()
    );
    assert!(summary.tests.total > 50_000);
    assert_eq!(summary.crashes, 0);
    assert_only_known_gaps(&run);
}
