//! Scores the engine on reference tests: a test page and its reference
//! page must draw the same picture (or, for a mismatch test, different
//! ones). This is how web-platform-tests checks layout without anybody
//! looking at a screen.
//!
//! [`scan`] reads a folder of tests with the engine's own HTML and XML
//! parsers and works out which files are tests, what they are compared
//! with, and what they need. [`Server`] serves the suite the way the
//! web-platform-tests server does, [`run`] draws each test and its
//! references through a [`Renderer`], and [`compare`] tells whether two
//! pictures count as equal.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use feather_dom::atom;
use feather_viewer::{Syntax, elements};

mod engine;
mod run;
mod server;

pub use engine::Engine;
pub use run::{CRASH, Outcome, Renderer, Run, Session, TestResult, VIEWPORT, run};
pub use server::Server;

/// One reference test found on disk.
#[derive(Debug, Clone)]
pub struct Test {
    /// Path below the scanned root, with forward slashes.
    pub path: String,
    /// Pages this one must look the same as.
    pub matches: Vec<String>,
    /// Pages this one must look different from.
    pub mismatches: Vec<String>,
    /// The words of `<meta name=flags>`: `ahem`, `image`, `interact`, ...
    pub flags: Vec<String>,
    /// The page contains a `<script>` or waits for one (`reftest-wait`).
    pub needs_script: bool,
    /// An XHTML file, which needs an XML parser to be read correctly.
    pub xhtml: bool,
    /// `<meta name=fuzzy>`: how much difference the test's author allows.
    pub fuzzy: Option<String>,
}

impl Test {
    /// Flags meaning the test cannot be judged from one still picture of a
    /// default page: it needs a person, a printer, a user stylesheet, an
    /// animation, scripting, or another document format.
    pub const UNSUITABLE_FLAGS: [&'static str; 11] = [
        "interact",
        "paged",
        "userstyle",
        "animated",
        "dom",
        "history",
        "nonHTML",
        "scroll",
        "svg",
        "speech",
        "http",
    ];

    /// Whether a static renderer without JavaScript can be scored on it.
    pub fn is_static(&self) -> bool {
        !self.needs_script
            && !self
                .flags
                .iter()
                .any(|flag| Self::UNSUITABLE_FLAGS.contains(&flag.as_str()))
    }

    /// The first folder of the path, used to group results.
    pub fn group(&self) -> &str {
        self.path.split('/').next().unwrap_or("")
    }
}

#[derive(Debug, Default)]
pub struct Manifest {
    pub tests: Vec<Test>,
    /// Page files that are not tests: references, support pages, and tests
    /// that only a person can judge.
    pub other_pages: usize,
    /// Files that could not be read.
    pub unreadable: usize,
}

/// Reads every page under `root` and returns the reference tests among
/// them, sorted by path.
pub fn scan(root: &Path) -> Manifest {
    let mut manifest = Manifest::default();
    let mut pending = vec![root.to_path_buf()];
    while let Some(dir) = pending.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() {
                pending.push(path);
                continue;
            }
            let extension = path
                .extension()
                .and_then(|extension| extension.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            if !matches!(extension.as_str(), "html" | "htm" | "xht" | "xhtml") {
                continue;
            }
            let Ok(bytes) = std::fs::read(&path) else {
                manifest.unreadable += 1;
                continue;
            };
            let relative = relative_path(root, &path);
            let xhtml = matches!(extension.as_str(), "xht" | "xhtml");
            match read_test(&bytes, relative, xhtml) {
                Some(test) => manifest.tests.push(test),
                None => manifest.other_pages += 1,
            }
        }
    }
    manifest.tests.sort_by(|a, b| a.path.cmp(&b.path));
    manifest
}

fn relative_path(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .components()
        .map(|part| part.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}

/// Parses one page and returns it as a test if it names a reference.
fn read_test(bytes: &[u8], path: String, xhtml: bool) -> Option<Test> {
    // A page that is not well-formed XML is still looked at: a browser
    // shows what came before the error.
    let syntax = if xhtml { Syntax::Xml } else { Syntax::Html };
    let document = feather_viewer::parse_page(bytes, None, syntax).document;
    let mut test = Test {
        path,
        matches: Vec::new(),
        mismatches: Vec::new(),
        flags: Vec::new(),
        needs_script: false,
        xhtml,
        fuzzy: None,
    };
    for node in elements(&document) {
        let attribute = |name| document.attribute(node, name);
        if document.is_html_element(node, atom::LINK) {
            let (Some(rel), Some(href)) = (attribute(atom::REL), attribute(atom::HREF)) else {
                continue;
            };
            let target = resolve(&test.path, href);
            for word in rel.split_ascii_whitespace() {
                if word.eq_ignore_ascii_case("match") {
                    test.matches.push(target.clone());
                } else if word.eq_ignore_ascii_case("mismatch") {
                    test.mismatches.push(target.clone());
                }
            }
        } else if document.is_html_element(node, atom::META) {
            let (Some(name), Some(content)) = (attribute(atom::NAME), attribute(atom::CONTENT))
            else {
                continue;
            };
            if name.eq_ignore_ascii_case("flags") {
                test.flags
                    .extend(content.split_ascii_whitespace().map(str::to_string));
            } else if name.eq_ignore_ascii_case("fuzzy") {
                test.fuzzy = Some(content.to_string());
            }
        } else if document.is_html_element(node, atom::SCRIPT) {
            test.needs_script = true;
        } else if document.is_html_element(node, atom::HTML) {
            let waits = attribute(atom::CLASS).is_some_and(|class| {
                class
                    .split_ascii_whitespace()
                    .any(|word| word == "reftest-wait")
            });
            test.needs_script |= waits;
        }
    }
    (!test.matches.is_empty() || !test.mismatches.is_empty()).then_some(test)
}

/// Resolves the `href` of a reference against the test's own path.
///
/// The result is a path below the scanned folder like the test's own; or,
/// for a reference outside that folder, one that starts with `../`; or a
/// path from the server's root, starting with `/`; or, if the `href` has
/// a scheme (`about:blank`), the `href` itself.
pub fn resolve(test_path: &str, href: &str) -> String {
    if has_scheme(href) {
        return href.to_string();
    }
    let href = href.split(['#', '?']).next().unwrap_or("");
    if href.starts_with('/') {
        return href.to_string();
    }
    let mut parts: Vec<&str> = test_path.split('/').collect();
    parts.pop();
    let mut above = 0;
    for part in href.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                if parts.pop().is_none() {
                    above += 1;
                }
            }
            name => parts.push(name),
        }
    }
    format!("{}{}", "../".repeat(above), parts.join("/"))
}

fn has_scheme(reference: &str) -> bool {
    let Some((scheme, _)) = reference.split_once(':') else {
        return false;
    };
    scheme.starts_with(|first: char| first.is_ascii_alphabetic())
        && scheme
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || "+-.".contains(character))
}

/// The address of a test or reference: `path` as [`Test::path`] and
/// [`resolve`] give it, `origin` the server (`http://127.0.0.1:port`), and
/// `prefix` the scanned folder on it, ending in a slash.
pub fn address(origin: &str, prefix: &str, path: &str) -> String {
    if has_scheme(path) {
        return path.to_string();
    }
    match path.strip_prefix('/') {
        Some(from_root) => format!("{origin}/{from_root}"),
        // A path that starts with `../` is left for the loader to resolve.
        None => format!("{prefix}{path}"),
    }
}

/// The addresses of every scorable test and of what it is compared with,
/// each once, sorted, with `..` steps in the path resolved. `filter`
/// keeps the tests with that text in their path. `about:blank` and other
/// addresses that are not on the server are left out.
pub fn pages(manifest: &Manifest, origin: &str, prefix: &str, filter: Option<&str>) -> Vec<String> {
    let mut pages = Vec::new();
    for test in manifest.tests.iter().filter(|test| test.is_static()) {
        if filter.is_some_and(|filter| !test.path.contains(filter)) {
            continue;
        }
        for path in std::iter::once(&test.path)
            .chain(&test.matches)
            .chain(&test.mismatches)
        {
            let address = address(origin, prefix, path);
            let Some(path) = address.strip_prefix(origin) else {
                continue;
            };
            let mut parts: Vec<&str> = Vec::new();
            for part in path.split('/') {
                match part {
                    "" | "." => {}
                    ".." => {
                        parts.pop();
                    }
                    name => parts.push(name),
                }
            }
            pages.push(format!("{origin}/{}", parts.join("/")));
        }
    }
    pages.sort();
    pages.dedup();
    pages
}

/// A picture as rows of RGBA pixels.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Picture {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// How two pictures differ.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Difference {
    /// The pictures have different sizes; nothing else was compared.
    pub size_differs: bool,
    /// Pixels where any channel differs.
    pub pixels: u64,
    /// The largest difference in any one channel, 0 to 255.
    pub largest: u8,
}

impl Difference {
    pub fn is_identical(&self) -> bool {
        !self.size_differs && self.pixels == 0
    }
}

pub fn compare(a: &Picture, b: &Picture) -> Difference {
    if a.width != b.width || a.height != b.height || a.rgba.len() != b.rgba.len() {
        return Difference {
            size_differs: true,
            ..Difference::default()
        };
    }
    let mut difference = Difference::default();
    for (left, right) in a.rgba.chunks_exact(4).zip(b.rgba.chunks_exact(4)) {
        let largest = left
            .iter()
            .zip(right)
            .map(|(x, y)| x.abs_diff(*y))
            .max()
            .unwrap_or(0);
        if largest > 0 {
            difference.pixels += 1;
            difference.largest = difference.largest.max(largest);
        }
    }
    difference
}

/// The allowance of a `<meta name=fuzzy>`: inclusive ranges for the largest
/// channel difference and for the number of differing pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Fuzzy {
    pub largest: (u32, u32),
    pub pixels: (u64, u64),
}

impl Fuzzy {
    /// Parses `maxDifference=0-2;totalPixels=0-100`, the short form
    /// `0-2;0-100`, single numbers in place of ranges, and an optional
    /// `reference.html:` prefix (which is ignored).
    pub fn parse(content: &str) -> Option<Fuzzy> {
        let content = content.rsplit(':').next()?.trim();
        let (first, second) = content.split_once(';')?;
        let range = |text: &str, name: &str| -> Option<(u64, u64)> {
            let text = text.trim();
            let text = text
                .strip_prefix(name)
                .and_then(|rest| rest.trim_start().strip_prefix('='))
                .unwrap_or(text)
                .trim();
            match text.split_once('-') {
                Some((low, high)) => Some((low.trim().parse().ok()?, high.trim().parse().ok()?)),
                None => {
                    let exact = text.parse().ok()?;
                    Some((exact, exact))
                }
            }
        };
        let largest = range(first, "maxDifference")?;
        let pixels = range(second, "totalPixels")?;
        Some(Fuzzy {
            largest: (largest.0.min(255) as u32, largest.1.min(255) as u32),
            pixels,
        })
    }

    pub fn allows(&self, difference: &Difference) -> bool {
        let largest = u32::from(difference.largest);
        !difference.size_differs
            && (self.largest.0..=self.largest.1).contains(&largest)
            && (self.pixels.0..=self.pixels.1).contains(&difference.pixels)
    }
}

/// Counts for a summary table: per group, how many tests there are and how
/// many a static renderer can be scored on.
pub fn summary(manifest: &Manifest) -> BTreeMap<String, (usize, usize)> {
    let mut groups: BTreeMap<String, (usize, usize)> = BTreeMap::new();
    for test in &manifest.tests {
        let entry = groups.entry(test.group().to_string()).or_default();
        entry.0 += 1;
        entry.1 += usize::from(test.is_static());
    }
    groups
}

/// The folder a suite was fetched into, below `engine/conformance`.
pub fn conformance_dir(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../conformance")
        .join(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pages_are_listed_once_with_resolved_paths() {
        let page = |path: &str, matches: &[&str]| Test {
            path: path.into(),
            matches: matches.iter().map(|path| path.to_string()).collect(),
            mismatches: Vec::new(),
            flags: Vec::new(),
            needs_script: false,
            xhtml: false,
            fuzzy: None,
        };
        let mut scripted = page("floats/scripted.html", &["floats/only-here.html"]);
        scripted.needs_script = true;
        let manifest = Manifest {
            tests: vec![
                page("floats/a.html", &["../reference/green.xht", "about:blank"]),
                page(
                    "floats/b.html",
                    &["../reference/green.xht", "/css/support/x.html"],
                ),
                page("tables/c.html", &["floats/a.html"]),
                scripted,
            ],
            other_pages: 0,
            unreadable: 0,
        };
        let origin = "http://127.0.0.1:9";
        let prefix = "http://127.0.0.1:9/css/CSS2/";
        assert_eq!(
            pages(&manifest, origin, prefix, None),
            [
                "http://127.0.0.1:9/css/CSS2/floats/a.html",
                "http://127.0.0.1:9/css/CSS2/floats/b.html",
                "http://127.0.0.1:9/css/CSS2/tables/c.html",
                "http://127.0.0.1:9/css/reference/green.xht",
                "http://127.0.0.1:9/css/support/x.html",
            ]
        );
        assert_eq!(
            pages(&manifest, origin, prefix, Some("tables")),
            [
                "http://127.0.0.1:9/css/CSS2/floats/a.html",
                "http://127.0.0.1:9/css/CSS2/tables/c.html",
            ]
        );
    }

    #[test]
    fn reads_what_a_test_page_declares() {
        let page = br#"<!DOCTYPE html><html class="a reftest-wait"><title>t</title>
            <link rel="help" href="http://www.w3.org/TR/CSS21/">
            <link rel="match" href="../reference/ref-filled-green-100px-square.xht">
            <link rel="mismatch" href="other.html#top">
            <link rel=match href="/css/support/absolute.html?x=1">
            <meta name="flags" content="ahem image">
            <meta name=fuzzy content="maxDifference=0-1;totalPixels=0-12">
            <p>text"#;
        let test = read_test(page, "floats/float-001.html".into(), false).unwrap();
        assert_eq!(
            test.matches,
            [
                "reference/ref-filled-green-100px-square.xht",
                "/css/support/absolute.html"
            ]
        );
        assert_eq!(test.mismatches, ["floats/other.html"]);
        assert_eq!(test.flags, ["ahem", "image"]);
        assert!(test.needs_script, "reftest-wait needs a script to end it");
        assert!(!test.is_static());
        assert_eq!(test.group(), "floats");
        assert_eq!(
            test.fuzzy.as_deref(),
            Some("maxDifference=0-1;totalPixels=0-12")
        );

        assert!(read_test(b"<p>just a page", "a.html".into(), false).is_none());
        let interactive = read_test(
            b"<link rel=match href=r.html><meta name=flags content='interact'>",
            "a.html".into(),
            false,
        )
        .unwrap();
        assert!(!interactive.is_static());
        let plain = read_test(b"<link rel=match href=r.html>", "a.html".into(), false).unwrap();
        assert!(plain.is_static());
    }

    #[test]
    fn references_resolve_against_the_test() {
        assert_eq!(resolve("a/b/test.html", "ref.html"), "a/b/ref.html");
        assert_eq!(resolve("a/b/test.html", "./ref.html"), "a/b/ref.html");
        assert_eq!(resolve("a/b/test.html", "../../ref.html"), "ref.html");
        assert_eq!(
            resolve("a/b/test.html", "../../../reference/ref.html"),
            "../reference/ref.html"
        );
        assert_eq!(
            resolve("test.html", "../../x/../ref.html"),
            "../../ref.html"
        );
        assert_eq!(resolve("a/test.html", "about:blank"), "about:blank");
        assert_eq!(
            resolve("a/test.html", "data:text/html,a/b#c"),
            "data:text/html,a/b#c"
        );
        assert_eq!(
            resolve("a/test.html", "not a scheme:x.html"),
            "a/not a scheme:x.html"
        );

        let address = |path| address("http://h:1", "http://h:1/css/CSS2/", path);
        assert_eq!(address("box/a.xht"), "http://h:1/css/CSS2/box/a.xht");
        assert_eq!(
            address("../reference/a.xht"),
            "http://h:1/css/CSS2/../reference/a.xht"
        );
        assert_eq!(address("/fonts/a.html"), "http://h:1/fonts/a.html");
        assert_eq!(address("about:blank"), "about:blank");
        assert_eq!(resolve("test.html", "sub/ref.html#x"), "sub/ref.html");
        assert_eq!(resolve("a/test.html", "/css/x.html"), "/css/x.html");
    }

    fn picture(pixels: &[[u8; 4]]) -> Picture {
        Picture {
            width: pixels.len() as u32,
            height: 1,
            rgba: pixels.concat(),
        }
    }

    #[test]
    fn pictures_compare_pixel_by_pixel() {
        let a = picture(&[[0, 0, 0, 255], [10, 20, 30, 255], [255, 255, 255, 255]]);
        assert!(compare(&a, &a).is_identical());

        let b = picture(&[[0, 0, 0, 255], [10, 23, 30, 255], [254, 255, 255, 255]]);
        let difference = compare(&a, &b);
        assert_eq!((difference.pixels, difference.largest), (2, 3));
        assert!(!difference.is_identical());

        let shorter = picture(&[[0, 0, 0, 255]]);
        assert!(compare(&a, &shorter).size_differs);
    }

    #[test]
    fn fuzzy_allowances() {
        let fuzzy = Fuzzy::parse("maxDifference=0-3;totalPixels=0-2").unwrap();
        assert_eq!(
            fuzzy,
            Fuzzy {
                largest: (0, 3),
                pixels: (0, 2)
            }
        );
        assert_eq!(Fuzzy::parse("0-3;0-2"), Some(fuzzy));
        assert_eq!(Fuzzy::parse("ref.html:0-3;0-2"), Some(fuzzy));
        assert_eq!(
            Fuzzy::parse(" maxDifference = 5 ; totalPixels=10-20 "),
            Some(Fuzzy {
                largest: (5, 5),
                pixels: (10, 20)
            })
        );
        assert_eq!(Fuzzy::parse("nonsense"), None);
        assert_eq!(Fuzzy::parse("a;b"), None);

        let small = Difference {
            size_differs: false,
            pixels: 2,
            largest: 3,
        };
        assert!(fuzzy.allows(&small));
        assert!(!fuzzy.allows(&Difference { pixels: 3, ..small }));
        assert!(!fuzzy.allows(&Difference {
            largest: 4,
            ..small
        }));
        assert!(!fuzzy.allows(&Difference {
            size_differs: true,
            ..small
        }));
    }
}
