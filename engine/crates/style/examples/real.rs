//! Styles real pages and reports how it went.
//!
//! ```text
//! cargo run --release -p feather-style --example real -- <address>...
//! ```
//!
//! For each address: loads the page and its style sheets with
//! `feather-viewer`, computes every style, and prints the time, the number
//! of elements and rules, how many declarations were understood and
//! dropped (with the property names dropped most often), and the memory
//! the styles take per element. A table of all pages follows at the end.

use std::time::{Duration, Instant};

use feather_style::{SheetRef, Viewport, census, compute, imports};

/// How often the cascade is run to find its best time.
const RUNS: usize = 5;

struct Row {
    address: String,
    elements: usize,
    sheets: usize,
    rules: usize,
    first: Duration,
    best: Duration,
    declarations: usize,
    understood: f64,
    unique: usize,
    bytes_per_element: f64,
}

fn main() {
    let addresses: Vec<String> = std::env::args().skip(1).collect();
    if addresses.is_empty() {
        eprintln!("usage: real <address>...");
        std::process::exit(2);
    }
    let client =
        match feather_net::Client::new("Mozilla/5.0 (Windows NT 10.0; Win64; x64) Feather/0.1") {
            Ok(client) => client,
            Err(error) => {
                eprintln!("{error}");
                std::process::exit(1);
            }
        };
    let viewport = Viewport::new(1280.0, 720.0);
    let mut rows: Vec<Row> = Vec::new();
    for address in addresses {
        let page = match feather_viewer::load(&client, &address) {
            Ok(page) => page,
            Err(error) => {
                println!("{address}\n  FAILED: {error}\n");
                continue;
            }
        };
        let sheets: Vec<SheetRef> = page
            .sheets
            .iter()
            .map(|sheet| SheetRef::with_media(&sheet.sheet, sheet.media.as_deref()))
            .collect();

        let started = Instant::now();
        let styles = compute(&page.document, &sheets, &viewport);
        let first = started.elapsed();
        let mut best = first;
        for _ in 1..RUNS {
            let started = Instant::now();
            let again = compute(&page.document, &sheets, &viewport);
            best = best.min(started.elapsed());
            drop(again);
        }

        let stats = styles.stats();
        let memory = styles.memory();
        let counts = census(Some(&page.document), &sheets);
        let import_count: usize = page
            .sheets
            .iter()
            .map(|sheet| imports(&sheet.sheet).len())
            .sum();
        let css_bytes: usize = page.sheets.iter().map(|sheet| sheet.text_bytes).sum();

        println!("{address}");
        println!(
            "  page: {} elements, {} text nodes, {} sheets ({} KiB of CSS), {} failed to load, {} @import not followed",
            stats.elements,
            stats.text_nodes,
            page.sheets.len(),
            css_bytes / 1024,
            page.failed.len(),
            import_count,
        );
        println!(
            "  cascade: {:.1} ms first run, {:.1} ms best of {RUNS}",
            first.as_secs_f64() * 1000.0,
            best.as_secs_f64() * 1000.0,
        );
        println!(
            "  rules: {} style rules read ({} with an invalid selector), {} selectors indexed, {} that cannot match this page, {} blocks inactive, {} other at-rules",
            stats.style_rules,
            stats.invalid_selector_rules,
            stats.selectors_indexed,
            stats.selectors_unmatchable,
            stats.inactive_blocks,
            stats.skipped_at_rules,
        );
        println!(
            "  matching: {} selectors tested, {} matched, {} styles taken from the sharing cache ({} elements)",
            stats.selectors_tested,
            stats.selectors_matched,
            stats.shared_from_cache,
            stats.elements,
        );
        println!(
            "  declarations (every block and style attribute): {} total, {} understood ({:.2}%), {} dropped",
            counts.total,
            counts.understood(),
            counts.understood_percent(),
            counts.dropped(),
        );
        println!(
            "    understood: {} parsed, {} with var(), {} custom properties; dropped: {} unknown property, {} invalid value",
            counts.parsed,
            counts.with_var,
            counts.custom,
            counts.unknown_property,
            counts.invalid_value,
        );
        let active = &stats.declarations;
        println!(
            "    of the blocks that apply at {}x{}: {} total, {:.2}% understood",
            viewport.width,
            viewport.height,
            active.total,
            active.understood_percent(),
        );
        let top = counts.top_dropped(20);
        if !top.is_empty() {
            println!("    most dropped:");
            for (name, count) in top {
                println!("      {count:>6}  {name}");
            }
        }
        if !counts.invalid_samples.is_empty() {
            println!(
                "    dropped for their value (first {}):",
                counts.invalid_samples.len()
            );
            for sample in &counts.invalid_samples {
                println!("      {sample}");
            }
        }
        println!(
            "  memory: {} bytes, {:.1} bytes per element; {} distinct styles, {} pseudo-elements",
            memory.total(),
            styles.bytes_per_element(),
            stats.unique_styles,
            stats.pseudo_elements,
        );
        println!(
            "    node table {}, styles {}, property groups {}, pseudo table {}, custom properties {}",
            memory.node_table,
            memory.styles,
            memory.groups,
            memory.pseudo_table,
            memory.custom_properties,
        );
        println!();
        rows.push(Row {
            address,
            elements: stats.elements,
            sheets: page.sheets.len(),
            rules: stats.style_rules,
            first,
            best,
            declarations: counts.total,
            understood: counts.understood_percent(),
            unique: stats.unique_styles,
            bytes_per_element: styles.bytes_per_element(),
        });
    }

    if rows.is_empty() {
        return;
    }
    println!(
        "| page | elements | sheets | style rules | cascade, first (ms) | cascade, best of {RUNS} (ms) | declarations | understood | distinct styles | bytes per element |"
    );
    println!("|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|");
    for row in &rows {
        println!(
            "| {} | {} | {} | {} | {:.1} | {:.1} | {} | {:.2}% | {} | {:.1} |",
            row.address,
            row.elements,
            row.sheets,
            row.rules,
            row.first.as_secs_f64() * 1000.0,
            row.best.as_secs_f64() * 1000.0,
            row.declarations,
            row.understood,
            row.unique,
            row.bytes_per_element,
        );
    }
}
