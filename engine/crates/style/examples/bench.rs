//! Measures the cascade on a synthetic page: 2,000 elements and 7,500
//! style rules by default.
//!
//! ```text
//! cargo run --release -p feather-style --example bench [-- <elements> <rules>]
//! ```
//!
//! The page is a tree of sections, lists, paragraphs and links carrying
//! classes from a pool of 600 and a few ids; the rules are the mix a real
//! sheet has (classes, compounds, descendants, children, siblings, ids,
//! attributes, structural pseudo-classes, `:not()`, `:is()`), three or
//! four declarations each, a sixth of them inside `@media`.

use std::time::{Duration, Instant};

use feather_style::{SheetRef, Viewport, compute};

const CLASSES: usize = 600;
const TAGS: &[&str] = &[
    "div", "section", "p", "span", "a", "ul", "li", "h2", "article", "em",
];

struct Random(u64);

impl Random {
    fn next(&mut self) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) as usize
    }
}

/// A page with exactly `elements` elements below `<body>`.
fn page(elements: usize, random: &mut Random) -> String {
    let mut html = String::from("<!doctype html><html><head><title>bench</title></head><body>");
    let mut open: Vec<&str> = Vec::new();
    for index in 0..elements {
        // Keep the tree between 3 and 12 levels deep.
        while open.len() > 3 && (open.len() > 12 || random.next().is_multiple_of(3)) {
            html.push_str(&format!("</{}>", open.pop().unwrap_or("div")));
        }
        let tag = TAGS[random.next() % TAGS.len()];
        html.push_str(&format!("<{tag}"));
        let classes = random.next() % 4;
        if classes > 0 {
            html.push_str(" class='");
            for _ in 0..classes {
                html.push_str(&format!("c{} ", random.next() % CLASSES));
            }
            html.push('\'');
        }
        if index % 40 == 0 {
            html.push_str(&format!(" id=i{}", index / 40));
        }
        if tag == "a" {
            html.push_str(&format!(" href='/{index}'"));
        }
        if random.next().is_multiple_of(16) {
            html.push_str(" data-state=open");
        }
        html.push('>');
        html.push_str("text ");
        open.push(tag);
    }
    while let Some(tag) = open.pop() {
        html.push_str(&format!("</{tag}>"));
    }
    html.push_str("</body></html>");
    html
}

const DECLARATIONS: &[&str] = &[
    "color: #123456",
    "margin: 0 auto 1em",
    "padding: 4px 8px",
    "display: flex",
    "display: block",
    "font-size: 0.875rem",
    "font-weight: 600",
    "line-height: 1.5",
    "border: 1px solid rgba(0, 0, 0, 0.1)",
    "border-radius: 4px",
    "background: #fafafa",
    "width: calc(100% - 2rem)",
    "max-width: 60em",
    "text-decoration: none",
    "position: relative",
    "flex: 1 1 auto",
    "gap: var(--gap, 8px)",
    "color: var(--fg)",
    "opacity: 0.8",
    "text-align: center",
    "--gap: 12px",
    "overflow: hidden",
    "white-space: nowrap",
    "font: italic 12px/1.2 Georgia, serif",
];

/// A sheet of exactly `rules` style rules.
fn sheet(rules: usize, random: &mut Random) -> String {
    let mut css = String::from(":root { --fg: #222; --gap: 8px }\n");
    let class = |random: &mut Random| format!(".c{}", random.next() % CLASSES);
    let tag = |random: &mut Random| TAGS[random.next() % TAGS.len()];
    let mut in_media = false;
    for index in 1..rules {
        if index % 60 == 50 {
            css.push_str("@media (min-width: 768px) {\n");
            in_media = true;
        }
        let selector = match random.next() % 20 {
            0..=5 => class(random),
            6 | 7 => format!("{}{}", tag(random), class(random)),
            8 | 9 => format!("{} {}", class(random), class(random)),
            10 => format!("{} > {}", class(random), tag(random)),
            11 => format!("{} {} {}", tag(random), class(random), tag(random)),
            12 => format!("{}{}", class(random), class(random)),
            13 => format!("#i{} {}", random.next() % 50, class(random)),
            14 => format!("{}:not({})", class(random), class(random)),
            15 => format!(
                "{}:first-child, {}:last-child",
                class(random),
                class(random)
            ),
            16 => format!("{} + {}", tag(random), class(random)),
            17 => format!(":is({}, {}) {}", class(random), class(random), tag(random)),
            18 => format!("{}[data-state=open]", tag(random)),
            _ => format!("{}:nth-child(2n + 1) ~ {}", tag(random), tag(random)),
        };
        css.push_str(&selector);
        css.push_str(" {");
        for _ in 0..3 + random.next() % 2 {
            css.push(' ');
            css.push_str(DECLARATIONS[random.next() % DECLARATIONS.len()]);
            css.push(';');
        }
        css.push_str(" }\n");
        if in_media && index % 60 == 59 {
            css.push_str("}\n");
            in_media = false;
        }
    }
    if in_media {
        css.push_str("}\n");
    }
    css
}

fn milliseconds(duration: Duration) -> f64 {
    duration.as_secs_f64() * 1000.0
}

fn main() {
    let mut arguments = std::env::args().skip(1);
    let elements: usize = arguments
        .next()
        .and_then(|text| text.parse().ok())
        .unwrap_or(2000);
    let rules: usize = arguments
        .next()
        .and_then(|text| text.parse().ok())
        .unwrap_or(7500);
    let mut random = Random(0x2545_f491_4f6c_dd1d);
    let html = page(elements.saturating_sub(3), &mut random);
    let css = sheet(rules, &mut random);

    let started = Instant::now();
    let document = feather_html::parse_document(&html);
    let parse_html = started.elapsed();
    let started = Instant::now();
    let stylesheet = feather_css::parse_stylesheet(&css);
    let parse_css = started.elapsed();
    let sheets = [SheetRef::new(&stylesheet)];
    let viewport = Viewport::new(1280.0, 720.0);

    let mut times: Vec<Duration> = Vec::new();
    let mut styles = None;
    for _ in 0..20 {
        let started = Instant::now();
        let computed = compute(&document, &sheets, &viewport);
        times.push(started.elapsed());
        styles = Some(computed);
    }
    let Some(styles) = styles else {
        return;
    };
    let first = times[0];
    times.sort();
    let stats = styles.stats();
    println!(
        "page: {} elements, {} text nodes ({} KiB of HTML, parsed in {:.1} ms)",
        stats.elements,
        stats.text_nodes,
        html.len() / 1024,
        milliseconds(parse_html)
    );
    println!(
        "sheet: {} style rules, {} declarations ({} KiB of CSS, parsed in {:.1} ms)",
        stats.style_rules,
        stats.declarations.total,
        css.len() / 1024,
        milliseconds(parse_css)
    );
    println!(
        "cascade: {:.1} ms first run, {:.1} ms median, {:.1} ms best of {}",
        milliseconds(first),
        milliseconds(times[times.len() / 2]),
        milliseconds(times[0]),
        times.len()
    );
    println!(
        "matching: {} selectors indexed, {} that cannot match this page, {} tested ({:.1} per element), {} matched",
        stats.selectors_indexed,
        stats.selectors_unmatchable,
        stats.selectors_tested,
        stats.selectors_tested as f64 / stats.elements.max(1) as f64,
        stats.selectors_matched
    );
    println!(
        "styles: {} distinct, {} styles taken from the sharing cache, {:.1} bytes per element",
        stats.unique_styles,
        stats.shared_from_cache,
        styles.bytes_per_element()
    );
    if !cfg!(debug_assertions) {
        println!(
            "target: well under 300 ms for 2,000 elements and 7,500 rules: {}",
            if milliseconds(times[times.len() / 2]) < 100.0 {
                "met"
            } else {
                "NOT met"
            }
        );
    }
}
