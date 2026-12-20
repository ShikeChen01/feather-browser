//! Every command takes `--suite NAME` for a suite other than CSS2:
//! `css-flexbox`, `css-grid`, `css-backgrounds`, `css-transforms` (fetched
//! into `conformance/wpt-features`), and for `scan` and `census` also the
//! folders whose tests need JavaScript in pages: `dom`, `canvas`, `forms`,
//! `fetch`, `csp`, `sri`.
//!
//! `feather-reftest scan [folder]` lists the reference tests in a folder
//! (default: the CSS2 tests fetched into `conformance/wpt-css2`).
//!
//! `feather-reftest census` counts the tests of every known suite by kind:
//! reference tests that can be scored now, those that need JavaScript,
//! testharness.js tests, crash tests.
//!
//! `feather-reftest load [path filter]` serves the suite and loads every
//! scorable test and its references with the engine's loader, to show what
//! the loader cannot bring in.
//!
//! `feather-reftest run [path filter]` draws every scorable test and its
//! references with the engine and counts the tests that pass. A test whose
//! picture is one flat colour is not counted even if it matches: an engine
//! that draws nothing matches most references that way. The status
//! of every test goes to `target/reftest/css2.status.txt`; `--compare`
//! with a status file kept from before lists what no longer passes (and
//! makes the exit status 3 if anything does).
//!
//! `feather-reftest show <test path>` draws one test and its references
//! to PNG files, with layout's boxes beside them as text.
//!
//! `feather-reftest chrome` has a real browser (Chrome for Testing, as
//! Playwright keeps it) measure where it puts every element of the same
//! pages, and `feather-reftest boxes` compares the engine with that.

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::path::PathBuf;

use feather_reftest::{NotRun, SUITES, Suite, Test, scan, summary};

mod oracle;
mod score;

fn main() {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    match arguments.first().map(String::as_str) {
        Some("scan") => {
            let (suite, rest) = score::suite_and_arguments(&arguments[1..]);
            let root = rest
                .first()
                .map(PathBuf::from)
                .unwrap_or_else(|| suite.root());
            scan_folder(&root, &suite);
        }
        Some("census") => census(),
        Some("load") => {
            let (suite, rest) = score::suite_and_arguments(&arguments[1..]);
            load_all(&suite, rest.first().map(String::as_str));
        }
        Some("run") => score::run_command(&arguments[1..]),
        Some("show") => score::show_command(&arguments[1..]),
        Some("chrome") => oracle::chrome_command(&arguments[1..]),
        Some("boxes") => oracle::boxes_command(&arguments[1..]),
        _ => {
            eprintln!(
                "usage: feather-reftest scan [folder] [--suite NAME]
                        feather-reftest census
                        feather-reftest load [path filter] [--suite NAME]
                        feather-reftest run [path filter] [--suite NAME] [--threads N] [--compare status-file] [--name NAME] [--list]
                        feather-reftest show <test path> [--suite NAME] [folder for the pictures]
                        feather-reftest chrome [path filter] [--suite NAME]
                        feather-reftest boxes [path filter] [--suite NAME]
                 suites: {}",
                SUITES.map(|suite| suite.name).join(", ")
            );
            std::process::exit(2);
        }
    }
}

fn scan_folder(root: &std::path::Path, suite: &Suite) {
    let started = std::time::Instant::now();
    let manifest = scan(root);
    let tests = &manifest.tests;
    if tests.is_empty() && manifest.other_pages == 0 {
        eprintln!(
            "no tests under {}; fetch them with `node conformance/fetch.mjs {}`",
            root.display(),
            suite.checkout
        );
        std::process::exit(1);
    }
    let count = |keep: &dyn Fn(&Test) -> bool| tests.iter().filter(|test| keep(test)).count();
    let has = |test: &Test, flag: &str| test.flags.iter().any(|known| known == flag);

    println!("{}", root.display());
    println!(
        "{} pages read in {:.1} s: {} reference tests, {} other pages, {} unreadable",
        tests.len() + manifest.other_pages,
        started.elapsed().as_secs_f64(),
        tests.len(),
        manifest.other_pages,
        manifest.unreadable
    );
    println!(
        "  can be scored without JavaScript or a person: {}",
        count(&|test| test.is_static())
    );
    println!("  need a script: {}", count(&|test| test.needs_script));
    let other = &manifest.other_tests;
    println!(
        "  other tests: {} testharness.js pages, {} .any.js/.window.js/.worker.js scripts, {} crash tests ({} without a script), {} manual",
        other.testharness_pages,
        other.script_tests,
        other.crashtests,
        other.static_crashtests,
        other.manual
    );
    println!(
        "  XHTML files: {} (of the scorable ones: {})",
        count(&|test| test.xhtml),
        count(&|test| test.xhtml && test.is_static())
    );
    println!(
        "  scorable and using the Ahem test font: {}; using images: {}",
        count(&|test| test.is_static() && has(test, "ahem")),
        count(&|test| test.is_static() && has(test, "image"))
    );
    println!(
        "  mismatch tests: {}; with a fuzzy allowance: {}",
        count(&|test| !test.mismatches.is_empty()),
        count(&|test| test.fuzzy.is_some())
    );

    let mut flags: BTreeMap<&str, usize> = BTreeMap::new();
    for flag in tests.iter().flat_map(|test| &test.flags) {
        *flags.entry(flag).or_default() += 1;
    }
    let mut flags: Vec<_> = flags.into_iter().collect();
    flags.sort_by(|a, b| b.1.cmp(&a.1));
    let flags: Vec<String> = flags
        .iter()
        .map(|(flag, count)| format!("{flag} {count}"))
        .collect();
    println!("  flags: {}", flags.join(", "));

    println!("\n{:<28} {:>6} {:>9}", "folder", "tests", "scorable");
    for (group, (total, scorable)) in summary(&manifest) {
        println!("{group:<28} {total:>6} {scorable:>9}");
    }
}

/// Counts the tests of every known suite by kind, for the work that
/// scores them: what can be scored now, and what waits for JavaScript.
fn census() {
    println!(
        "{:<16} {:>8} {:>8} {:>8} {:>6} {:>11} {:>8} {:>13} {:>7}",
        "suite",
        "reftests",
        "scorable",
        "needs JS",
        "other",
        "testharness",
        "scripts",
        "crash (no JS)",
        "manual"
    );
    for suite in SUITES {
        let root = suite.root();
        if !root.is_dir() {
            println!(
                "{:<16} not fetched: node conformance/fetch.mjs {}",
                suite.name, suite.checkout
            );
            continue;
        }
        let manifest = scan(&root);
        let tests = &manifest.tests;
        let why = |reason| {
            tests
                .iter()
                .filter(|test| NotRun::of(test) == Some(reason))
                .count()
        };
        let other = &manifest.other_tests;
        println!(
            "{:<16} {:>8} {:>8} {:>8} {:>6} {:>11} {:>8} {:>13} {:>7}",
            suite.name,
            tests.len(),
            tests.iter().filter(|test| test.is_static()).count(),
            why(NotRun::NeedsScript),
            why(NotRun::Unsuitable),
            other.testharness_pages,
            other.script_tests,
            format!("{} ({})", other.crashtests, other.static_crashtests),
            other.manual
        );
    }
    println!(
        "\nreftests: pages naming a reference; scorable: run by `run` now; needs JS: a <script> or reftest-wait;\n\
         other: flagged as unsuitable (svg, interact, paged, ...); testharness: pages loading testharness.js;\n\
         scripts: .any.js, .window.js and .worker.js tests the server wraps in a page; crash: pass by loading\n\
         without a crash (in brackets: without a <script>). Files in resources/, support/ and tools/ are not tests."
    );
}

fn load_all(chosen: &Suite, filter: Option<&str>) {
    let suite = feather_reftest::conformance_dir(chosen.checkout);
    let folder = chosen.root();
    let manifest = scan(&folder);
    let server = match feather_reftest::Server::start(&suite) {
        Ok(server) => server,
        Err(error) => {
            eprintln!("cannot serve {}: {error}", suite.display());
            std::process::exit(1);
        }
    };
    let client = match feather_net::Client::new("FeatherReftest/0.1") {
        Ok(client) => client,
        Err(error) => {
            eprintln!("{error}");
            std::process::exit(1);
        }
    };
    let prefix = format!("{}{}", server.origin(), chosen.server_prefix());

    let pages = feather_reftest::pages(&manifest, server.origin(), &prefix, filter);

    let started = std::time::Instant::now();
    let (mut loaded, mut not_loaded, mut xml_errors) = (0usize, 0usize, 0usize);
    let (mut sheets, mut fonts, mut with_fonts, mut complete) = (0usize, 0usize, 0usize, 0usize);
    let (mut imported, mut pictures, mut with_pictures) = (0usize, 0usize, 0usize);
    let mut reasons: BTreeMap<String, (usize, String)> = BTreeMap::new();
    let mut count = |reason: String, example: &str| {
        let entry = reasons.entry(reason).or_insert((0, example.to_string()));
        entry.0 += 1;
    };
    for address in &pages {
        let path = address.strip_prefix(server.origin()).unwrap_or(address);
        let page = match feather_viewer::load(&client, address) {
            Ok(page) => page,
            Err(error) => {
                not_loaded += 1;
                count(format!("page not loaded: {error}"), path);
                continue;
            }
        };
        if page.status != 200 {
            not_loaded += 1;
            count(
                format!("page not loaded: the server answered {}", page.status),
                path,
            );
            continue;
        }
        loaded += 1;
        if page.xml_error.is_some() {
            xml_errors += 1;
            count("XML error".into(), path);
        }
        sheets += page.sheets.len();
        imported += page
            .sheets
            .iter()
            .filter(|sheet| matches!(sheet.source, feather_viewer::SheetSource::Imported(_)))
            .count();
        fonts += page.fonts.len();
        with_fonts += usize::from(!page.fonts.is_empty());
        for (_, reason) in &page.failed {
            count(format!("stylesheet or font: {reason}"), path);
        }
        // Which pictures a page shows is known once its styles are.
        let options = feather_viewer::RenderOptions {
            width: 800,
            height: 600,
            scale: 1.0,
            ..feather_viewer::RenderOptions::default()
        };
        let drawn = match feather_viewer::render(&page, &client, &options) {
            Ok(drawn) => drawn,
            Err(error) => {
                count(format!("not drawn: {error}"), path);
                continue;
            }
        };
        pictures += drawn.images.len();
        with_pictures += usize::from(!drawn.images.is_empty());
        for (_, reason) in &drawn.images.failed {
            count(format!("picture: {reason}"), path);
        }
        for (_, reason) in &drawn.rejected_fonts {
            count(format!("font not usable: {reason}"), path);
        }
        let whole = page.failed.is_empty()
            && drawn.images.failed.is_empty()
            && drawn.rejected_fonts.is_empty();
        complete += usize::from(whole);
    }
    println!(
        "{} pages (scorable tests and their references) in {:.1} s",
        pages.len(),
        started.elapsed().as_secs_f64()
    );
    println!("  loaded: {loaded}; not loaded: {not_loaded}; XML errors: {xml_errors}");
    println!("  loaded with every stylesheet, font and picture they ask for: {complete}");
    println!(
        "  stylesheets: {sheets}, of them imported: {imported}; font files: {fonts}, on {with_fonts} pages; pictures: {pictures}, on {with_pictures} pages"
    );
    for (reason, (times, example)) in &reasons {
        println!("  {times:>6}  {reason}  (for example {example})");
    }
}
