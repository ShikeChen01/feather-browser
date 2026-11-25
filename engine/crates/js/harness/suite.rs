//! Shared by `examples/conformance.rs` and `tests/conformance.rs`: runs the
//! parser over `engine/conformance/test262-parser-tests`.
//!
//! * every file in `pass/` and `pass-explicit/` must parse,
//! * every file in `fail/` and `early/` must be rejected,
//! * `pass/X` and `pass-explicit/X` must give the same tree, ignoring spans,
//!   parentheses and notation (see `DumpOptions::canonical`).
//!
//! Files named `*.module.js` are parsed as modules, the rest as scripts.

use feather_js::{DumpOptions, Program, SyntaxError, parse_module, parse_script};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Minimum acceptable score of each folder, in percent.
pub const TARGET_VALID: f64 = 99.0;
pub const TARGET_FAIL: f64 = 97.0;
pub const TARGET_EARLY: f64 = 85.0;

/// Files in `fail/` and `early/` that this parser accepts on purpose: the
/// suite predates the constructs, which the current edition of ECMA-262
/// (for a web-browser host) defines as valid.
pub const NOW_VALID: &[(&str, &str, &str)] = &[
    (
        "fail",
        "0d5e450f1da8a92a.js",
        "'\\9' is a NonOctalDecimalEscapeSequence in sloppy strings (12.9.4, ES2021)",
    ),
    (
        "fail",
        "748656edbfb2d0bb.js",
        "'\\8' is a NonOctalDecimalEscapeSequence in sloppy strings (12.9.4, ES2021)",
    ),
    (
        "fail",
        "79f882da06f88c9f.js",
        "\"\\8\" is a NonOctalDecimalEscapeSequence in sloppy strings (12.9.4, ES2021)",
    ),
    (
        "fail",
        "92b6af54adef3624.js",
        "\"\\9\" is a NonOctalDecimalEscapeSequence in sloppy strings (12.9.4, ES2021)",
    ),
    (
        "fail",
        "98204d734f8c72b3.js",
        "class field declaration (15.7, ES2022)",
    ),
    (
        "fail",
        "ef81b93cf9bdb4ec.js",
        "class field declaration with initializer (15.7, ES2022)",
    ),
    (
        "fail",
        "c060a3014ad24dfd.js",
        "U+2B81E is ID_Start in the current Unicode Standard (unassigned when the test was written)",
    ),
    (
        "fail",
        "e3fbcf63d7e43ead.js",
        "for (var x = init in obj) in sloppy code (Annex B.3.5)",
    ),
    (
        "fail",
        "a8beb1480f385441.js",
        "call as assignment target in sloppy code is a runtime ReferenceError (Annex B.3.9)",
    ),
    (
        "early",
        "0f5f47108da5c34e.js",
        "var in a for-of head may redeclare a simple catch parameter (14.15.1, Annex B.3.4)",
    ),
    (
        "early",
        "12a74c60f52a60de.js",
        "duplicate function declarations in a sloppy block (14.2.1, Annex B.3.2)",
    ),
    (
        "early",
        "1aff49273f3e3a98.js",
        "duplicate function declarations in a sloppy block (14.2.1, Annex B.3.2)",
    ),
    (
        "early",
        "be7329119eaa3d47.js",
        "duplicate function declarations in a sloppy block (14.2.1, Annex B.3.2)",
    ),
    (
        "early",
        "ec31fa5e521c5df4.js",
        "duplicate function declarations in a sloppy block (14.2.1, Annex B.3.2)",
    ),
];

/// Pairs whose `pass/` and `pass-explicit/` files are different programs:
/// the two folders of the suite were not regenerated together.
pub const NOT_EQUIVALENT_IN_SUITE: &[(&str, &str)] = &[
    ("0339fa95c78c11bd.js", "literal 1 became 0"),
    ("0426f15dac46e92d.js", "key '1e2000' became Infinity"),
    ("0b4d61559ccce0f9.js", "literal 1 became 0"),
    ("0f88c334715d2489.js", "literal 1 became 0"),
    ("1093d98f5fc0758d.js", "identifiers renamed"),
    ("15d9592709b947a0.js", "identifiers renamed"),
    ("2179895ec5cc6276.js", "literal 1 became 0"),
    ("247a3a57e8176ebd.js", "identifiers renamed"),
    ("441a92357939904a.js", "literal 1 became 0"),
    ("47f974d6fc52e3e4.js", "identifiers renamed"),
    ("4e1a0da46ca45afe.js", "identifiers renamed"),
    ("5829d742ab805866.js", "literal 1 became 0"),
    (
        "589dc8ad3b9aa28f.js",
        "a((1, 2, 3)) became a call with two arguments",
    ),
    ("598a5cedba92154d.js", "literals renumbered"),
    ("647e21f8f157c338.js", "(' ') became the directive ' '"),
    ("72d79750e81ef03d.js", "identifiers renamed"),
    ("7788d3c1e1247da9.js", "literal 1 became 0"),
    ("7b72d7b43bedc895.js", "key '0x20' became 0"),
    ("7dab6e55461806c9.js", "literal 1 became 0"),
    ("82c827ccaecbe22b.js", "literal 1 became 0"),
    (
        "87a9b0d1d80812cc.js",
        "a((b(), 1, 2)) became a call with two arguments",
    ),
    ("8af69d8f15295ed2.js", "(' ') became the directive ' '"),
    ("8c80f7ee04352eba.js", "literal 1 became 0"),
    ("96f5d93be9a54573.js", "identifiers renamed"),
    ("988e362ed9ddcac5.js", "literal 1 became 0"),
    ("9bcae7c7f00b4e3c.js", "identifiers renamed"),
    ("a8a03a88237c4e8f.js", "literal 1 became 0"),
    ("ad06370e34811a6a.js", "literals renumbered"),
    ("b0fdc038ee292aba.js", "09.5 became 9"),
    ("b62c6dd890bef675.js", "key '0x20' became 0"),
    ("cb211fadccb029c7.js", "literal 1 became 0"),
    ("ce968fcdf3a1987c.js", "literal 1 became 0"),
    (
        "db3c01738aaf0b92.js",
        "identifiers renamed, literal 1 became 0",
    ),
    ("e1387fe892984e2b.js", "identifiers renamed"),
    ("e71c1d5f0b6b833c.js", "literal 1 became 0"),
    ("e8ea384458526db0.js", "identifiers renamed"),
];

/// Where the suite lives, relative to this crate.
pub fn default_suite_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance/test262-parser-tests")
}

pub fn parse_file(name: &str, source: &str) -> Result<Program, Vec<SyntaxError>> {
    if name.ends_with(".module.js") {
        parse_module(source)
    } else {
        parse_script(source)
    }
}

/// The `.js` files of one folder, by name. Sources reach the parser as text;
/// bytes that are not UTF-8 become U+FFFD, as a decoder in front of the
/// parser would make them.
pub fn read_folder(suite: &Path, folder: &str) -> Result<BTreeMap<String, String>, String> {
    let dir = suite.join(folder);
    let entries =
        std::fs::read_dir(&dir).map_err(|e| format!("cannot read {}: {e}", dir.display()))?;
    let mut files = BTreeMap::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.ends_with(".js") {
            continue;
        }
        let bytes = std::fs::read(entry.path()).map_err(|e| format!("cannot read {name}: {e}"))?;
        files.insert(name, String::from_utf8_lossy(&bytes).into_owned());
    }
    if files.is_empty() {
        return Err(format!("no .js files in {}", dir.display()));
    }
    Ok(files)
}

pub struct Score {
    pub folder: &'static str,
    pub passed: usize,
    pub total: usize,
    /// Minimum acceptable percentage; 0 for scores without a target.
    pub target: f64,
    /// Failing file names, each with a detail (the error, or empty).
    pub failures: Vec<(String, String)>,
}

impl Score {
    pub fn percent(&self) -> f64 {
        if self.total == 0 {
            0.0
        } else {
            100.0 * self.passed as f64 / self.total as f64
        }
    }

    pub fn meets_target(&self) -> bool {
        self.percent() >= self.target
    }
}

/// Runs the whole suite. Scores come in the order `pass`, `pass-explicit`,
/// `fail`, `early`, then the equivalence of `pass` and `pass-explicit`.
pub fn run(suite: &Path) -> Result<Vec<Score>, String> {
    let pass = read_folder(suite, "pass")?;
    let explicit = read_folder(suite, "pass-explicit")?;
    let fail = read_folder(suite, "fail")?;
    let early = read_folder(suite, "early")?;
    let mut scores = Vec::new();

    let mut trees: [BTreeMap<&str, String>; 2] = [BTreeMap::new(), BTreeMap::new()];
    for (index, (folder, files)) in [("pass", &pass), ("pass-explicit", &explicit)]
        .into_iter()
        .enumerate()
    {
        let mut score = Score {
            folder,
            passed: 0,
            total: files.len(),
            target: TARGET_VALID,
            failures: Vec::new(),
        };
        for (name, source) in files {
            match parse_file(name, source) {
                Ok(program) => {
                    score.passed += 1;
                    trees[index].insert(name, program.dump(DumpOptions::canonical()));
                }
                Err(errors) => {
                    let detail = errors.first().map(|e| e.to_string()).unwrap_or_default();
                    score.failures.push((name.clone(), detail));
                }
            }
        }
        scores.push(score);
    }

    for (folder, files, target) in [
        ("fail", &fail, TARGET_FAIL),
        ("early", &early, TARGET_EARLY),
    ] {
        let mut score = Score {
            folder,
            passed: 0,
            total: files.len(),
            target,
            failures: Vec::new(),
        };
        for (name, source) in files {
            match parse_file(name, source) {
                Err(_) => score.passed += 1,
                Ok(_) => score.failures.push((name.clone(), String::new())),
            }
        }
        scores.push(score);
    }

    let mut same = Score {
        folder: "pass == pass-explicit",
        passed: 0,
        total: 0,
        target: 0.0,
        failures: Vec::new(),
    };
    for (name, tree) in &trees[0] {
        let Some(other) = trees[1].get(name) else {
            continue;
        };
        same.total += 1;
        if tree == other {
            same.passed += 1;
        } else {
            same.failures.push(((*name).to_string(), String::new()));
        }
    }
    scores.push(same);
    Ok(scores)
}

/// Why a failing file is expected to fail, if it is.
pub fn known_reason(folder: &str, name: &str) -> Option<&'static str> {
    if folder == "pass == pass-explicit" {
        return NOT_EQUIVALENT_IN_SUITE
            .iter()
            .find(|(file, _)| *file == name)
            .map(|(_, reason)| *reason);
    }
    NOW_VALID
        .iter()
        .find(|(dir, file, _)| *dir == folder && *file == name)
        .map(|(_, _, reason)| *reason)
}
