//! How fast the parser reads the XHTML pages of the CSS2 tests, next to
//! the HTML parser on the same text.
//!
//! `cargo run -p feather-xml --release --example speed --target-dir target/xml`

use std::path::Path;
use std::time::Instant;

fn main() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance/wpt-css2/css/CSS2");
    let mut pages = Vec::new();
    let mut pending = vec![root];
    while let Some(folder) = pending.pop() {
        let Ok(entries) = std::fs::read_dir(&folder) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                pending.push(path);
            } else if path.extension().is_some_and(|extension| extension == "xht")
                && let Ok(text) = std::fs::read_to_string(&path)
            {
                pages.push(text);
            }
        }
    }
    if pages.is_empty() {
        eprintln!("no pages: fetch them with `node conformance/fetch.mjs wpt-css2`");
        std::process::exit(1);
    }
    let bytes: usize = pages.iter().map(String::len).sum();
    let megabytes = bytes as f64 / 1e6;
    println!("{} pages, {megabytes:.1} MB", pages.len());

    let with_doctype = pages
        .iter()
        .filter(|page| page.contains("<!DOCTYPE"))
        .count();
    println!("{with_doctype} of them have a DOCTYPE");

    let time = |name: &str, parse: &dyn Fn(&str) -> usize| {
        let mut best = f64::MAX;
        let mut nodes = 0;
        for _ in 0..3 {
            let started = Instant::now();
            nodes = pages.iter().map(|page| parse(page)).sum();
            best = best.min(started.elapsed().as_secs_f64());
        }
        println!(
            "{name:<22} {:>7.1} ms  {:>6.1} MB/s  {:>6.1} us/page  {nodes} nodes",
            best * 1e3,
            megabytes / best,
            best * 1e6 / pages.len() as f64
        );
    };
    time("XML parser", &|page| {
        feather_xml::parse_document(page).map_or(0, |document| document.node_count())
    });
    time("HTML parser", &|page| {
        feather_html::parse_document(page).node_count()
    });
}
