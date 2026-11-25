//! Conformance report.
//!
//! ```text
//! cargo run -p feather-xml --example conformance --release --target-dir target/xml
//! cargo run -p feather-xml --example conformance --release --target-dir target/xml -- --failures
//! ```
//!
//! Prints, for the W3C XML Conformance Test Suite, passed/total per
//! collection; then how many `.xht` pages of the CSS 2 reference tests
//! parse, and how many give the same tree as the HTML parser.
//!
//! `--failures` lists every failing suite test, every `.xht` page that does
//! not parse, and examples of each kind of difference from the HTML
//! parser. `--suite` or `--pages` runs only that part. `--rejections`
//! lists, for every suite document that was rejected as required, the
//! error next to the test's description. `--examples N` sets how many
//! pages are listed per kind of difference (3), and `--strict-entities`
//! runs everything with [`ParseOptions::strict_entities`].
//!
//! The suite is looked for in `conformance/xmlconf`, then in
//! `target/xmlconf/xmlconf`; `FEATHER_XMLCONF` names another place.

#[path = "../tests/support/mod.rs"]
mod support;

use feather_xml::ParseOptions;
use support::Skip;

fn percent(passed: usize, total: usize) -> f64 {
    if total == 0 {
        100.0
    } else {
        passed as f64 * 100.0 / total as f64
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let has = |flag: &str| args.iter().any(|a| a == flag);
    let failures = has("--failures");
    // `--strict-entities`: undeclared entities are errors, as in browsers.
    let options = ParseOptions {
        strict_entities: has("--strict-entities"),
        ..ParseOptions::default()
    };
    if !has("--pages") {
        suite_report(failures, &options);
    }
    if !has("--suite") {
        pages_report(failures, &options);
    }
}

fn suite_report(show_failures: bool, options: &ParseOptions) {
    let Some(dir) = support::xmlconf_dir() else {
        println!("== W3C XML Conformance Test Suite: not found (see the README) ==");
        return;
    };
    println!("== W3C XML Conformance Test Suite: {} ==", dir.display());
    let scores = support::run_suite(&dir, options);
    let mut sum = support::Score::default();
    for name in support::COLLECTIONS {
        let Some(score) = scores.get(name) else {
            println!("{name}: no tests found");
            continue;
        };
        let skipped = |why: Skip| score.skipped.get(&why).copied().unwrap_or(0);
        println!(
            "{name}: {}/{}  (valid {}/{}, invalid {}/{}, not-wf {}/{}; left out: {} external entities, {} XML 1.1, {} editions 1-4 only, {} optional errors)",
            score.passed,
            score.total,
            score.valid.0,
            score.valid.1,
            score.invalid.0,
            score.invalid.1,
            score.not_wf.0,
            score.not_wf.1,
            skipped(Skip::ExternalEntities),
            skipped(Skip::Xml11),
            skipped(Skip::OldEdition),
            skipped(Skip::Optional),
        );
        sum.passed += score.passed;
        sum.total += score.total;
        for (a, b) in [
            (&mut sum.valid, score.valid),
            (&mut sum.invalid, score.invalid),
            (&mut sum.not_wf, score.not_wf),
            (&mut sum.external_accept, score.external_accept),
            (&mut sum.external_reject, score.external_reject),
            (&mut sum.canonical, score.canonical),
        ] {
            a.0 += b.0;
            a.1 += b.1;
        }
        for (why, n) in &score.skipped {
            *sum.skipped.entry(*why).or_default() += n;
        }
    }
    let skipped = |why: Skip| sum.skipped.get(&why).copied().unwrap_or(0);
    println!(
        "suite total: {}/{} ({:.2}%)  (valid {}/{}, invalid {}/{}, not-wf {}/{})",
        sum.passed,
        sum.total,
        percent(sum.passed, sum.total),
        sum.valid.0,
        sum.valid.1,
        sum.invalid.0,
        sum.invalid.1,
        sum.not_wf.0,
        sum.not_wf.1,
    );
    println!(
        "left out of the total: {} that the catalogue says depend on external entities, {} for XML 1.1, {} for editions 1-4 only, {} optional errors",
        skipped(Skip::ExternalEntities),
        skipped(Skip::Xml11),
        skipped(Skip::OldEdition),
        skipped(Skip::Optional),
    );
    println!(
        "of those depending on external entities (informational): {}/{} documents to accept were accepted, {}/{} to reject were rejected",
        sum.external_accept.0, sum.external_accept.1, sum.external_reject.0, sum.external_reject.1,
    );
    println!(
        "canonical form equal to the suite's expected output: {}/{} of the accepted documents that have one",
        sum.canonical.0, sum.canonical.1,
    );
    if std::env::args().any(|a| a == "--rejections") {
        for name in support::COLLECTIONS {
            for (id, message, description) in scores.get(name).map_or(&[][..], |s| &s.rejections) {
                println!("REJECTED {id}: {message}\n    test: {description}");
            }
        }
    }
    if show_failures {
        for name in support::COLLECTIONS {
            let Some(score) = scores.get(name) else {
                continue;
            };
            for (id, uri, what) in &score.failures {
                println!("FAIL {id} ({uri}): {what}");
            }
            for (id, uri, what) in &score.canonical_failures {
                println!("CANONICAL {id} ({uri}):\n    {what}");
            }
        }
    }
}

fn pages_report(show_failures: bool, options: &ParseOptions) {
    // `--examples N`: how many pages to list per kind of difference.
    let args: Vec<String> = std::env::args().collect();
    let examples = args
        .iter()
        .position(|a| a == "--examples")
        .and_then(|i| args.get(i + 1)?.parse().ok())
        .unwrap_or(3usize);
    let Some(dir) = support::css2_dir() else {
        println!("== CSS 2 reference test pages: conformance/wpt-css2 not found ==");
        return;
    };
    println!("== .xht pages under {} ==", dir.display());
    let score = support::run_pages(&dir, options, examples);
    println!(
        "parse without error: {}/{} ({:.2}%)",
        score.parsed,
        score.total,
        percent(score.parsed, score.total)
    );
    for (name, error) in &score.errors {
        println!("  NOT WELL-FORMED {name}: {error}");
    }
    println!(
        "same tree as feather_html::parse_document (white-space-only text nodes ignored): {}/{} ({:.2}%)",
        score.same,
        score.parsed,
        percent(score.same, score.parsed)
    );
    println!(
        "  (in {} of the {} the HTML parser also made a node of the XML declaration; that node is not counted as a difference)",
        score.declaration_nodes, score.parsed
    );
    println!("different trees, by the cause of the first difference:");
    let mut by_count: Vec<_> = score.causes.iter().collect();
    by_count.sort_by(|a, b| b.1.0.cmp(&a.1.0));
    for (cause, (count, _)) in &by_count {
        println!("  {count:5}  {cause}");
    }
    if show_failures {
        for (cause, (_, examples)) in by_count {
            println!("-- {cause}");
            for example in examples {
                println!("    {example}");
            }
        }
    }
}
