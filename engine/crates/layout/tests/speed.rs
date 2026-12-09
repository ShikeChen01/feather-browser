//! A tool more than a test: how long large pages take to lay out.
//! `FEATHER_SPEED=1` lays out generated pages (50,000 floats, a table of
//! 100,000 rows, 10,000 flex and grid items, 10,000 nested
//! `position: relative` boxes, `absolute` boxes and `ul > li`) and the saved pages of
//! `conformance-local/memory-pages` that are there, and prints the
//! layout steps of each (`Page::timing`). `FEATHER_SPEED=<names>` (comma
//! separated) picks some of them; `FEATHER_SPEED_SCALE=<n>` makes the
//! generated pages `n` times as large, to see that time grows linearly.
//! Does nothing without it.

mod common;

use std::time::Instant;

fn generated(name: &str, scale: usize) -> Option<String> {
    let mut html = String::from("<!DOCTYPE html>");
    match name {
        "floats" => {
            html.push_str(
                "<style>i{float:left;width:7px;height:5px}b{float:right;width:13px;height:3px}</style><body>",
            );
            for index in 0..50_000 * scale {
                html.push_str(if index % 3 == 0 { "<b></b>" } else { "<i></i>" });
            }
            html.push_str("text after the floats");
        }
        "floats-in-text" => {
            html.push_str("<style>i{float:left;width:7px;height:5px}</style><body><p>");
            for index in 0..20_000 * scale {
                html.push_str(&format!("word{index} <i></i>"));
            }
        }
        "table" => {
            html.push_str("<table border=1>");
            for row in 0..100_000 * scale {
                html.push_str(&format!("<tr><td>{row}<td>row {row} of the table"));
            }
            html.push_str("</table>");
        }
        "flex" => {
            html.push_str(
                "<style>.f{display:flex;flex-wrap:wrap}.f div{flex:1 0 auto;padding:2px}</style><div class=f>",
            );
            for item in 0..10_000 * scale {
                html.push_str(&format!("<div>item {item}</div>"));
            }
            html.push_str("</div>");
        }
        "grid" => {
            html.push_str(
                "<style>.g{display:grid;grid-template-columns:repeat(auto-fill,minmax(80px,1fr));gap:4px}</style><div class=g>",
            );
            for item in 0..10_000 * scale {
                html.push_str(&format!("<div>item {item}</div>"));
            }
            html.push_str("</div>");
        }
        "nested-relative" | "nested-absolute" | "nested-lists" => {
            let (open, close) = match name {
                "nested-relative" => ("<div style=position:relative>", "</div>"),
                "nested-absolute" => ("<div style=position:absolute>", "</div>"),
                _ => ("<ul><li>", "</li></ul>"),
            };
            html.push_str("<body>");
            // 10,000 levels of elements (`ul > li` is two). Boxes deeper
            // than 20,000 are attached at that depth: past scale 2 the
            // nesting grows no more.
            let levels = if name == "nested-lists" {
                5_000
            } else {
                10_000
            };
            let depth = levels * scale;
            for _ in 0..depth {
                html.push_str(open);
            }
            html.push_str("text in the deepest box");
            for _ in 0..depth {
                html.push_str(close);
            }
        }
        _ => return None,
    }
    Some(html)
}

fn report(name: &str, started: Instant, laid: &common::Laid) {
    let timing = laid.rendered.layout.timing();
    println!(
        "{name:<20} boxes {:>7}  build {:>9.1?}  layout {:>9.1?}  finish {:>8.1?}  (everything {:.1?})",
        laid.rendered.layout.memory().boxes,
        timing.build,
        timing.layout,
        timing.finish,
        started.elapsed(),
    );
}

#[test]
fn speed() {
    let Ok(wanted) = std::env::var("FEATHER_SPEED") else {
        return;
    };
    let scale = std::env::var("FEATHER_SPEED_SCALE")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(1usize)
        .clamp(1, 100);
    let picked = |name: &str| wanted == "1" || wanted.split(',').any(|w| w == name);
    for name in [
        "floats",
        "floats-in-text",
        "table",
        "flex",
        "grid",
        "nested-relative",
        "nested-absolute",
        "nested-lists",
    ] {
        if !picked(name) {
            continue;
        }
        let Some(html) = generated(name, scale) else {
            continue;
        };
        let started = Instant::now();
        let laid = common::document(&html);
        report(name, started, &laid);
    }
    for name in ["novel-single-page", "whatwg-parsing"] {
        if !picked(name) {
            continue;
        }
        let path = common::engine_root()
            .join("conformance-local")
            .join("memory-pages")
            .join(name)
            .join("index.html");
        if !path.exists() {
            println!("{name}: not saved");
            continue;
        }
        let started = Instant::now();
        match common::load_sized(&common::file_address(&path), 1280, 800) {
            Ok(laid) => report(name, started, &laid),
            Err(error) => println!("{name}: {error}"),
        }
    }
}
