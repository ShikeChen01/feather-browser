//! Turns a [`Run`] into the printed report, the JSON result file and the
//! one-line-per-test status file that later runs are compared with.

use super::runner::{Run, Status, TestResult};
use std::collections::BTreeMap;
use std::fmt::Write as _;

/// Passed and total, counted in tests (files).
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct Count {
    pub passed: usize,
    pub total: usize,
}

impl Count {
    pub fn percent(self) -> f64 {
        if self.total == 0 {
            100.0
        } else {
            self.passed as f64 * 100.0 / self.total as f64
        }
    }

    pub fn failed(self) -> usize {
        self.total - self.passed
    }

    fn add(&mut self, passed: bool) {
        self.total += 1;
        self.passed += usize::from(passed);
    }
}

/// The numbers of a run.
#[derive(Default, Debug)]
pub struct Summary {
    /// Tests run (skipped ones are not in `total`).
    pub tests: Count,
    /// Runs: a test in sloppy and in strict mode counts twice.
    pub scenarios: Count,
    pub skipped: usize,
    pub crashes: usize,
    /// `language`, `built-ins`, ...
    pub top: BTreeMap<String, Count>,
    /// `language/expressions`, `built-ins/Array`, ...
    pub directories: BTreeMap<String, Count>,
    /// Per feature tag: tests tagged with it. Untagged tests are under
    /// [`NO_FEATURE`].
    pub features: BTreeMap<String, Count>,
    /// Files whose front matter was not fully understood.
    pub metadata_problems: usize,
}

/// The group of tests that carry no `features` tag.
pub const NO_FEATURE: &str = "(no feature tag)";

/// The first two components of a test's folder: `language/expressions` for
/// `language/expressions/addition/x.js`, `staging` for `staging/x.js`.
pub fn directory_of(name: &str) -> &str {
    let mut slashes = name.match_indices('/').map(|(at, _)| at);
    match (slashes.next(), slashes.next()) {
        (Some(_), Some(second)) => &name[..second],
        (Some(first), None) => &name[..first],
        _ => "",
    }
}

fn top_of(name: &str) -> &str {
    name.split('/').next().unwrap_or("")
}

pub fn summarize(run: &Run) -> Summary {
    let mut summary = Summary::default();
    for result in &run.results {
        if !result.metadata_problems.is_empty() {
            summary.metadata_problems += 1;
        }
        let passed = match &result.status {
            Status::Skip(_) => {
                summary.skipped += 1;
                continue;
            }
            Status::Pass => true,
            Status::Fail(failures) => {
                summary.crashes += failures.iter().filter(|(_, f)| f.crash).count();
                summary.scenarios.total += failures.len();
                false
            }
        };
        // Runs that did not fail passed.
        let failed_runs = match &result.status {
            Status::Fail(failures) => failures.len(),
            _ => 0,
        };
        summary.scenarios.total += result.runs - failed_runs;
        summary.scenarios.passed += result.runs - failed_runs;
        summary.tests.add(passed);
        summary
            .top
            .entry(top_of(&result.name).to_string())
            .or_default()
            .add(passed);
        summary
            .directories
            .entry(directory_of(&result.name).to_string())
            .or_default()
            .add(passed);
        if result.features.is_empty() {
            summary
                .features
                .entry(NO_FEATURE.to_string())
                .or_default()
                .add(passed);
        }
        for feature in &result.features {
            summary
                .features
                .entry(feature.clone())
                .or_default()
                .add(passed);
        }
    }
    summary
}

/// The `count` directories with the lowest pass rate, weakest first; among
/// equals the one with more failures comes first.
pub fn weakest(summary: &Summary, count: usize) -> Vec<(&str, Count)> {
    let mut all: Vec<(&str, Count)> = summary
        .directories
        .iter()
        .map(|(name, count)| (name.as_str(), *count))
        .collect();
    all.sort_by(|a, b| {
        a.1.percent()
            .total_cmp(&b.1.percent())
            .then(b.1.failed().cmp(&a.1.failed()))
            .then(a.0.cmp(b.0))
    });
    all.truncate(count);
    all
}

fn row(out: &mut String, name: &str, count: Count) {
    let _ = writeln!(
        out,
        "  {name:<44} {:>6}/{:<6} {:6.2}%",
        count.passed,
        count.total,
        count.percent()
    );
}

/// How much of the failure list to print.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Listing {
    /// Totals and tables only.
    None,
    /// Up to this many failing tests per feature.
    Some(usize),
    All,
}

/// The printed report.
pub fn render(run: &Run, summary: &Summary, listing: Listing) -> String {
    let mut out = String::new();
    let commit = run.commit.get(..12).unwrap_or(&run.commit);
    let _ = writeln!(
        out,
        "test262 at {commit}, engine {} (through the {} phase), {:.1} s",
        run.engine,
        run.last_phase.name(),
        run.elapsed.as_secs_f64()
    );
    if run.crlf_checkout {
        out.push_str(
            "note: the checkout has CR LF line endings (git core.autocrlf); the runner converts them back to LF\n",
        );
    }
    let broken: Vec<_> = run.harness.iter().filter(|(_, e)| e.is_some()).collect();
    let _ = writeln!(
        out,
        "harness files that parse  {}/{}",
        run.harness.len() - broken.len(),
        run.harness.len()
    );
    for (name, error) in broken {
        let _ = writeln!(
            out,
            "  harness/{name}: {}",
            error.as_deref().unwrap_or_default()
        );
    }
    let _ = writeln!(
        out,
        "\ntests      {:>6}/{:<6} {:6.2}%   (a test passes when all of its runs pass)",
        summary.tests.passed,
        summary.tests.total,
        summary.tests.percent()
    );
    let _ = writeln!(
        out,
        "runs       {:>6}/{:<6} {:6.2}%   (sloppy and strict counted separately)",
        summary.scenarios.passed,
        summary.scenarios.total,
        summary.scenarios.percent()
    );
    let _ = writeln!(
        out,
        "skipped    {:>6}\ncrashes    {:>6}",
        summary.skipped, summary.crashes
    );
    if summary.metadata_problems > 0 {
        let _ = writeln!(
            out,
            "metadata not fully understood in {} files",
            summary.metadata_problems
        );
    }

    out.push_str("\nby top-level folder\n");
    for (name, count) in &summary.top {
        row(&mut out, name, *count);
    }
    out.push_str("\nby directory\n");
    for (name, count) in &summary.directories {
        row(&mut out, name, *count);
    }
    out.push_str("\nweakest directories\n");
    for (name, count) in weakest(summary, 10) {
        if count.failed() > 0 {
            row(&mut out, name, count);
        }
    }

    if listing == Listing::None || summary.tests.failed() == 0 {
        return out;
    }
    out.push_str(
        "\nfailures by feature (failed/tagged; a test with several tags is in each group)\n",
    );
    let mut groups: BTreeMap<&str, Vec<&TestResult>> = BTreeMap::new();
    for result in &run.results {
        if !matches!(result.status, Status::Fail(_)) {
            continue;
        }
        if result.features.is_empty() {
            groups.entry(NO_FEATURE).or_default().push(result);
        }
        for feature in &result.features {
            groups.entry(feature).or_default().push(result);
        }
    }
    let mut ordered: Vec<_> = groups.into_iter().collect();
    ordered.sort_by(|a, b| b.1.len().cmp(&a.1.len()).then(a.0.cmp(b.0)));
    for (feature, results) in ordered {
        let tagged = summary.features.get(feature).map_or(0, |c| c.total);
        let _ = writeln!(out, "  {feature}: {}/{tagged}", results.len());
        let shown = match listing {
            Listing::Some(n) => n.min(results.len()),
            _ => results.len(),
        };
        for result in &results[..shown] {
            let Status::Fail(failures) = &result.status else {
                continue;
            };
            let modes: Vec<&str> = failures.iter().map(|(mode, _)| mode.name()).collect();
            let _ = writeln!(out, "    {} [{}]", result.name, modes.join(", "));
            if let Some((_, failure)) = failures.first() {
                let _ = writeln!(
                    out,
                    "      expected {}; got {}",
                    failure.expected, failure.got
                );
            }
        }
        if shown < results.len() {
            let _ = writeln!(out, "    ... and {} more", results.len() - shown);
        }
    }
    out
}

/// One line per test, `pass`, `fail` or `skip` and the path, sorted by path.
/// Small enough to keep and to compare a later run with ([`compare`]).
pub fn status_file(run: &Run) -> String {
    let mut out = String::new();
    for result in &run.results {
        let word = match result.status {
            Status::Pass => "pass",
            Status::Fail(_) => "fail",
            Status::Skip(_) => "skip",
        };
        let _ = writeln!(out, "{word} {}", result.name);
    }
    out
}

/// Tests whose status differs between an earlier status file and this run:
/// (newly failing, newly passing). Tests present in only one of the two are
/// ignored, so a filtered run can be compared with a full one.
pub fn compare<'a>(earlier: &str, run: &'a Run) -> (Vec<&'a str>, Vec<&'a str>) {
    let mut before = BTreeMap::new();
    for line in earlier.lines() {
        if let Some((word, name)) = line.split_once(' ') {
            before.insert(name, word);
        }
    }
    let mut regressions = Vec::new();
    let mut progressions = Vec::new();
    for result in &run.results {
        let was = before.get(result.name.as_str()).copied();
        match (&result.status, was) {
            (Status::Fail(_), Some("pass")) => regressions.push(result.name.as_str()),
            (Status::Pass, Some("fail")) => progressions.push(result.name.as_str()),
            _ => {}
        }
    }
    (regressions, progressions)
}

fn json_string(out: &mut String, text: &str) {
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

fn json_counts(out: &mut String, key: &str, label: &str, counts: &BTreeMap<String, Count>) {
    let _ = write!(out, "  \"{key}\": [");
    for (index, (name, count)) in counts.iter().enumerate() {
        out.push_str(if index == 0 { "\n" } else { ",\n" });
        let _ = write!(out, "    {{\"{label}\": ");
        json_string(out, name);
        let _ = write!(
            out,
            ", \"passed\": {}, \"total\": {}}}",
            count.passed, count.total
        );
    }
    out.push_str("\n  ],\n");
}

/// The machine-readable result: totals, the per-directory and per-feature
/// tables, and every failing or skipped test with its reason.
pub fn to_json(run: &Run, summary: &Summary) -> String {
    let mut out = String::from("{\n  \"suite\": \"test262\",\n  \"commit\": ");
    json_string(&mut out, &run.commit);
    out.push_str(",\n  \"engine\": ");
    json_string(&mut out, run.engine);
    out.push_str(",\n  \"last_phase\": ");
    json_string(&mut out, run.last_phase.name());
    let _ = write!(
        out,
        ",\n  \"crlf_checkout\": {},\n  \"seconds\": {:.3},\n",
        run.crlf_checkout,
        run.elapsed.as_secs_f64()
    );
    let _ = writeln!(
        out,
        "  \"tests\": {{\"passed\": {}, \"total\": {}}},",
        summary.tests.passed, summary.tests.total
    );
    let _ = writeln!(
        out,
        "  \"runs\": {{\"passed\": {}, \"total\": {}}},",
        summary.scenarios.passed, summary.scenarios.total
    );
    let _ = writeln!(
        out,
        "  \"skipped\": {},\n  \"crashes\": {},",
        summary.skipped, summary.crashes
    );
    out.push_str("  \"harness\": [");
    for (index, (name, error)) in run.harness.iter().enumerate() {
        out.push_str(if index == 0 { "\n" } else { ",\n" });
        out.push_str("    {\"file\": ");
        json_string(&mut out, name);
        out.push_str(", \"error\": ");
        match error {
            Some(error) => json_string(&mut out, error),
            None => out.push_str("null"),
        }
        out.push('}');
    }
    out.push_str("\n  ],\n");
    json_counts(&mut out, "top", "folder", &summary.top);
    json_counts(&mut out, "directories", "directory", &summary.directories);
    json_counts(&mut out, "features", "feature", &summary.features);

    out.push_str("  \"failures\": [");
    let mut first = true;
    for result in &run.results {
        let Status::Fail(failures) = &result.status else {
            continue;
        };
        for (mode, failure) in failures {
            out.push_str(if first { "\n" } else { ",\n" });
            first = false;
            out.push_str("    {\"test\": ");
            json_string(&mut out, &result.name);
            out.push_str(", \"mode\": ");
            json_string(&mut out, mode.name());
            out.push_str(", \"features\": [");
            for (index, feature) in result.features.iter().enumerate() {
                if index > 0 {
                    out.push_str(", ");
                }
                json_string(&mut out, feature);
            }
            out.push_str("], \"expected\": ");
            json_string(&mut out, &failure.expected);
            out.push_str(", \"got\": ");
            json_string(&mut out, &failure.got);
            let _ = write!(out, ", \"crash\": {}}}", failure.crash);
        }
    }
    out.push_str("\n  ],\n  \"skipped_tests\": [");
    first = true;
    for result in &run.results {
        let Status::Skip(reason) = &result.status else {
            continue;
        };
        out.push_str(if first { "\n" } else { ",\n" });
        first = false;
        out.push_str("    {\"test\": ");
        json_string(&mut out, &result.name);
        out.push_str(", \"reason\": ");
        json_string(&mut out, reason);
        out.push('}');
    }
    out.push_str("\n  ],\n  \"metadata_problems\": [");
    first = true;
    for result in &run.results {
        if result.metadata_problems.is_empty() {
            continue;
        }
        out.push_str(if first { "\n" } else { ",\n" });
        first = false;
        out.push_str("    {\"test\": ");
        json_string(&mut out, &result.name);
        out.push_str(", \"problems\": ");
        json_string(&mut out, &result.metadata_problems.join("; "));
        out.push('}');
    }
    out.push_str("\n  ]\n}\n");
    out
}
