//! The html5lib suites as a regression test: the scores may only go up, and
//! the cases that fail must be exactly the ones the README explains.
//!
//! `cargo test -p feather-html --target-dir target/html --test conformance -- --nocapture`
//! prints the per-file scores; `examples/conformance.rs` prints the same
//! and can list failures in full.

mod support;

use support::FileReport;

/// Tokenizer cases that cannot pass, by file and description.
const KNOWN_TOKENIZER_FAILURES: &[(&str, &str)] = &[
    // The input is a lone surrogate, which a Rust `&str` cannot hold.
    (
        "unicodeCharsProblematic.test",
        "Invalid Unicode character U+DFFF",
    ),
    (
        "unicodeCharsProblematic.test",
        "Invalid Unicode character U+D800",
    ),
    (
        "unicodeCharsProblematic.test",
        "Invalid Unicode character U+DFFF with valid preceding character",
    ),
    (
        "unicodeCharsProblematic.test",
        "Invalid Unicode character U+D800 with valid following character",
    ),
    // These expect the optional "coercing an HTML DOM into an infoset"
    // tweaks (13.2.9), which a browser does not apply.
    ("xmlViolation.test", "Non-XML character"),
    ("xmlViolation.test", "Non-XML space"),
    ("xmlViolation.test", "Double hyphen in comment"),
];

/// Tree-construction cases that do not pass, by file and line of `#data`.
const KNOWN_TREE_FAILURES: &[(&str, usize)] = &[
    // The suite predates processing instructions in the HTML syntax: it
    // expects `<?...>` to become a comment, the standard (and the tokenizer
    // suite) now say it is a processing instruction.
    ("html5test-com.dat", 129),
    ("tests1.dat", 551),
    ("tests1.dat", 603),
    ("tests1.dat", 642),
];

fn print(title: &str, reports: &[FileReport]) -> (usize, usize) {
    println!("== {title} ==");
    let (mut passed, mut total) = (0, 0);
    for r in reports {
        println!("{}: {}/{}", r.file, r.passed, r.total);
        passed += r.passed;
        total += r.total;
    }
    println!(
        "{title} total: {passed}/{total} ({:.2}%)",
        passed as f64 * 100.0 / total.max(1) as f64
    );
    (passed, total)
}

#[test]
fn tokenizer_suite() {
    let reports = support::run_tokenizer_suite();
    let (passed, total) = print("tokenizer", &reports);
    let errors_matched: usize = reports.iter().map(|r| r.errors_matched).sum();
    println!("tokenizer error lists matching: {errors_matched}/{total}");

    assert_eq!(total, 6824, "the suite changed size");
    let mut unexpected = Vec::new();
    for f in reports.iter().flat_map(|r| &r.failures) {
        if !KNOWN_TOKENIZER_FAILURES.contains(&(f.file.as_str(), f.description.as_str())) {
            unexpected.push(format!(
                "{} :: {}\n  input {:?}\n  {}",
                f.file, f.description, f.input, f.detail
            ));
        }
    }
    assert!(
        unexpected.is_empty(),
        "{} unexpected tokenizer failure(s):\n{}",
        unexpected.len(),
        unexpected.join("\n")
    );
    assert_eq!(
        passed,
        total - KNOWN_TOKENIZER_FAILURES.len(),
        "a known failure now passes: update the list and the README"
    );
    assert!(passed * 1000 >= total * 995, "below the 99.5% target");
    // Error lists: all but the cases whose expected column for an
    // end-of-file error inside a processing instruction is not at the end
    // of the input (see the README).
    assert!(
        errors_matched >= 6801,
        "error-list matches dropped to {errors_matched}"
    );
}

#[test]
fn tree_construction_suite() {
    let reports = support::run_tree_suite();
    let (passed, total) = print("tree construction", &reports);
    let skipped: usize = reports.iter().map(|r| r.skipped).sum();
    println!("{skipped} #script-on cases skipped");

    assert_eq!(total + skipped, 1792, "the suite changed size");
    assert_eq!(skipped, 8);
    let line_of = |description: &str| -> usize {
        description
            .trim_start_matches("line ")
            .split(' ')
            .next()
            .and_then(|n| n.parse().ok())
            .unwrap_or(0)
    };
    let mut unexpected = Vec::new();
    for f in reports.iter().flat_map(|r| &r.failures) {
        if !KNOWN_TREE_FAILURES.contains(&(f.file.as_str(), line_of(&f.description))) {
            unexpected.push(format!(
                "{} :: {}\n  input {:?}\n{}",
                f.file, f.description, f.input, f.detail
            ));
        }
    }
    assert!(
        unexpected.is_empty(),
        "{} unexpected tree-construction failure(s):\n{}",
        unexpected.len(),
        unexpected.join("\n")
    );
    assert_eq!(
        passed,
        total - KNOWN_TREE_FAILURES.len(),
        "a known failure now passes: update the list and the README"
    );
    assert!(passed * 100 >= total * 97, "below the 97% target");
}

/// The four `<?` cases the tree suite and the standard disagree on: check
/// that what comes out is what the standard asks for.
#[test]
fn processing_instructions_follow_the_standard() {
    let dump = |input: &str| {
        let doc = feather_html::parse_document(input);
        doc.to_test_format(doc.root())
    };
    let shell = "\n| <html>\n|   <head>\n|   <body>";
    assert_eq!(
        dump("<?import namespace=\"foo\" implementation=\"#bar\">"),
        format!("| <?import namespace=\"foo\" implementation=\"#bar\"?>{shell}")
    );
    // End of file inside a processing instruction: nothing is emitted.
    assert_eq!(dump("<?"), shell.trim_start());
    assert_eq!(dump("<?COMMENT?>"), format!("| <?COMMENT ?>{shell}"));
    assert_eq!(dump("<?COM--MENT?>"), format!("| <?COM--MENT ?>{shell}"));
    // The targets the standard turns back into comments.
    assert_eq!(
        dump("<?xml version=\"1.0\">"),
        format!("| <!-- ?xml version=\"1.0\" -->{shell}")
    );
    assert_eq!(
        dump("<?xml-stylesheet href=a?>"),
        format!("| <!-- ?xml-stylesheet href=a? -->{shell}")
    );
    assert_eq!(dump("<?1?>"), format!("| <!-- ?1? -->{shell}"));
    // In the body, and round-tripped through the serializer.
    let doc = feather_html::parse_document("<p><?pi some data?>x");
    assert_eq!(
        doc.outer_html(doc.root()),
        "<html><head></head><body><p><?pi some data?>x</p></body></html>"
    );
}

/// The `#script-on` cases, run with the scripting flag on. They are left
/// out of the score because scripts are never run, but none of them needs a
/// script to run: the flag's effect on parsing (`noscript` as raw text) is
/// all they exercise.
#[test]
fn script_on_cases_pass_with_the_scripting_flag() {
    let (passed, total) = support::run_script_on_cases(&support::tree_dir());
    println!("#script-on cases with the scripting flag on: {passed}/{total}");
    assert_eq!((passed, total), (8, 8));
}
