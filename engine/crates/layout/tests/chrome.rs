//! A tool more than a test: compares the engine's boxes with the ones
//! Chrome measured (`target/reftest/chrome-boxes.tsv`, made by
//! `feather-reftest chrome`) and lists every page that differs, not only
//! the first ten that `feather-reftest boxes` prints.
//!
//! `FEATHER_CHROME=<text in the path>` runs it (an empty value: every
//! page); the list goes to `target/layout/chrome-diff.txt`. With
//! `FEATHER_CHROME_ALL=1` every differing element of each page is listed.
//! Does nothing without `FEATHER_CHROME`.

mod common;

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use feather_viewer::RenderOptions;

struct BrowserPage {
    path: String,
    elements: Vec<(String, [f32; 4])>,
}

fn read(text: &str) -> Vec<BrowserPage> {
    let mut pages: Vec<BrowserPage> = Vec::new();
    for line in text.lines() {
        let mut fields = line.split('\t');
        match fields.next() {
            Some("P") => pages.push(BrowserPage {
                path: fields.next().unwrap_or("").to_string(),
                elements: Vec::new(),
            }),
            Some("E") => {
                let name = fields.next().unwrap_or("").to_string();
                let mut rect = [0.0f32; 4];
                for slot in &mut rect {
                    *slot = fields
                        .next()
                        .and_then(|text| text.parse().ok())
                        .unwrap_or(0.0);
                }
                if let Some(page) = pages.last_mut() {
                    page.elements.push((name, rect));
                }
            }
            _ => {}
        }
    }
    pages
}

fn area(path: &str) -> &str {
    path.strip_prefix("/css/CSS2/")
        .and_then(|rest| rest.split_once('/'))
        .map_or("(elsewhere)", |(folder, _)| folder)
}

#[test]
fn chrome() {
    let Ok(filter) = std::env::var("FEATHER_CHROME") else {
        return;
    };
    let every = std::env::var("FEATHER_CHROME_ALL").is_ok();
    let root = common::engine_root();
    let text = std::fs::read_to_string(root.join("target/reftest/chrome-boxes.tsv"))
        .expect("target/reftest/chrome-boxes.tsv (make it with `feather-reftest chrome`)");
    let pages: Vec<BrowserPage> = read(&text)
        .into_iter()
        .filter(|page| page.path.contains(&filter))
        .collect();
    let server = feather_reftest::Server::start(&root.join("conformance").join("wpt-css2"))
        .expect("the suite server");
    let origin = server.origin();
    let next = AtomicUsize::new(0);
    // Path to: boxed, agreeing, report.
    let results: Mutex<BTreeMap<String, (usize, usize, String)>> = Mutex::new(BTreeMap::new());
    let threads = std::thread::available_parallelism().map_or(4, |count| count.get().min(4));
    std::thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| {
                let client = feather_net::Client::new("FeatherLayoutTests/0.1").expect("a client");
                loop {
                    let index = next.fetch_add(1, Ordering::Relaxed);
                    let Some(page) = pages.get(index) else {
                        break;
                    };
                    let address = format!("{origin}{}", page.path);
                    let Ok(loaded) = feather_viewer::load(&client, &address) else {
                        continue;
                    };
                    let document = &loaded.document;
                    let elements: Vec<_> = feather_viewer::elements(document).collect();
                    if elements.len() != page.elements.len() {
                        continue;
                    }
                    let options = RenderOptions {
                        width: 800,
                        height: 600,
                        scale: 1.0,
                    };
                    let Ok(drawn) = feather_viewer::render(&loaded, &client, &options) else {
                        continue;
                    };
                    let (mut boxed, mut agreeing) = (0usize, 0usize);
                    let mut report = String::new();
                    for (index, (&node, (name, theirs))) in
                        elements.iter().zip(&page.elements).enumerate()
                    {
                        let ours = drawn
                            .layout
                            .border_box(node)
                            .map_or([0.0; 4], |r| [r.x, r.y, r.width, r.height]);
                        if *theirs == [0.0; 4] && ours == [0.0; 4] {
                            continue;
                        }
                        boxed += 1;
                        let apart = theirs.iter().zip(&ours).map(|(a, b)| (a - b).abs()).fold(
                            0.0f32,
                            |apart, d| {
                                if d.is_nan() {
                                    f32::INFINITY
                                } else {
                                    apart.max(d)
                                }
                            },
                        );
                        if apart <= 1.0 {
                            agreeing += 1;
                        } else if report.is_empty() || every {
                            let _ = write!(
                                report,
                                "\t<{name}>#{index} browser {theirs:?} engine {ours:?}"
                            );
                            if every {
                                report.push('\n');
                            }
                        }
                    }
                    results
                        .lock()
                        .expect("results")
                        .insert(page.path.clone(), (boxed, agreeing, report));
                }
            });
        }
    });
    let results = results.into_inner().expect("results");
    let mut out = String::new();
    let mut by_area: BTreeMap<&str, (usize, usize)> = BTreeMap::new();
    let (mut pages_agreeing, mut boxes, mut boxes_agreeing) = (0usize, 0usize, 0usize);
    for (path, (boxed, agreeing, report)) in &results {
        let entry = by_area.entry(area(path)).or_default();
        entry.1 += 1;
        boxes += boxed;
        boxes_agreeing += agreeing;
        if *boxed > 0 && boxed == agreeing {
            entry.0 += 1;
            pages_agreeing += 1;
        } else {
            let _ = writeln!(out, "{path}\t{agreeing}/{boxed}{report}");
        }
    }
    let mut summary = format!(
        "pages agreeing: {pages_agreeing} of {}; boxes: {boxes_agreeing} of {boxes}\n",
        results.len()
    );
    for (area, (agree, total)) in &by_area {
        let _ = writeln!(summary, "{agree:>6} of {total:>5}  {area}");
    }
    let file = root.join("target").join("layout").join("chrome-diff.txt");
    std::fs::write(&file, format!("{summary}{out}")).expect("writing the list");
    println!("{summary}list of differing pages: {}", file.display());
}
