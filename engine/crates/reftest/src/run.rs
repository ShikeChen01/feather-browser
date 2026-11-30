//! Running reference tests: draw the test, draw what it names, compare.

use std::collections::{BTreeMap, HashMap};

use crate::{Difference, Fuzzy, Manifest, Picture, Test, compare};

/// The window every page is drawn into, in CSS pixels: the size the
/// browsers' own runs use.
pub const VIEWPORT: (u32, u32) = (800, 600);

/// Something that can draw the page at an address into a picture of
/// [`VIEWPORT`] size. The engine's viewer is one; tests use stand-ins.
pub trait Renderer {
    fn render(&mut self, url: &str) -> Result<Picture, String>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Pass,
    /// No reference held. Names the first one that did not and how the
    /// two pictures compared.
    Fail {
        reference: String,
        /// The test was required to look different from this reference.
        mismatch: bool,
        difference: Difference,
    },
    /// The test or a reference could not be drawn.
    Error(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TestResult {
    pub path: String,
    pub outcome: Outcome,
    /// The test's picture is one colour from corner to corner. Such a test
    /// that passes is not counted: an engine that draws nothing at all
    /// "matches" most references, which are then just as empty.
    pub flat: bool,
}

impl TestResult {
    /// Passed, and by drawing something.
    pub fn counts(&self) -> bool {
        self.outcome == Outcome::Pass && !self.flat
    }
}

/// Why a reference test was not run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotRun {
    /// It has a `<script>` or waits for one (`reftest-wait`): it is run
    /// once pages have JavaScript.
    NeedsScript,
    /// A flag says it needs a person, a printer, a user stylesheet and the
    /// like ([`Test::UNSUITABLE_FLAGS`]).
    Unsuitable,
}

impl NotRun {
    /// Why `test` is not run, or `None` if it is.
    pub fn of(test: &Test) -> Option<NotRun> {
        if test.needs_script {
            Some(NotRun::NeedsScript)
        } else if !test.is_static() {
            Some(NotRun::Unsuitable)
        } else {
            None
        }
    }

    /// Its word in the status file.
    pub fn word(self) -> &'static str {
        match self {
            NotRun::NeedsScript => "NEEDSJS",
            NotRun::Unsuitable => "SKIP",
        }
    }
}

/// The results of a run, in the order the tests were given.
#[derive(Debug, Default)]
pub struct Run {
    pub results: Vec<TestResult>,
    /// Tests that were found and not run, with the reason. They are
    /// neither passes nor failures, but are listed so that none is lost.
    pub not_run: Vec<(String, NotRun)>,
}

impl Run {
    /// Tests not run for that reason.
    pub fn not_run(&self, reason: NotRun) -> usize {
        self.not_run
            .iter()
            .filter(|(_, why)| *why == reason)
            .count()
    }

    /// Tests that passed by drawing something ([`TestResult::counts`]).
    pub fn passed(&self) -> usize {
        self.results.iter().filter(|result| result.counts()).count()
    }

    /// Tests that match their reference only in being one flat colour.
    pub fn flat_matches(&self) -> usize {
        self.results
            .iter()
            .filter(|result| result.outcome == Outcome::Pass && result.flat)
            .count()
    }

    /// Tests during which the renderer reported a crash: an error whose
    /// reason has [`CRASH`] in it.
    pub fn crashes(&self) -> Vec<&TestResult> {
        self.results
            .iter()
            .filter(|result| matches!(&result.outcome, Outcome::Error(reason) if reason.contains(CRASH)))
            .collect()
    }

    /// Passed and total for each group: the first folder of the path.
    pub fn by_group(&self) -> BTreeMap<String, (usize, usize)> {
        let mut groups: BTreeMap<String, (usize, usize)> = BTreeMap::new();
        for result in &self.results {
            let entry = groups.entry(crate::group_of(&result.path)).or_default();
            entry.0 += usize::from(result.counts());
            entry.1 += 1;
        }
        groups
    }

    /// One line per test, sorted by path: `PASS`, `FLAT` (matches, but the
    /// picture is one flat colour, so it does not count), `FAIL` or `ERROR`,
    /// or for a test not run `NEEDSJS` or `SKIP` ([`NotRun`]), then the
    /// path. A file to keep and to compare the next run against.
    pub fn status_text(&self) -> String {
        let mut lines: Vec<(&str, &str)> = self
            .results
            .iter()
            .map(|result| {
                let word = match result.outcome {
                    Outcome::Pass if result.flat => "FLAT",
                    Outcome::Pass => "PASS",
                    Outcome::Fail { .. } => "FAIL",
                    Outcome::Error(_) => "ERROR",
                };
                (result.path.as_str(), word)
            })
            .chain(
                self.not_run
                    .iter()
                    .map(|(path, why)| (path.as_str(), why.word())),
            )
            .collect();
        lines.sort();
        lines
            .iter()
            .map(|(path, word)| {
                format!(
                    "{word} {path}
"
                )
            })
            .collect()
    }

    /// Tests that passed according to `earlier` (a [`status_text`] of
    /// another run) and do not pass now.
    ///
    /// [`status_text`]: Run::status_text
    pub fn regressions(&self, earlier: &str) -> Vec<&TestResult> {
        let passed: std::collections::HashSet<&str> = earlier
            .lines()
            .filter_map(|line| line.strip_prefix("PASS "))
            .collect();
        self.results
            .iter()
            .filter(|result| !result.counts() && passed.contains(result.path.as_str()))
            .collect()
    }
}

/// What a renderer puts at the start of its error when the engine
/// panicked instead of drawing.
pub const CRASH: &str = "CRASH: ";

/// How many references in a row are followed (a reference may itself name
/// a reference) before the test counts as failed.
const MAX_CHAIN: usize = 16;

/// Whether every pixel of a picture is the same.
fn is_flat(picture: &Picture) -> bool {
    let mut pixels = picture.rgba.chunks_exact(4);
    let Some(first) = pixels.next() else {
        return true;
    };
    pixels.all(|pixel| pixel == first)
}

/// Pictures of references kept for the next test that names the same one.
const KEPT_PICTURES: usize = 48;

/// Draws each of `tests` and decides it by web-platform-tests' rules.
///
/// `prefix` is the address of the scanned folder on the server, ending in
/// a slash: tests are at `prefix` + their path. `origin` is the server
/// itself, for references named from its root. `manifest` is consulted for
/// references that have references of their own.
pub fn run(
    tests: &[&Test],
    manifest: &Manifest,
    origin: &str,
    prefix: &str,
    renderer: &mut dyn Renderer,
    mut progress: impl FnMut(&TestResult),
) -> Run {
    let mut session = Session::new(manifest, origin, prefix, renderer);
    let mut run = Run::default();
    for test in tests {
        let result = session.test(test);
        progress(&result);
        run.results.push(result);
    }
    run
}

/// One renderer working through tests, remembering the pictures of
/// references so that a reference shared by many tests is drawn once.
/// Several sessions, each with a renderer of its own, can share the work
/// of a run between threads.
pub struct Session<'a> {
    by_path: HashMap<&'a str, &'a Test>,
    origin: &'a str,
    prefix: &'a str,
    renderer: &'a mut dyn Renderer,
    kept: HashMap<String, Picture>,
}

impl<'a> Session<'a> {
    /// See [`run`] for `origin` and `prefix`.
    pub fn new(
        manifest: &'a Manifest,
        origin: &'a str,
        prefix: &'a str,
        renderer: &'a mut dyn Renderer,
    ) -> Session<'a> {
        Session {
            by_path: manifest
                .tests
                .iter()
                .map(|test| (test.path.as_str(), test))
                .collect(),
            origin,
            prefix,
            renderer,
            kept: HashMap::new(),
        }
    }

    /// Draws one test and what it names, and decides it.
    pub fn test(&mut self, test: &Test) -> TestResult {
        let (outcome, flat) = match self.draw(&test.path, false) {
            Ok(picture) => {
                let mut seen = vec![test.path.as_str()];
                (self.decide(test, &picture, &mut seen), is_flat(&picture))
            }
            Err(reason) => (Outcome::Error(reason), false),
        };
        TestResult {
            path: test.path.clone(),
            outcome,
            flat,
        }
    }

    /// The picture of the page at a manifest path (or a path from the
    /// server's root, starting with a slash).
    fn draw(&mut self, path: &str, keep: bool) -> Result<Picture, String> {
        if let Some(picture) = self.kept.get(path) {
            return Ok(picture.clone());
        }
        let url = crate::address(self.origin, self.prefix, path);
        let picture = self
            .renderer
            .render(&url)
            .map_err(|reason| format!("{path}: {reason}"))?;
        let expected = (VIEWPORT.0 as usize) * (VIEWPORT.1 as usize) * 4;
        if (picture.width, picture.height) != VIEWPORT || picture.rgba.len() != expected {
            return Err(format!(
                "{path}: the picture is {} x {} with {} bytes, not {} x {}",
                picture.width,
                picture.height,
                picture.rgba.len(),
                VIEWPORT.0,
                VIEWPORT.1
            ));
        }
        if keep {
            if self.kept.len() >= KEPT_PICTURES {
                self.kept.clear();
            }
            self.kept.insert(path.to_string(), picture.clone());
        }
        Ok(picture)
    }

    /// web-platform-tests' rule: a test passes if one of its references
    /// holds, and a reference that names references of its own holds only
    /// if one of those does as well. `seen` is the chain of pages that led
    /// here: references may name each other in a circle, and a page is not
    /// gone through twice.
    fn decide<'t>(&mut self, test: &'t Test, picture: &Picture, seen: &mut Vec<&'t str>) -> Outcome
    where
        'a: 't,
    {
        let fuzzy = test.fuzzy.as_deref().and_then(Fuzzy::parse);
        let references = test
            .matches
            .iter()
            .map(|reference| (reference, false))
            .chain(test.mismatches.iter().map(|reference| (reference, true)));
        let mut first_failure = None;
        for (reference, mismatch) in references {
            let drawn = match self.draw(reference, true) {
                Ok(drawn) => drawn,
                Err(reason) => {
                    first_failure.get_or_insert(Outcome::Error(reason));
                    continue;
                }
            };
            let difference = compare(picture, &drawn);
            let same = match fuzzy {
                Some(fuzzy) => fuzzy.allows(&difference),
                None => difference.is_identical(),
            };
            if same == mismatch {
                first_failure.get_or_insert(Outcome::Fail {
                    reference: reference.clone(),
                    mismatch,
                    difference,
                });
                continue;
            }
            let chained = self
                .by_path
                .get(reference.as_str())
                .copied()
                .filter(|_| !seen.contains(&reference.as_str()));
            let outcome = match chained {
                None => Outcome::Pass,
                Some(_) if seen.len() >= MAX_CHAIN => {
                    Outcome::Error(format!("{reference}: the chain of references is too long"))
                }
                Some(next) => {
                    seen.push(next.path.as_str());
                    let outcome = self.decide(next, &drawn, seen);
                    seen.pop();
                    outcome
                }
            };
            if outcome == Outcome::Pass {
                return Outcome::Pass;
            }
            first_failure.get_or_insert(outcome);
        }
        first_failure.unwrap_or_else(|| Outcome::Error("the test names no reference".into()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Draws every page as one flat shade of grey chosen by its name, and
    /// counts how often each address was asked for.
    #[derive(Default)]
    struct Flat {
        asked: HashMap<String, usize>,
    }

    impl Renderer for Flat {
        fn render(&mut self, url: &str) -> Result<Picture, String> {
            *self.asked.entry(url.to_string()).or_default() += 1;
            let named = |name: &str| url.ends_with(name);
            if named("/broken.html") || named("/missing.html") {
                return Err("cannot be drawn".into());
            }
            let shade = if named("/eleven.html") {
                11
            } else if named("/twenty.html") {
                20
            } else {
                10
            };
            let (width, height) = if named("/small.html") {
                (1, 1)
            } else {
                VIEWPORT
            };
            let mut rgba = vec![shade; (width * height * 4) as usize];
            // Something is drawn on every page but the ones named flat.
            if !named("/flat.html") && !named("/flat-ref.html") {
                rgba[..4].fill(200);
            }
            Ok(Picture {
                width,
                height,
                rgba,
            })
        }
    }

    fn test(path: &str, matches: &[&str], mismatches: &[&str]) -> Test {
        Test {
            path: path.into(),
            matches: matches.iter().map(|path| path.to_string()).collect(),
            mismatches: mismatches.iter().map(|path| path.to_string()).collect(),
            flags: Vec::new(),
            needs_script: false,
            xhtml: false,
            fuzzy: None,
        }
    }

    #[test]
    fn outcomes_follow_the_reference_rules() {
        let mut fuzzy = test("box/fuzzy.html", &["ref/eleven.html"], &[]);
        fuzzy.fuzzy = Some("maxDifference=0-1;totalPixels=0-480000".into());
        let manifest = Manifest {
            tests: vec![
                test("box/same.html", &["ref/ten.html"], &[]),
                test("box/different.html", &["ref/twenty.html"], &[]),
                test("box/either.html", &["ref/twenty.html", "ref/ten.html"], &[]),
                test("box/must-differ.html", &[], &["ref/twenty.html"]),
                test("box/must-differ-but-same.html", &[], &["ref/ten.html"]),
                fuzzy,
                test("box/from-root.html", &["/shared/ten.html"], &[]),
                test("box/broken.html", &["ref/ten.html"], &[]),
                test("box/broken-reference.html", &["ref/missing.html"], &[]),
                test("box/small.html", &["ref/ten.html"], &[]),
                // A chain: the reference is itself a test.
                test("chain/start.html", &["chain/middle.html"], &[]),
                test("chain/middle.html", &["ref/twenty.html"], &[]),
                test("chain/good-start.html", &["chain/good-middle.html"], &[]),
                test("chain/good-middle.html", &["ref/ten.html"], &[]),
                // References that name each other in a circle.
                test("loop/a.html", &["loop/b.html"], &[]),
                test("loop/b.html", &["loop/a.html"], &[]),
                test("loop/c.html", &["loop/a.html", "ref/twenty.html"], &[]),
                // Matches, but only as one flat colour matches another.
                test("box/flat.html", &["ref/flat-ref.html"], &[]),
            ],
            ..Manifest::default()
        };
        let mut renderer = Flat::default();

        let tests: Vec<&Test> = manifest.tests.iter().collect();
        let mut seen = 0;
        let run = run(
            &tests,
            &manifest,
            "http://server",
            "http://server/css/",
            &mut renderer,
            |_| seen += 1,
        );
        assert_eq!(seen, tests.len());
        let outcome = |path: &str| {
            &run.results
                .iter()
                .find(|result| result.path == path)
                .unwrap()
                .outcome
        };
        let all = VIEWPORT.0 as u64 * VIEWPORT.1 as u64;

        assert_eq!(*outcome("box/same.html"), Outcome::Pass);
        assert_eq!(
            *outcome("box/different.html"),
            Outcome::Fail {
                reference: "ref/twenty.html".into(),
                mismatch: false,
                difference: Difference {
                    size_differs: false,
                    pixels: all - 1,
                    largest: 10
                },
            }
        );
        assert_eq!(*outcome("box/either.html"), Outcome::Pass);
        assert_eq!(*outcome("box/must-differ.html"), Outcome::Pass);
        assert!(matches!(
            outcome("box/must-differ-but-same.html"),
            Outcome::Fail { mismatch: true, .. }
        ));
        assert_eq!(*outcome("box/fuzzy.html"), Outcome::Pass);
        assert_eq!(*outcome("box/from-root.html"), Outcome::Pass);
        assert!(
            matches!(outcome("box/broken.html"), Outcome::Error(reason) if reason.contains("box/broken.html"))
        );
        assert!(
            matches!(outcome("box/broken-reference.html"), Outcome::Error(reason) if reason.contains("ref/missing.html"))
        );
        assert!(
            matches!(outcome("box/small.html"), Outcome::Error(reason) if reason.contains("1 x 1"))
        );
        // The test matches its reference, but the reference fails its own.
        assert!(matches!(
            outcome("chain/start.html"),
            Outcome::Fail { reference, .. } if reference == "ref/twenty.html"
        ));
        assert_eq!(*outcome("chain/good-start.html"), Outcome::Pass);
        assert_eq!(*outcome("loop/a.html"), Outcome::Pass);
        assert_eq!(*outcome("loop/b.html"), Outcome::Pass);
        assert_eq!(*outcome("loop/c.html"), Outcome::Pass);
        // A flat picture matching a flat reference passes by the rules
        // and is not counted.
        assert_eq!(*outcome("box/flat.html"), Outcome::Pass);
        let flat: Vec<&str> = run
            .results
            .iter()
            .filter(|result| result.flat)
            .map(|result| result.path.as_str())
            .collect();
        assert_eq!(flat, ["box/flat.html"]);
        assert_eq!(run.flat_matches(), 1);

        // References were fetched from the right place, and a shared one
        // was drawn once.
        assert_eq!(
            renderer.asked.get("http://server/css/ref/ten.html"),
            Some(&1)
        );
        assert_eq!(
            renderer.asked.get("http://server/shared/ten.html"),
            Some(&1)
        );
        assert_eq!(
            renderer.asked.get("http://server/css/box/same.html"),
            Some(&1)
        );

        assert!(matches!(outcome("chain/middle.html"), Outcome::Fail { .. }));
        assert_eq!(*outcome("chain/good-middle.html"), Outcome::Pass);
        assert_eq!(run.passed(), 10, "{:#?}", run.results);
        let groups = run.by_group();
        assert_eq!(groups["box"], (5, 11));
        assert_eq!(groups["chain"], (2, 4));
        assert_eq!(groups["loop"], (3, 3));

        let mut run = run;
        run.not_run = vec![
            ("box/a-scripted.html".into(), NotRun::NeedsScript),
            ("box/zz-printed.html".into(), NotRun::Unsuitable),
        ];
        assert_eq!(run.not_run(NotRun::NeedsScript), 1);
        assert_eq!(run.passed(), 10, "tests not run are not counted");
        let status = run.status_text();
        assert!(status.contains("NEEDSJS box/a-scripted.html\n"), "{status}");
        assert!(status.contains("SKIP box/zz-printed.html\n"), "{status}");
        let first_two = "NEEDSJS box/a-scripted.html
ERROR box/broken-reference.html
ERROR box/broken.html
";
        assert!(status.starts_with(first_two), "{status}");
        assert!(status.contains(
            "PASS box/same.html
"
        ));
        assert!(status.contains(
            "FLAT box/flat.html
"
        ));
        let earlier = "PASS box/different.html
PASS box/same.html
FAIL box/either.html
PASS box/flat.html
";
        let regressions: Vec<&str> = run
            .regressions(earlier)
            .iter()
            .map(|result| result.path.as_str())
            .collect();
        assert_eq!(regressions, ["box/different.html", "box/flat.html"]);
    }
}
