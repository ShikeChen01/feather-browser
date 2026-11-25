//! The web-platform-tests URL data files as a test: every suite has to
//! keep the score recorded here.
//!
//!     cargo test -p feather-url --target-dir target/url --test conformance -- --nocapture
//!
//! `cargo run --example conformance` prints the same numbers without
//! asserting anything.

mod suites;

/// The number of cases in each suite at the pinned wpt commit, all of which
/// pass. A different total means the data changed or the harness stopped
/// reading it; a failure means a regression.
const EXPECTED: [(&str, usize); 9] = [
    ("urltestdata.json", 904),
    ("urltestdata-javascript-only.json", 2),
    ("toascii.json", 87),
    ("toascii.json (host and hostname setters)", 174),
    ("IdnaTestV2.json", 2675),
    ("IdnaTestV2-removed.json", 20),
    ("percent-encoding.json (utf-8 rows)", 7),
    ("setters_tests.json", 284),
    ("url-setters-stripping.any.js", 290),
];

#[test]
fn web_platform_tests() {
    let reports = suites::all();
    assert_eq!(reports.len(), EXPECTED.len());
    let mut problems = Vec::new();
    for (report, (name, total)) in reports.iter().zip(EXPECTED) {
        println!("{}", report.summary());
        for failure in &report.failures {
            println!("  {failure}");
        }
        assert_eq!(report.name, name);
        if report.total != total {
            problems.push(format!("{name}: {} cases, expected {total}", report.total));
        }
        if report.passed != report.total {
            problems.push(format!(
                "{name}: {} of {} pass",
                report.passed, report.total
            ));
        }
    }
    assert!(problems.is_empty(), "{problems:#?}");
}
