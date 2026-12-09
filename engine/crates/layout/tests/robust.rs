//! Layout always finishes and never panics: deep nesting, huge tables,
//! many floats, absurd lengths, broken pages.

mod common;

use std::time::Instant;

fn nested(open: &str, close: &str, depth: usize, inside: &str) -> String {
    let mut html = String::from(
        "<!DOCTYPE html><style>.f{float:left}.ib{display:inline-block}.a{position:absolute}.r{position:relative}</style><body>",
    );
    for _ in 0..depth {
        html.push_str(open);
    }
    html.push_str(inside);
    for _ in 0..depth {
        html.push_str(close);
    }
    html
}

/// Lays out and paints; returns the number of boxes.
fn boxes(html: &str) -> usize {
    let started = Instant::now();
    let laid = common::document(html);
    let memory = laid.rendered.layout.memory();
    println!(
        "{} bytes of page: {} boxes in {:?} (layout {:?}, paint {:?})",
        html.len(),
        memory.boxes,
        started.elapsed(),
        laid.rendered.timing.layout,
        laid.rendered.timing.paint,
    );
    let _ = laid.dump();
    memory.boxes
}

#[test]
fn ten_thousand_levels_of_blocks() {
    assert!(boxes(&nested("<div>", "</div>", 10_000, "x")) > 100);
}

#[test]
fn ten_thousand_levels_of_inline_boxes() {
    assert!(boxes(&nested("<span>", "</span>", 10_000, "x")) > 100);
    assert!(boxes(&nested("<b><i>", "</i></b>", 5_000, "x")) > 100);
}

#[test]
fn ten_thousand_levels_of_everything_else() {
    for (open, close) in [
        ("<div class=f>", "</div>"),
        ("<div class=ib>", "</div>"),
        ("<div class=a>", "</div>"),
        ("<div class=r>", "</div>"),
        ("<span class=r>", "</span>"),
        ("<span><div>", "</div></span>"),
        ("<ul><li>", "</li></ul>"),
        ("<table><tr><td>", "</td></tr></table>"),
        ("<div style='display:table-cell'>", "</div>"),
        (
            "<div style='overflow:hidden'><span class=ib>",
            "</span></div>",
        ),
        ("<q>", "</q>"),
    ] {
        assert!(boxes(&nested(open, close, 10_000, "x")) > 2, "{open}");
    }
}

#[test]
fn a_table_of_ten_thousand_cells() {
    for collapse in ["separate", "collapse"] {
        let mut html =
            format!("<!DOCTYPE html><table style='border-collapse:{collapse}' border=1>");
        for row in 0..100 {
            html.push_str("<tr>");
            for col in 0..100 {
                html.push_str(&format!("<td>{}</td>", row * col));
            }
        }
        let started = Instant::now();
        assert!(boxes(&html) > 10_000);
        assert!(started.elapsed().as_secs() < 20, "{:?}", started.elapsed());
    }
    // One column, ten thousand rows; one row, ten thousand columns.
    let mut html = String::from("<!DOCTYPE html><table>");
    for row in 0..10_000 {
        html.push_str(&format!("<tr><td>{row}"));
    }
    assert!(boxes(&html) > 10_000);
    let mut html = String::from("<!DOCTYPE html><table><tr>");
    for col in 0..10_000 {
        html.push_str(&format!("<td rowspan=3 colspan=2>{col}"));
    }
    assert!(boxes(&html) > 10_000);
}

#[test]
fn fifty_thousand_floats() {
    let mut html = String::from(
        "<!DOCTYPE html><style>i{float:left;width:7px;height:5px}b{float:right;width:13px;height:3px}</style><body>",
    );
    for index in 0..50_000 {
        html.push_str(if index % 3 == 0 { "<b></b>" } else { "<i></i>" });
    }
    html.push_str("text after the floats");
    let started = Instant::now();
    assert!(boxes(&html) > 50_000);
    // Under a second in a debug build since float lookups stopped
    // scanning every float (27 s before).
    assert!(started.elapsed().as_secs() < 10, "{:?}", started.elapsed());
    // Floats between words of one paragraph.
    let mut html =
        String::from("<!DOCTYPE html><style>i{float:left;width:7px;height:5px}</style><body><p>");
    for index in 0..20_000 {
        html.push_str(&format!("word{index} <i></i>"));
    }
    let started = Instant::now();
    assert!(boxes(&html) > 20_000);
    assert!(started.elapsed().as_secs() < 30, "{:?}", started.elapsed());
}

#[test]
fn many_children_and_long_lines() {
    let mut html = String::from("<!DOCTYPE html><body>");
    for index in 0..30_000 {
        html.push_str(&format!("<p>{index}</p>"));
    }
    assert!(boxes(&html) > 30_000);
    let mut html = String::from("<!DOCTYPE html><body><p style='white-space:nowrap'>");
    for index in 0..30_000 {
        html.push_str(&format!("<span>{index}</span> "));
    }
    assert!(boxes(&html) > 30_000);
    let html = format!("<!DOCTYPE html><body><p>{}", "word ".repeat(100_000));
    assert!(boxes(&html) > 2);
    let html = format!("<!DOCTYPE html><body><p>{}", "x".repeat(300_000));
    assert!(boxes(&html) > 2);
}

#[test]
fn absurd_lengths() {
    let values = [
        "1e30px",
        "-1e30px",
        "1e38px",
        "3.5e38px",
        "-3.5e38px",
        "1e-30px",
        "99999999999px",
        "1000000%",
        "-1000000%",
        "calc(1e30px * 1e30)",
        "calc(1px / 0)",
        "calc(0px / 0)",
        "0",
        "-1px",
        "1e9em",
    ];
    let properties = [
        "width",
        "height",
        "min-width",
        "max-width",
        "min-height",
        "max-height",
        "margin",
        "padding",
        "border-width",
        "left",
        "top",
        "right",
        "bottom",
        "font-size",
        "line-height",
        "letter-spacing",
        "word-spacing",
        "text-indent",
        "border-spacing",
        "vertical-align",
        "outline-width",
        "background-position",
        "z-index",
        "tab-size",
    ];
    let shapes = [
        "<div style='{}'>text <span style='{}'>more</span> text</div>",
        "<div style='float:left;{}'>text</div><p style='{}'>text text text</p>",
        "<div style='position:relative'><div style='position:absolute;{}'>text</div></div>",
        "<span style='display:inline-block;{}'>text</span> <img style='{}' alt=x>",
        "<table style='{}'><tr><td style='{}'>a<td>b</table>",
        "<table style='border-collapse:collapse;{}'><col style='{}'><tr><td style='border:solid;{}'>a<td>b</table>",
        "<ul style='{}'><li style='{}'>item</ul>",
        "<p style='border-style:solid;{}'>a<br>b</p>",
    ];
    let mut pages = 0;
    for property in properties {
        let mut html = String::from("<!DOCTYPE html><body>");
        for value in values {
            let declaration = format!("{property}:{value}");
            for shape in shapes {
                html.push_str(&shape.replace("{}", &declaration));
            }
        }
        let laid = common::document(&html);
        let (width, height) = laid.rendered.layout.size();
        assert!(width.is_finite() && height.is_finite(), "{property}");
        for line in laid.dump().lines() {
            assert!(
                !line.contains("NaN") && !line.contains("inf"),
                "{property}: {line}"
            );
        }
        pages += 1;
    }
    assert_eq!(pages, properties.len());
}

/// A small deterministic generator.
struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
}

/// Pages of the conformance suite cut short and with bytes changed. Every
/// fortieth page by default; `FEATHER_MUTATE=1` takes every page (about a
/// minute in a release build).
#[test]
fn broken_pages() {
    let every = if std::env::var("FEATHER_MUTATE").is_ok() {
        1
    } else {
        40
    };
    let folder = common::engine_root()
        .join("conformance")
        .join("wpt-css2")
        .join("css")
        .join("CSS2");
    let mut files = Vec::new();
    let mut folders = vec![folder];
    while let Some(folder) = folders.pop() {
        let Ok(entries) = std::fs::read_dir(&folder) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                folders.push(path);
            } else if path.extension().is_some_and(|extension| {
                extension == "xht" || extension == "html" || extension == "htm"
            }) {
                files.push(path);
            }
        }
    }
    files.sort();
    assert!(files.len() > 1000, "the conformance suite is there");
    let mut random = Random(0x9E37_79B9_7F4A_7C15);
    let mut pages = 0;
    for path in files.iter().step_by(every) {
        let Ok(bytes) = std::fs::read(path) else {
            continue;
        };
        if bytes.len() < 16 {
            continue;
        }
        let folder = path.parent().expect("a folder");
        let extension = path.extension().and_then(|e| e.to_str()).unwrap_or("html");
        for round in 0..3 {
            let mut page = bytes.clone();
            match round {
                0 => page.truncate(random.next() as usize % page.len()),
                1 => {
                    for _ in 0..8 {
                        let at = random.next() as usize % page.len();
                        page[at] = b"<>/\"'={};:0x-%"[random.next() as usize % 14];
                    }
                }
                _ => {
                    // A piece of the page moved elsewhere.
                    let from = random.next() as usize % page.len();
                    let len = (random.next() as usize % 200).min(page.len() - from);
                    let piece: Vec<u8> = page[from..from + len].to_vec();
                    let to = random.next() as usize % page.len();
                    page.splice(to..to, piece);
                }
            }
            // Next to the original, so that its style sheets and pictures
            // are found.
            let name = format!("feather-broken-{}-{round}.{extension}", std::process::id());
            let broken = folder.join(&name);
            // The suite is read-only: the broken page lives in the test's
            // own folder and names its base instead.
            let _ = broken;
            let base = common::file_address(folder);
            let text = String::from_utf8_lossy(&page);
            let with_base = if extension == "html" || extension == "htm" {
                format!("<base href=\"{base}/\">{text}")
            } else {
                text.into_owned()
            };
            let laid = common::document_named(&with_base, extension);
            let _ = laid.dump();
            pages += 1;
        }
    }
    println!("{pages} broken pages laid out");
    assert!(pages > 100);
}
