//! The `chrome` and `boxes` commands: asking a real browser where it puts
//! every element of the test pages, and comparing the engine with that.
//!
//! A reference test passes when the engine draws the test and its
//! reference alike, which it can do while drawing both wrongly. The
//! browser's boxes are a measure that does not go through the engine twice.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

use feather_dom::{NodeId, NodeKind};
use feather_reftest::{Server, Suite, VIEWPORT, conformance_dir, group_of, pages, scan};

use crate::score::suite_and_arguments;
use feather_viewer::{RenderOptions, Rendered};

fn results_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/reftest")
}

/// The newest Chrome for Testing that Playwright keeps on this machine,
/// or the program `FEATHER_CHROME` names.
fn chrome() -> Option<PathBuf> {
    if let Some(named) = std::env::var_os("FEATHER_CHROME") {
        return Some(PathBuf::from(named));
    }
    let folder = PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("ms-playwright");
    let mut builds: Vec<(u32, PathBuf)> = std::fs::read_dir(folder)
        .ok()?
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            let build = name.strip_prefix("chromium-")?.parse().ok()?;
            let program = entry.path().join("chrome-win64").join("chrome.exe");
            program.is_file().then_some((build, program))
        })
        .collect();
    builds.sort();
    builds.pop().map(|(_, program)| program)
}

/// The file `chrome` writes and `boxes` reads for a suite:
/// `chrome-boxes.tsv` for CSS2, `chrome-boxes-<suite>.tsv` for the others.
fn boxes_file(suite: &Suite) -> PathBuf {
    if suite.name == "css2" {
        results_dir().join("chrome-boxes.tsv")
    } else {
        results_dir().join(format!("chrome-boxes-{}.tsv", suite.name))
    }
}

/// Pages the browser loads at once. The machine is short of memory.
const BROWSER_TABS: &str = "4";

/// `chrome [path filter] [--suite NAME]`: measures every scorable test and
/// reference in the browser and writes `target/reftest/chrome-boxes.tsv`
/// (`chrome-boxes-<suite>.tsv` for a suite other than CSS2).
pub fn chrome_command(arguments: &[String]) {
    let (suite, arguments) = suite_and_arguments(arguments);
    let filter = arguments.first().map(String::as_str);
    let Some(chrome) = chrome() else {
        eprintln!(
            "no Chrome for Testing under %LOCALAPPDATA%\\ms-playwright; set FEATHER_CHROME to a chrome.exe"
        );
        std::process::exit(1);
    };
    let root = conformance_dir(suite.checkout);
    let manifest = scan(&suite.root());
    let server = match Server::start(&root) {
        Ok(server) => server,
        Err(error) => {
            eprintln!("cannot serve {}: {error}", root.display());
            std::process::exit(1);
        }
    };
    let prefix = format!("{}{}", server.origin(), suite.server_prefix());
    let addresses = pages(&manifest, server.origin(), &prefix, filter);
    if addresses.is_empty() {
        eprintln!(
            "no scorable test has {:?} in its path",
            filter.unwrap_or("")
        );
        std::process::exit(1);
    }

    let folder = results_dir();
    let list = folder.join("chrome-pages.txt");
    let measured = folder.join("chrome-boxes.raw.tsv");
    let output = boxes_file(&suite);
    if let Err(error) =
        std::fs::create_dir_all(&folder).and_then(|()| std::fs::write(&list, addresses.join("\n")))
    {
        eprintln!("cannot write {}: {error}", list.display());
        std::process::exit(1);
    }
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("tools/chrome_boxes.mjs");
    println!(
        "{} pages, measured by {}",
        addresses.len(),
        chrome.display()
    );
    let status = Command::new("node")
        .arg(&script)
        .arg(&chrome)
        .arg(&list)
        .arg(&measured)
        .arg(BROWSER_TABS)
        .status();
    match status {
        Ok(status) if status.success() => {}
        Ok(status) => {
            eprintln!("the browser run failed: {status}");
            std::process::exit(1);
        }
        Err(error) => {
            eprintln!("cannot run node: {error}");
            std::process::exit(1);
        }
    }
    // The server's port is different on every run: keep paths, not addresses.
    let text = match std::fs::read_to_string(&measured) {
        Ok(text) => text.replace(server.origin(), ""),
        Err(error) => {
            eprintln!("cannot read {}: {error}", measured.display());
            std::process::exit(1);
        }
    };
    let _ = std::fs::remove_file(&measured);
    let _ = std::fs::remove_file(&list);
    match std::fs::write(&output, text) {
        Ok(()) => println!("written to {}", output.display()),
        Err(error) => {
            eprintln!("cannot write {}: {error}", output.display());
            std::process::exit(1);
        }
    }
}

/// One element as the browser reported it.
pub struct BrowserElement {
    pub name: String,
    /// x, y, width, height of `getBoundingClientRect()`.
    pub rect: [f32; 4],
}

/// One page as the browser reported it.
pub struct BrowserPage {
    /// The path on the test server, starting with a slash.
    pub path: String,
    pub scroll_size: (f32, f32),
    pub quirks: bool,
    pub elements: Vec<BrowserElement>,
}

/// Reads the file `chrome` wrote: the browser's name, the pages, and the
/// pages it could not measure.
pub fn read_browser_boxes(text: &str) -> (String, Vec<BrowserPage>, Vec<(String, String)>) {
    let mut browser = String::new();
    let mut measured: Vec<BrowserPage> = Vec::new();
    let mut failed = Vec::new();
    for line in text.lines() {
        let mut fields = line.split('\t');
        let number = |field: Option<&str>| {
            field
                .and_then(|text| text.parse::<f32>().ok())
                .unwrap_or(0.0)
        };
        match fields.next() {
            Some(kind) if kind.starts_with('#') => {
                browser = line.trim_start_matches(['#', ' ']).to_string();
            }
            Some("P") => {
                let path = fields.next().unwrap_or("").to_string();
                let (_width, _height) = (number(fields.next()), number(fields.next()));
                let scroll_size = (number(fields.next()), number(fields.next()));
                let quirks = fields.next() == Some("BackCompat");
                measured.push(BrowserPage {
                    path,
                    scroll_size,
                    quirks,
                    elements: Vec::new(),
                });
            }
            Some("E") => {
                let name = fields.next().unwrap_or("").to_string();
                let rect = [
                    number(fields.next()),
                    number(fields.next()),
                    number(fields.next()),
                    number(fields.next()),
                ];
                if let Some(page) = measured.last_mut() {
                    page.elements.push(BrowserElement { name, rect });
                }
            }
            Some("X") => {
                let path = fields.next().unwrap_or("").to_string();
                failed.push((path, fields.next().unwrap_or("").to_string()));
            }
            _ => {}
        }
    }
    (browser, measured, failed)
}

/// `boxes [path filter] [--suite NAME]`: loads each page the browser
/// measured with the engine and compares: whether both see the same
/// elements in the same order, and where each element's box is.
pub fn boxes_command(arguments: &[String]) {
    let (suite, arguments) = suite_and_arguments(arguments);
    let filter = arguments.first().map(String::as_str);
    let file = boxes_file(&suite);
    let text = match std::fs::read_to_string(&file) {
        Ok(text) => text,
        Err(error) => {
            eprintln!(
                "cannot read {}: {error}\nmake it with `feather-reftest chrome --suite {}`",
                file.display(),
                suite.name
            );
            std::process::exit(1);
        }
    };
    let (browser, measured, unmeasured) = read_browser_boxes(&text);
    let root = conformance_dir(suite.checkout);
    let server = match Server::start(&root) {
        Ok(server) => server,
        Err(error) => {
            eprintln!("cannot serve {}: {error}", root.display());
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

    let (mut compared, mut same_tree, mut same_mode) = (0usize, 0usize, 0usize);
    let (mut elements_browser, mut elements_engine) = (0usize, 0usize);
    let (mut with_a_box, mut scrolling) = (0usize, 0usize);
    let mut different: BTreeMap<String, (usize, String)> = BTreeMap::new();
    let mut totals = BoxTotals::new(suite.server_prefix());
    let mut examples: Vec<String> = Vec::new();
    for page in &measured {
        if filter.is_some_and(|filter| !page.path.contains(filter)) {
            continue;
        }
        let address = format!("{}{}", server.origin(), page.path);
        let Ok(loaded) = feather_viewer::load(&client, &address) else {
            continue;
        };
        compared += 1;
        let document = &loaded.document;
        let elements: Vec<NodeId> = feather_viewer::descendants(document, document.root())
            .filter(|&node| document.kind(node) == NodeKind::Element)
            .collect();
        let names: Vec<&str> = elements
            .iter()
            .map(|&node| {
                document
                    .element_name(node)
                    .map_or("", |name| document.atom_str(name.local))
            })
            .collect();
        elements_browser += page.elements.len();
        with_a_box += page
            .elements
            .iter()
            .filter(|element| element.rect[2] > 0.0 && element.rect[3] > 0.0)
            .count();
        scrolling += usize::from(page.scroll_size.0 > 800.0 || page.scroll_size.1 > 600.0);
        elements_engine += names.len();
        let quirks = document.quirks_mode() == feather_dom::QuirksMode::Quirks;
        same_mode += usize::from(quirks == page.quirks);
        let first_difference = names
            .iter()
            .zip(&page.elements)
            .position(|(ours, theirs)| *ours != theirs.name)
            .or((names.len() != page.elements.len())
                .then_some(names.len().min(page.elements.len())));
        match first_difference {
            None => {
                same_tree += 1;
                // Positions can only be compared element by element when
                // both have the same elements.
                let options = RenderOptions {
                    width: VIEWPORT.0,
                    height: VIEWPORT.1,
                    scale: 1.0,
                    ..RenderOptions::default()
                };
                if let Ok(drawn) = feather_viewer::render(&loaded, &client, &options)
                    && let Some(ours) = engine_boxes(&drawn, &elements)
                {
                    let agreement = compare_boxes(&page.elements, &ours, BOX_TOLERANCE);
                    if !agreement.page_agrees() && examples.len() < 10 {
                        let at = agreement.first_difference.unwrap_or(0);
                        examples.push(format!(
                            "{}: <{}> is at {:?} in the browser, {:?} in the engine",
                            page.path,
                            page.elements[at].name,
                            page.elements[at].rect,
                            ours[at].unwrap_or([0.0; 4]),
                        ));
                    }
                    totals.add(&page.path, &agreement);
                }
            }
            Some(at) => {
                let ours = names.get(at).copied().unwrap_or("(end)");
                let theirs = page
                    .elements
                    .get(at)
                    .map_or("(end)", |element| &element.name);
                let entry = different
                    .entry(format!(
                        "engine has <{ours}> where the browser has <{theirs}>"
                    ))
                    .or_insert((0, page.path.clone()));
                entry.0 += 1;
            }
        }
    }
    println!("compared with {browser}");
    println!(
        "  pages: {compared} ({} the browser could not measure)",
        unmeasured.len()
    );
    println!(
        "  same elements in the same order: {same_tree} of {compared} pages ({elements_engine} elements in the engine, {elements_browser} in the browser)"
    );
    println!("  same standards or quirks mode: {same_mode} of {compared} pages");
    println!(
        "  in the browser: {with_a_box} elements have a box with an area; {scrolling} pages are larger than the window"
    );
    let mut different: Vec<_> = different.into_iter().collect();
    different.sort_by(|a, b| b.1.0.cmp(&a.1.0));
    for (what, (times, example)) in different.iter().take(15) {
        println!("  {times:>6}  {what}  (for example {example})");
    }
    if totals.pages == 0 {
        println!("  positions: not compared, layout does not report where it puts elements yet");
    } else {
        print!("{}", totals.report());
        for example in &examples {
            println!("  {example}");
        }
    }
}

/// The engine's box for each element, as `getBoundingClientRect()` would
/// report it: x, y, width, height around all of the element's border boxes
/// with the page not scrolled, `None` for an element without a box.
///
/// `None` for the whole page while layout does not say where it puts
/// elements. This is the one place to change when it does.
fn engine_boxes(drawn: &Rendered, elements: &[NodeId]) -> Option<Vec<Option<[f32; 4]>>> {
    Some(
        elements
            .iter()
            .map(|&node| {
                drawn
                    .layout
                    .border_box(node)
                    .map(|r| [r.x, r.y, r.width, r.height])
            })
            .collect(),
    )
}

/// How far apart, in CSS pixels, a number of the engine's may be from the
/// browser's and still count as the same place. The browser reports
/// positions in fractions of a pixel; a difference that cannot move a
/// drawn edge by more than one pixel is not a different layout.
pub const BOX_TOLERANCE: f32 = 1.0;

/// How the engine's boxes compare with the browser's on one page.
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct BoxAgreement {
    /// Elements that have a box in the browser or in the engine. The rest
    /// (`display: none`, the contents of `<head>`) say nothing about layout.
    pub boxed: usize,
    /// Of those, the elements whose position and size agree.
    pub agreeing: usize,
    /// The first element in document order that does not agree.
    pub first_difference: Option<usize>,
    /// The largest difference in any one number, in CSS pixels.
    pub largest: f32,
}

impl BoxAgreement {
    /// Every element with a box is where the browser has it, and there
    /// is at least one: a page of nothing proves nothing.
    pub fn page_agrees(&self) -> bool {
        self.boxed > 0 && self.agreeing == self.boxed
    }
}

/// Compares element by element, in document order, what the browser's
/// `getBoundingClientRect()` returned with the engine's box for the same
/// element: x, y, width, height of the box around all the element's border
/// boxes, with the page not scrolled. `None` is an element that has no box,
/// which the browser reports as four zeros.
///
/// Both lists must be of the same elements; the caller has checked.
pub fn compare_boxes(
    browser: &[BrowserElement],
    engine: &[Option<[f32; 4]>],
    tolerance: f32,
) -> BoxAgreement {
    let mut agreement = BoxAgreement::default();
    for (index, (theirs, ours)) in browser.iter().zip(engine).enumerate() {
        let ours = ours.unwrap_or([0.0; 4]);
        if theirs.rect == [0.0; 4] && ours == [0.0; 4] {
            continue;
        }
        agreement.boxed += 1;
        let mut apart = 0.0f32;
        for (theirs, ours) in theirs.rect.iter().zip(&ours) {
            let difference = (theirs - ours).abs();
            // A number that is not a number is as far apart as can be.
            apart = if difference.is_nan() {
                f32::INFINITY
            } else {
                apart.max(difference)
            };
        }
        agreement.largest = agreement.largest.max(apart);
        if apart <= tolerance {
            agreement.agreeing += 1;
        } else if agreement.first_difference.is_none() {
            agreement.first_difference = Some(index);
        }
    }
    agreement
}

/// The group of the suite a page is in ([`group_of`]): `floats` for
/// `/css/CSS2/floats/float-001.xht` in the suite at `/css/CSS2/`,
/// `(elsewhere)` for a reference kept outside the suite's own folder.
pub fn area(suite_prefix: &str, path: &str) -> String {
    path.strip_prefix(suite_prefix)
        .map_or_else(|| "(elsewhere)".to_string(), group_of)
}

/// Totals of [`BoxAgreement`] over pages, overall and by [`area`].
#[derive(Debug, Default)]
pub struct BoxTotals {
    /// The suite's folder on the server, `/css/CSS2/`: see [`area`].
    pub suite_prefix: String,
    pub pages: usize,
    pub pages_agreeing: usize,
    pub boxed: usize,
    pub agreeing: usize,
    /// Area -> (pages, pages agreeing).
    pub by_area: BTreeMap<String, (usize, usize)>,
}

impl BoxTotals {
    pub fn new(suite_prefix: String) -> BoxTotals {
        BoxTotals {
            suite_prefix,
            ..BoxTotals::default()
        }
    }

    pub fn add(&mut self, path: &str, agreement: &BoxAgreement) {
        let agrees = agreement.page_agrees();
        self.pages += 1;
        self.pages_agreeing += usize::from(agrees);
        self.boxed += agreement.boxed;
        self.agreeing += agreement.agreeing;
        let entry = self
            .by_area
            .entry(area(&self.suite_prefix, path))
            .or_default();
        entry.0 += 1;
        entry.1 += usize::from(agrees);
    }

    /// The report: the totals, then the areas, those with the most pages
    /// that do not agree first.
    pub fn report(&self) -> String {
        let percent = |part: usize, whole: usize| {
            if whole == 0 {
                0.0
            } else {
                part as f64 * 100.0 / whole as f64
            }
        };
        let mut text = format!(
            "  every box where the browser has it (within {BOX_TOLERANCE} px): {} of {} pages ({:.1}%)\n  boxes in the same place: {} of {} ({:.1}%)\n",
            self.pages_agreeing,
            self.pages,
            percent(self.pages_agreeing, self.pages),
            self.agreeing,
            self.boxed,
            percent(self.agreeing, self.boxed),
        );
        let mut areas: Vec<_> = self.by_area.iter().collect();
        areas.sort_by_key(|(_, (pages, agreeing))| std::cmp::Reverse(pages - agreeing));
        for (area, (pages, agreeing)) in areas {
            text.push_str(&format!(
                "  {agreeing:>6} of {pages:>5} pages agree  {area}\n"
            ));
        }
        text
    }
}

#[cfg(test)]
mod tests {
    use super::{BoxTotals, BrowserElement, area, compare_boxes, read_browser_boxes};

    fn element(rect: [f32; 4]) -> BrowserElement {
        BrowserElement {
            name: "div".into(),
            rect,
        }
    }

    #[test]
    fn boxes_are_compared_one_by_one() {
        let browser = [
            element([0.0, 0.0, 800.0, 116.0]),
            element([0.0, 0.0, 0.0, 0.0]),
            element([8.0, 8.0, 784.0, 0.0]),
            element([8.0, 8.0, 100.5, 100.0]),
            element([0.0, 0.0, 0.0, 0.0]),
        ];
        // The same page, laid out exactly.
        let exact = [
            Some([0.0, 0.0, 800.0, 116.0]),
            None,
            Some([8.0, 8.0, 784.0, 0.0]),
            Some([8.0, 8.0, 100.0, 100.0]),
            None,
        ];
        let agreement = compare_boxes(&browser, &exact, 1.0);
        assert_eq!((agreement.boxed, agreement.agreeing), (3, 3));
        assert_eq!(agreement.first_difference, None);
        assert_eq!(agreement.largest, 0.5);
        assert!(agreement.page_agrees());

        // One box two pixels off, and a box where the browser has none.
        let off = [
            Some([0.0, 0.0, 800.0, 116.0]),
            None,
            Some([8.0, 10.0, 784.0, 0.0]),
            Some([8.0, 8.0, 100.0, 100.0]),
            Some([0.0, 0.0, 10.0, 10.0]),
        ];
        let agreement = compare_boxes(&browser, &off, 1.0);
        assert_eq!((agreement.boxed, agreement.agreeing), (4, 2));
        assert_eq!(agreement.first_difference, Some(2));
        assert_eq!(agreement.largest, 10.0);
        assert!(!agreement.page_agrees());

        // An engine that lays out nothing agrees with nothing that has a
        // box, and a page with no boxes at all is not a page that agrees.
        let nothing = [None; 5];
        let agreement = compare_boxes(&browser, &nothing, 1.0);
        assert_eq!((agreement.boxed, agreement.agreeing), (3, 0));
        let empty = [element([0.0; 4]), element([0.0; 4])];
        assert!(!compare_boxes(&empty, &[None, None], 1.0).page_agrees());
        // A number that is not a number never agrees.
        let broken = compare_boxes(&browser[..1], &[Some([f32::NAN, 0.0, 800.0, 116.0])], 1.0);
        assert_eq!((broken.boxed, broken.agreeing), (1, 0));
    }

    #[test]
    fn totals_are_kept_by_area() {
        let css2 = "/css/CSS2/";
        assert_eq!(area(css2, "/css/CSS2/floats/float-001.xht"), "floats");
        assert_eq!(
            area(css2, "/css/CSS2/floats-clear/support/x.html"),
            "floats-clear"
        );
        assert_eq!(
            area(css2, "/css/reference/ref-filled-green-100px-square.xht"),
            "(elsewhere)"
        );
        assert_eq!(area(css2, "/css/CSS2/top-level.html"), "top-level*");
        assert_eq!(
            area(
                "/css/css-grid/",
                "/css/css-grid/alignment/grid-align-001.html"
            ),
            "alignment"
        );

        let browser = [element([0.0, 0.0, 800.0, 100.0])];
        let right = compare_boxes(&browser, &[Some([0.0, 0.0, 800.0, 100.0])], 1.0);
        let wrong = compare_boxes(&browser, &[Some([0.0, 0.0, 800.0, 50.0])], 1.0);
        let mut totals = BoxTotals::new(css2.into());
        totals.add("/css/CSS2/floats/a.xht", &right);
        totals.add("/css/CSS2/floats/b.xht", &wrong);
        totals.add("/css/CSS2/tables/c.xht", &right);
        assert_eq!((totals.pages, totals.pages_agreeing), (3, 2));
        assert_eq!((totals.boxed, totals.agreeing), (3, 2));
        assert_eq!(totals.by_area["floats"], (2, 1));
        let report = totals.report();
        assert!(report.contains("2 of 3 pages (66.7%)"), "{report}");
        // The area with the most pages that disagree comes first.
        assert!(
            report.find("floats").unwrap() < report.find("tables").unwrap(),
            "{report}"
        );
    }

    #[test]
    fn reads_the_file_the_browser_script_writes() {
        let text = [
            "# Chrome/159.0.0.0",
            "P	/css/CSS2/a.xht	800	600	800	1200	CSS1Compat",
            "E	html	0	0	800	8.5",
            "E	body	8	8	784	0",
            "X	/css/CSS2/b.html	no load event in 20 s",
            "P	/css/CSS2/c.html	800	600	800	600	BackCompat",
            "E	html	0	0	not a number	600",
            "a line of some later format",
            "",
        ]
        .join(
            "
",
        );
        let (browser, pages, failed) = read_browser_boxes(&text);
        assert_eq!(browser, "Chrome/159.0.0.0");
        assert_eq!(pages.len(), 2);
        assert_eq!(pages[0].path, "/css/CSS2/a.xht");
        assert_eq!(pages[0].scroll_size, (800.0, 1200.0));
        assert!(!pages[0].quirks);
        assert_eq!(pages[0].elements.len(), 2);
        assert_eq!(pages[0].elements[0].name, "html");
        assert_eq!(pages[0].elements[0].rect, [0.0, 0.0, 800.0, 8.5]);
        assert!(pages[1].quirks);
        assert_eq!(pages[1].elements[0].rect, [0.0, 0.0, 0.0, 600.0]);
        assert_eq!(
            failed,
            [(
                "/css/CSS2/b.html".to_string(),
                "no load event in 20 s".to_string()
            )]
        );
    }
}
