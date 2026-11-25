//! The scores the README states, as assertions: the W3C XML Conformance
//! Test Suite and the `.xht` pages of the CSS 2 reference tests.
//!
//! Each test passes with a note on stderr when its data is not there (the
//! suite is a download: see the README).

mod support;

use feather_xml::ParseOptions;
use support::Skip;

/// Per collection: the tests that count, and the tests left out because
/// they depend on external entities, are for XML 1.1, are for editions 1-4
/// only, or are optional errors. These are properties of the suite
/// (xmlts20130923) and of what [`support::TestCase::skip`] leaves out; the
/// test fails if either changes without this table changing.
const EXPECTED: [(&str, usize, [usize; 4]); 6] = [
    ("xmltest", 299, [64, 0, 2, 0]),
    ("sun", 101, [57, 0, 0, 1]),
    ("oasis", 323, [24, 0, 0, 1]),
    ("ibm", 527, [93, 208, 307, 1]),
    ("eduni", 477, [15, 66, 1, 6]),
    ("japanese", 0, [12, 0, 0, 0]),
];

#[test]
fn xml_conformance_suite() {
    let Some(dir) = support::xmlconf_dir() else {
        eprintln!("skipped: the W3C XML Conformance Test Suite is not there (see the README)");
        return;
    };
    let scores = support::run_suite(&dir, &ParseOptions::default());
    let mut failures = Vec::new();
    for (name, total, left_out) in EXPECTED {
        let score = scores.get(name).cloned().unwrap_or_default();
        let skipped = |why: Skip| score.skipped.get(&why).copied().unwrap_or(0);
        eprintln!(
            "{name}: {}/{} (valid {}/{}, invalid {}/{}, not-wf {}/{})",
            score.passed,
            score.total,
            score.valid.0,
            score.valid.1,
            score.invalid.0,
            score.invalid.1,
            score.not_wf.0,
            score.not_wf.1
        );
        for (id, uri, what) in &score.failures {
            failures.push(format!("{id} ({uri}): {what}"));
        }
        assert_eq!(score.total, total, "{name}: tests that count");
        assert_eq!(
            [
                skipped(Skip::ExternalEntities),
                skipped(Skip::Xml11),
                skipped(Skip::OldEdition),
                skipped(Skip::Optional)
            ],
            left_out,
            "{name}: tests left out"
        );
    }
    assert!(
        failures.is_empty(),
        "{} suite tests fail:\n{}",
        failures.len(),
        failures.join("\n")
    );

    // What was accepted is also what the suite says it is, where the suite
    // says: every expected canonical form but one is reproduced exactly.
    // The exception has a processing instruction in the internal subset,
    // which this parser does not put in the tree.
    let mut differing = Vec::new();
    let mut compared = 0;
    for score in scores.values() {
        compared += score.canonical.1;
        differing.extend(
            score
                .canonical_failures
                .iter()
                .map(|(id, _, _)| id.as_str()),
        );
    }
    assert_eq!(compared, 262);
    assert_eq!(differing, ["ibm-valid-P29-ibm29v01.xml"]);
}

/// The suite's tests are about one construct each; this is about the
/// others they contain. Every document is parsed with and without
/// namespace processing: one that is accepted with it is accepted without
/// it, and then gives the same canonical form.
#[test]
fn namespace_processing_only_adds_errors() {
    let Some(dir) = support::xmlconf_dir() else {
        eprintln!("skipped: the W3C XML Conformance Test Suite is not there (see the README)");
        return;
    };
    let plain = ParseOptions {
        namespaces: false,
        ..ParseOptions::default()
    };
    let mut accepted = 0;
    for path in support::files_under(&dir, "xml") {
        let Ok(text) = std::fs::read(&path)
            .map_err(|e| e.to_string())
            .and_then(|bytes| support::decode(&bytes))
        else {
            continue;
        };
        let with = feather_xml::parse_document_with(&text, &ParseOptions::default());
        if with.error.is_some() {
            continue;
        }
        accepted += 1;
        let without = feather_xml::parse_document_with(&text, &plain);
        assert!(
            without.error.is_none(),
            "{}: {:?}",
            path.display(),
            without.error
        );
        assert_eq!(
            support::canonical_form(&with.document),
            support::canonical_form(&without.document),
            "{}",
            path.display()
        );
    }
    assert!(accepted > 1000, "{accepted}");
}

#[test]
fn css2_pages() {
    let Some(dir) = support::css2_dir() else {
        eprintln!("skipped: conformance/wpt-css2 is not there");
        return;
    };
    let score = support::run_pages(&dir, &ParseOptions::default(), 0);
    eprintln!(
        "{} of {} .xht pages parse; {} give the same tree as the HTML parser",
        score.parsed, score.total, score.same
    );
    assert!(score.total > 10_000, "{} pages found", score.total);
    // Every page is well-formed, which an independent parser (expat)
    // confirms, so every page must parse.
    assert!(
        score.errors.is_empty(),
        "{} pages do not parse:\n{}",
        score.errors.len(),
        score
            .errors
            .iter()
            .map(|(name, error)| format!("{name}: {error}"))
            .collect::<Vec<_>>()
            .join("\n")
    );
    // The comparison with the HTML parser depends on that parser as much
    // as on this one, so it is held to a floor, not to the exact number
    // (7,387 of 10,501 when this was written).
    assert!(score.same * 100 >= score.parsed * 65, "{}", score.same);
    // Every difference has a cause the README names: none falls through
    // to the classifier's catch-alls.
    let unexplained = [
        "other",
        "text differs otherwise",
        "text of <style> or <script> differs otherwise",
        "an attribute value differs otherwise",
    ];
    for cause in unexplained {
        let count = score.causes.get(cause).map_or(0, |c| c.0);
        assert_eq!(count, 0, "pages that differ with the cause '{cause}'");
    }

    // The pages do not depend on the undeclared-entity leniency: they
    // parse the same when every undeclared entity is an error.
    let strict = ParseOptions {
        strict_entities: true,
        ..ParseOptions::default()
    };
    let strict_score = support::run_pages(&dir, &strict, 0);
    assert_eq!(strict_score.parsed, score.parsed);
}
