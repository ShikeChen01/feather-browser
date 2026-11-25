//! Conformance report over the html5lib suites.
//!
//! ```text
//! cargo run -p feather-html --example conformance --release --target-dir target/html
//! cargo run -p feather-html --example conformance --release --target-dir target/html -- --failures
//! ```
//!
//! Prints `file: passed/total` per file and the totals. With `--failures`
//! every failing case is listed with what was expected and what came out;
//! `--errors` lists the tokenizer cases whose error list differs.
//!
//! `--tree-dir <directory>` runs the tree-construction part over another
//! directory of `.dat` files instead of the pinned suite (for instance the
//! copy that now lives in web-platform-tests under
//! `html/syntax/parsing/resources`), and skips the tokenizer part.

#[path = "../tests/support/mod.rs"]
mod support;

fn percent(passed: usize, total: usize) -> f64 {
    if total == 0 {
        100.0
    } else {
        passed as f64 * 100.0 / total as f64
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let show_failures = args.iter().any(|a| a == "--failures");
    let show_errors = args.iter().any(|a| a == "--errors");
    let tree_dir = args
        .iter()
        .position(|a| a == "--tree-dir")
        .and_then(|i| args.get(i + 1))
        .map(std::path::PathBuf::from);

    if let Some(dir) = tree_dir {
        println!(
            "== tree construction: {}/*.dat (scripting off) ==",
            dir.display()
        );
        tree_report(&support::run_tree_suite_in(&dir), show_failures);
        script_on_report(&dir);
        return;
    }

    println!("== tokenizer: html5lib-tests/tokenizer/*.test ==");
    let reports = support::run_tokenizer_suite();
    let (mut passed, mut total, mut errors_matched) = (0, 0, 0);
    for r in &reports {
        println!(
            "{}: {}/{}  (error lists also match: {})",
            r.file, r.passed, r.total, r.errors_matched
        );
        passed += r.passed;
        total += r.total;
        errors_matched += r.errors_matched;
    }
    println!(
        "tokenizer total: {passed}/{total} ({:.2}%)",
        percent(passed, total)
    );
    println!(
        "tokenizer error lists (code, line, col) matching: {errors_matched}/{total} ({:.2}%)",
        percent(errors_matched, total)
    );
    if show_failures {
        for f in reports.iter().flat_map(|r| &r.failures) {
            println!(
                "FAIL {} :: {}\n  input {:?}\n  {}",
                f.file, f.description, f.input, f.detail
            );
        }
    }
    if show_errors {
        for f in reports.iter().flat_map(|r| &r.error_mismatches) {
            println!(
                "ERRORS {} :: {}\n  input {:?}\n  {}",
                f.file, f.description, f.input, f.detail
            );
        }
    }

    println!();
    println!(
        "== tree construction: html5lib-tests-tree/tree-construction/*.dat (scripting off) =="
    );
    tree_report(&support::run_tree_suite(), show_failures);
    script_on_report(&support::tree_dir());
}

fn script_on_report(dir: &std::path::Path) {
    let (passed, total) = support::run_script_on_cases(dir);
    println!(
        "#script-on cases run with the scripting flag on (informational, not in the total): {passed}/{total}"
    );
}

fn tree_report(reports: &[support::FileReport], show_failures: bool) {
    let (mut passed, mut total, mut skipped, mut errors_matched) = (0, 0, 0, 0);
    for r in reports {
        if r.skipped > 0 {
            println!(
                "{}: {}/{}  ({} #script-on skipped)",
                r.file, r.passed, r.total, r.skipped
            );
        } else {
            println!("{}: {}/{}", r.file, r.passed, r.total);
        }
        passed += r.passed;
        total += r.total;
        skipped += r.skipped;
        errors_matched += r.errors_matched;
    }
    println!(
        "tree construction total: {passed}/{total} ({:.2}%), {skipped} #script-on cases skipped",
        percent(passed, total)
    );
    println!(
        "tree construction, parse error count equal to the #errors count (informational): {errors_matched}/{total}"
    );
    if show_failures {
        for f in reports.iter().flat_map(|r| &r.failures) {
            println!(
                "FAIL {} :: {}\n  input {:?}\n{}",
                f.file, f.description, f.input, f.detail
            );
        }
    }
}
