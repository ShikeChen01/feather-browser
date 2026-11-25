//! Counts what the style system makes of every declaration in the CSS 2
//! conformance pages.
//!
//! ```text
//! cargo run --release -p feather-style --target-dir target/style --example css2_census
//! cargo run --release -p feather-style --target-dir target/style --example css2_census -- \
//!     [--root <wpt-css2 folder>] [--top <n>] [--property <name>]
//! ```
//!
//! Every `.xht`, `.html` and `.htm` file under `css/CSS2` of the suite is
//! parsed (XML or HTML), its `<style>` elements, `style` attributes and
//! the style sheets it links (`<link rel=stylesheet>`,
//! `<?xml-stylesheet?>`, and their `@import`s, read from disk) go through
//! [`feather_style::census`], and the declarations understood and dropped
//! are added up: for all pages, and for the pages that are not
//! deliberately invalid (`<meta name="flags">` without `invalid`). The
//! dropped ones are listed by property and by reason, with examples.
//! `--property` lists every dropped value of one property with a page it
//! is in.
//!
//! Each page is also styled ([`feather_style::compute_with`], 800 by 600),
//! which adds up what the declaration counts do not show: rules dropped
//! for their selector, the at-rules that are skipped, and how many
//! pseudo-element styles the pages have. The top-level at-rules of the
//! sheets are counted by name.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Component, Path, PathBuf};
use std::rc::Rc;

use feather_dom::{Document, NodeId, NodeKind, atom};
use feather_encoding::Encoding;
use feather_style::{Options, SheetRef, Viewport, census, compute_with, imports, property_names};

/// Deepest chain of `@import`s followed.
const MAX_IMPORT_DEPTH: usize = 8;

/// The counts of one group of pages.
#[derive(Default)]
struct Totals {
    files: usize,
    total: usize,
    understood: usize,
    unknown_property: usize,
    invalid_value: usize,
    /// Dropped declarations by property name.
    by_property: HashMap<String, usize>,
    /// Dropped `property: value` texts (the first forty distinct ones of
    /// each page), with how many pages have them and one such page.
    samples: HashMap<String, (usize, String)>,
}

impl Totals {
    fn add(&mut self, counts: &feather_style::DeclarationCounts, page: &str) {
        self.files += 1;
        self.total += counts.total;
        self.understood += counts.understood();
        self.unknown_property += counts.unknown_property;
        self.invalid_value += counts.invalid_value;
        for (name, count) in &counts.dropped_names {
            *self.by_property.entry(name.to_string()).or_default() += *count as usize;
        }
        for sample in &counts.invalid_samples {
            let entry = self
                .samples
                .entry(sample.clone())
                .or_insert_with(|| (0, page.to_string()));
            entry.0 += 1;
        }
    }

    fn dropped(&self) -> usize {
        self.unknown_property + self.invalid_value
    }

    fn row(&self, label: &str) {
        let percent = |part: usize| {
            if self.total == 0 {
                100.0
            } else {
                part as f64 * 100.0 / self.total as f64
            }
        };
        println!(
            "{label:<26} {:>6} {:>13} {:>11} {:>7.2}% {:>8} {:>6.2}% {:>9} {:>9}",
            self.files,
            self.total,
            self.understood,
            percent(self.understood),
            self.dropped(),
            percent(self.dropped()),
            self.unknown_property,
            self.invalid_value,
        );
    }
}

/// Style sheets read from disk, parsed once.
struct Sheets {
    root: PathBuf,
    parsed: HashMap<PathBuf, Option<Rc<feather_css::Stylesheet>>>,
    missing: BTreeMap<String, usize>,
    remote: usize,
    linked: usize,
}

impl Sheets {
    /// The file an address in `from` (a page or a sheet) names: relative
    /// to that file's folder, or to the suite's root for `/path`. `None`
    /// for addresses with a scheme.
    fn locate(&self, from: &Path, address: &str) -> Option<PathBuf> {
        let address = address.trim();
        let address = address.split(['?', '#']).next().unwrap_or("");
        if address.is_empty() {
            return None;
        }
        if address.contains("://") || address.starts_with("data:") || address.starts_with("//") {
            return None;
        }
        let address = percent_decode(address);
        let joined = match address.strip_prefix('/') {
            Some(rest) => self.root.join(rest),
            None => from.parent().unwrap_or(Path::new("")).join(&address),
        };
        // Tidy `a/../b` so that one file has one path.
        let mut path = PathBuf::new();
        for part in joined.components() {
            match part {
                Component::ParentDir => {
                    path.pop();
                }
                Component::CurDir => {}
                other => path.push(other),
            }
        }
        Some(path)
    }

    /// The sheet at `path`, with the sheets it imports before it.
    fn load(
        &mut self,
        path: &Path,
        depth: usize,
        chain: &mut Vec<PathBuf>,
        out: &mut Vec<Rc<feather_css::Stylesheet>>,
    ) {
        if depth > MAX_IMPORT_DEPTH || chain.iter().any(|seen| seen == path) {
            return;
        }
        let sheet = match self.parsed.get(path) {
            Some(known) => known.clone(),
            None => {
                let sheet = std::fs::read(path)
                    .ok()
                    .map(|bytes| Rc::new(feather_css::parse_stylesheet(&decode_css(&bytes))));
                self.parsed.insert(path.to_path_buf(), sheet.clone());
                sheet
            }
        };
        let Some(sheet) = sheet else {
            let shown = path
                .strip_prefix(&self.root)
                .unwrap_or(path)
                .display()
                .to_string();
            *self.missing.entry(shown.replace('\\', "/")).or_default() += 1;
            return;
        };
        self.linked += 1;
        chain.push(path.to_path_buf());
        self.imports(&sheet, path, depth, chain, out);
        chain.pop();
        out.push(sheet);
    }

    /// The sheets that `sheet`, which is in the file `from`, imports.
    fn imports(
        &mut self,
        sheet: &feather_css::Stylesheet,
        from: &Path,
        depth: usize,
        chain: &mut Vec<PathBuf>,
        out: &mut Vec<Rc<feather_css::Stylesheet>>,
    ) {
        for import in imports(sheet) {
            match self.locate(from, &import.url) {
                Some(target) => self.load(&target, depth + 1, chain, out),
                None => self.remote += 1,
            }
        }
    }
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        let hex = |at: usize| {
            bytes
                .get(at)
                .and_then(|byte| (*byte as char).to_digit(16))
                .map(|digit| digit as u8)
        };
        if bytes[index] == b'%'
            && let (Some(high), Some(low)) = (hex(index + 1), hex(index + 2))
        {
            out.push(high * 16 + low);
            index += 3;
        } else {
            out.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// A style sheet's text: a byte-order mark or an `@charset` rule at the
/// very start names the encoding, UTF-8 otherwise (CSS Syntax 3, section
/// 3.2).
fn decode_css(bytes: &[u8]) -> String {
    if let Some((encoding, _)) = feather_encoding::byte_order_mark(bytes) {
        return encoding.decode(bytes);
    }
    let declared = bytes
        .strip_prefix(b"@charset \"")
        .and_then(|rest| {
            let end = rest.iter().take(100).position(|byte| *byte == b'"')?;
            rest.get(end + 1).filter(|byte| **byte == b';')?;
            Encoding::for_label_bytes(&rest[..end])
        })
        // A sheet that reads as ASCII up to here is not really UTF-16.
        .filter(|encoding| !encoding.name().starts_with("UTF-16"));
    declared.unwrap_or(Encoding::utf8()).decode(bytes)
}

/// An XML document's text: a byte-order mark, the `encoding` of the XML
/// declaration, UTF-8.
fn decode_xml(bytes: &[u8]) -> String {
    let head = &bytes[..bytes.len().min(200)];
    let declared = head
        .starts_with(b"<?xml")
        .then(|| {
            let end = head.iter().position(|byte| *byte == b'>')?;
            let declaration = std::str::from_utf8(&head[..end]).ok()?;
            let after = &declaration[declaration.find("encoding")? + "encoding".len()..];
            let after = after.trim_start().strip_prefix('=')?.trim_start();
            let quote = after.chars().next().filter(|c| *c == '"' || *c == '\'')?;
            let rest = &after[1..];
            Some(rest[..rest.find(quote)?].to_string())
        })
        .flatten();
    feather_encoding::sniff_xml(bytes, None, declared.as_deref())
        .encoding
        .decode(bytes)
}

/// The value of pseudo-attribute `name` in the data of an
/// `<?xml-stylesheet?>` processing instruction.
fn pseudo_attribute<'a>(data: &'a str, name: &str) -> Option<&'a str> {
    let mut rest = data;
    while let Some(found) = rest.find(name) {
        let before_ok = rest[..found]
            .chars()
            .next_back()
            .is_none_or(char::is_whitespace);
        let after = rest[found + name.len()..].trim_start();
        if before_ok && let Some(value) = after.strip_prefix('=') {
            let value = value.trim_start();
            let quote = value.chars().next().filter(|c| *c == '"' || *c == '\'')?;
            let value = &value[1..];
            return Some(&value[..value.find(quote)?]);
        }
        rest = &rest[found + name.len()..];
    }
    None
}

/// What a page says about its styles.
#[derive(Default)]
struct PageStyles {
    /// `<meta name="flags">` has `invalid`.
    invalid: bool,
    /// The text of each `<style>` element.
    embedded: Vec<String>,
    /// The addresses of the linked sheets.
    linked: Vec<String>,
}

fn next_in_tree(doc: &Document, node: NodeId) -> Option<NodeId> {
    if let Some(child) = doc.first_child(node) {
        return Some(child);
    }
    let mut at = Some(node);
    while let Some(current) = at {
        if let Some(sibling) = doc.next_sibling(current) {
            return Some(sibling);
        }
        at = doc.parent(current);
    }
    None
}

fn page_styles(doc: &Document) -> PageStyles {
    let mut found = PageStyles::default();
    let mut next = Some(doc.root());
    while let Some(node) = next {
        next = next_in_tree(doc, node);
        match doc.kind(node) {
            NodeKind::ProcessingInstruction => {
                if let Some(instruction) = doc.processing_instruction(node)
                    && &*instruction.target == "xml-stylesheet"
                    && pseudo_attribute(&instruction.data, "type")
                        .is_none_or(|kind| kind.trim().eq_ignore_ascii_case("text/css"))
                    && let Some(address) = pseudo_attribute(&instruction.data, "href")
                {
                    found.linked.push(address.to_string());
                }
            }
            NodeKind::Element => {
                let Some(name) = doc.element_name(node) else {
                    continue;
                };
                if name.local == atom::META {
                    if doc
                        .attribute(node, atom::NAME)
                        .is_some_and(|name| name.trim().eq_ignore_ascii_case("flags"))
                        && doc.attribute(node, atom::CONTENT).is_some_and(|flags| {
                            flags
                                .split_ascii_whitespace()
                                .any(|flag| flag.eq_ignore_ascii_case("invalid"))
                        })
                    {
                        found.invalid = true;
                    }
                } else if name.local == atom::STYLE {
                    // A style element of another type is not CSS.
                    let css = doc.attribute(node, atom::TYPE).is_none_or(|kind| {
                        let kind = kind.split(';').next().unwrap_or("").trim();
                        kind.is_empty() || kind.eq_ignore_ascii_case("text/css")
                    });
                    if css {
                        let mut text = String::new();
                        for child in doc.children(node) {
                            if let Some(data) = doc.text(child) {
                                text.push_str(data);
                            }
                        }
                        found.embedded.push(text);
                    }
                } else if name.local == atom::LINK
                    && doc.attribute(node, atom::REL).is_some_and(|rel| {
                        rel.split_ascii_whitespace()
                            .any(|word| word.eq_ignore_ascii_case("stylesheet"))
                    })
                    && doc.attribute(node, atom::TYPE).is_none_or(|kind| {
                        let kind = kind.split(';').next().unwrap_or("").trim();
                        kind.is_empty() || kind.eq_ignore_ascii_case("text/css")
                    })
                    && let Some(address) = doc.attribute(node, atom::HREF)
                {
                    found.linked.push(address.to_string());
                }
            }
            _ => {}
        }
    }
    found
}

/// Sums of [`feather_style::Stats`] over the pages.
#[derive(Default)]
struct Cascade {
    elements: usize,
    style_rules: usize,
    invalid_selector_rules: usize,
    skipped_at_rules: usize,
    generated: usize,
    first_line: usize,
    first_letter: usize,
    marker: usize,
}

impl Cascade {
    fn add(&mut self, stats: &feather_style::Stats) {
        self.elements += stats.elements;
        self.style_rules += stats.style_rules;
        self.invalid_selector_rules += stats.invalid_selector_rules;
        self.skipped_at_rules += stats.skipped_at_rules;
        self.generated += stats.pseudo_elements;
        self.first_line += stats.first_line_styles;
        self.first_letter += stats.first_letter_styles;
        self.marker += stats.marker_styles;
    }
}

fn collect_pages(folder: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return;
    };
    let mut entries: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).collect();
    entries.sort();
    for path in entries {
        if path.is_dir() {
            collect_pages(&path, out);
        } else if path
            .extension()
            .and_then(|extension| extension.to_str())
            .is_some_and(|extension| {
                ["xht", "html", "htm"]
                    .iter()
                    .any(|known| extension.eq_ignore_ascii_case(known))
            })
        {
            out.push(path);
        }
    }
}

fn main() {
    let mut root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../conformance/wpt-css2");
    let mut top = 40usize;
    let mut property: Option<String> = None;
    let mut arguments = std::env::args().skip(1);
    while let Some(argument) = arguments.next() {
        match argument.as_str() {
            "--root" => {
                if let Some(value) = arguments.next() {
                    root = PathBuf::from(value);
                }
            }
            "--top" => top = arguments.next().and_then(|n| n.parse().ok()).unwrap_or(top),
            "--property" => property = arguments.next().map(|name| name.to_ascii_lowercase()),
            other => {
                eprintln!("unknown argument {other}");
                std::process::exit(2);
            }
        }
    }
    let pages_root = root.join("css").join("CSS2");
    let mut pages: Vec<PathBuf> = Vec::new();
    collect_pages(&pages_root, &mut pages);
    if pages.is_empty() {
        eprintln!("no pages under {}", pages_root.display());
        std::process::exit(1);
    }

    let known: HashSet<&str> = property_names().into_iter().collect();
    let mut sheets = Sheets {
        root: root.clone(),
        parsed: HashMap::new(),
        missing: BTreeMap::new(),
        remote: 0,
        linked: 0,
    };
    let mut all = Totals::default();
    let mut valid = Totals::default();
    let mut invalid = Totals::default();
    let mut syntax_folder = Totals::default();
    let mut by_kind = [0usize; 3];
    let mut quirks_pages = 0usize;
    let mut xml_errors = 0usize;
    let mut embedded_sheets = 0usize;
    let mut pages_with_dropped = 0usize;
    let mut at_rules: BTreeMap<String, usize> = BTreeMap::new();
    let mut cascade = Cascade::default();
    let viewport = Viewport::new(800.0, 600.0);

    for path in &pages {
        let Ok(bytes) = std::fs::read(path) else {
            continue;
        };
        let extension = path
            .extension()
            .and_then(|extension| extension.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let doc = if extension == "xht" {
            by_kind[0] += 1;
            let parsed = feather_xml::parse_document_with(
                &decode_xml(&bytes),
                &feather_xml::ParseOptions::default(),
            );
            if parsed.error.is_some() {
                xml_errors += 1;
            }
            parsed.document
        } else {
            by_kind[if extension == "html" { 1 } else { 2 }] += 1;
            let (text, _) = feather_encoding::decode_html(&bytes, None);
            feather_html::parse_document(&text)
        };
        if doc.quirks_mode() == feather_dom::QuirksMode::Quirks {
            quirks_pages += 1;
        }
        let styles = page_styles(&doc);
        // In document order it would be links and style elements mixed;
        // for counting, the order does not matter.
        let mut loaded: Vec<Rc<feather_css::Stylesheet>> = Vec::new();
        let mut chain: Vec<PathBuf> = Vec::new();
        for address in &styles.linked {
            match sheets.locate(path, address) {
                Some(target) => sheets.load(&target, 0, &mut chain, &mut loaded),
                None => sheets.remote += 1,
            }
        }
        for text in &styles.embedded {
            embedded_sheets += 1;
            let sheet = feather_css::parse_stylesheet(text);
            sheets.imports(&sheet, path, 0, &mut chain, &mut loaded);
            loaded.push(Rc::new(sheet));
        }
        let refs: Vec<SheetRef> = loaded.iter().map(|sheet| SheetRef::new(sheet)).collect();
        let counts = census(Some(&doc), &refs);
        let shown = path
            .strip_prefix(&pages_root)
            .unwrap_or(path)
            .display()
            .to_string()
            .replace('\\', "/");
        if counts.dropped() > 0 {
            pages_with_dropped += 1;
        }
        for sheet in &loaded {
            for item in &sheet.rules {
                if let feather_css::RuleItem::Rule(feather_css::Rule::At(rule)) = item {
                    *at_rules
                        .entry(sheet.arena.str(rule.name).to_ascii_lowercase())
                        .or_default() += 1;
                }
            }
        }
        let address = format!("https://suite.test/css/CSS2/{shown}");
        let options = Options::new().with_document_base(&address);
        let computed = compute_with(&doc, &refs, &viewport, &options);
        cascade.add(computed.stats());
        all.add(&counts, &shown);
        if styles.invalid {
            invalid.add(&counts, &shown);
        } else {
            valid.add(&counts, &shown);
        }
        if shown.starts_with("syntax/") {
            syntax_folder.add(&counts, &shown);
        }
    }

    println!(
        "CSS 2 conformance pages under {}:",
        pages_root.display().to_string().replace('\\', "/")
    );
    println!(
        "  {} pages ({} .xht, {} .html, {} .htm); {} in quirks mode; {} not well-formed XML (styled up to the error)",
        pages.len(),
        by_kind[0],
        by_kind[1],
        by_kind[2],
        quirks_pages,
        xml_errors
    );
    println!(
        "  {} <style> elements; {} linked or imported sheets read ({} distinct files); {} not found; {} with a remote address",
        embedded_sheets,
        sheets.linked,
        sheets
            .parsed
            .values()
            .filter(|sheet| sheet.is_some())
            .count(),
        sheets.missing.values().sum::<usize>(),
        sheets.remote
    );
    for (path, count) in &sheets.missing {
        println!("    not found: {path} ({count} times)");
    }
    println!(
        "  {} pages have at least one dropped declaration",
        pages_with_dropped
    );
    println!(
        "  styled at 800x600: {} elements; {} style rules read, {} more dropped for an invalid selector; {} at-rules skipped",
        cascade.elements,
        cascade.style_rules,
        cascade.invalid_selector_rules,
        cascade.skipped_at_rules
    );
    println!(
        "  pseudo-element styles: {} ::before/::after boxes, {} ::first-line, {} ::first-letter, {} ::marker",
        cascade.generated, cascade.first_line, cascade.first_letter, cascade.marker
    );
    let names: Vec<String> = at_rules
        .iter()
        .map(|(name, count)| format!("@{name} {count}"))
        .collect();
    println!("  top-level at-rules by name: {}", names.join(", "));
    println!();
    println!(
        "{:<26} {:>6} {:>13} {:>11} {:>8} {:>8} {:>7} {:>9} {:>9}",
        "", "pages", "declarations", "understood", "", "dropped", "", "unknown", "invalid"
    );
    println!(
        "{:<26} {:>6} {:>13} {:>11} {:>8} {:>8} {:>7} {:>9} {:>9}",
        "", "", "", "", "", "", "", "property", "value"
    );
    all.row("all pages");
    valid.row("without flag \"invalid\"");
    invalid.row("with flag \"invalid\"");
    syntax_folder.row("folder syntax/ (any flag)");

    for (label, totals) in [
        ("pages without flag \"invalid\"", &valid),
        ("pages with flag \"invalid\"", &invalid),
    ] {
        println!();
        println!(
            "dropped in {label}: {} declarations of {} properties; the {} largest groups:",
            totals.dropped(),
            totals.by_property.len(),
            top.min(totals.by_property.len())
        );
        println!(
            "  {:>6}  {:<17} {:<28} examples (pages having them)",
            "count", "reason", "property"
        );
        let mut groups: Vec<(&String, &usize)> = totals.by_property.iter().collect();
        groups.sort_by(|a, b| b.1.cmp(a.1).then(a.0.cmp(b.0)));
        for (name, count) in groups.into_iter().take(top) {
            let reason = if known.contains(name.as_str()) || name.starts_with("--") {
                "invalid value"
            } else {
                "unknown property"
            };
            let prefix = format!("{name}: ");
            let mut examples: Vec<(&String, &(usize, String))> = totals
                .samples
                .iter()
                .filter(|(text, _)| text.starts_with(&prefix))
                .collect();
            examples.sort_by(|a, b| b.1.0.cmp(&a.1.0).then(a.0.cmp(b.0)));
            let shown: Vec<String> = examples
                .iter()
                .take(4)
                .map(|(text, (pages, _))| format!("`{}` ({pages})", &text[prefix.len()..]))
                .collect();
            println!("  {count:>6}  {reason:<17} {name:<28} {}", shown.join("  "));
        }
    }

    if let Some(property) = property {
        println!();
        println!("every dropped value of `{property}` sampled, with a page it is in:");
        let prefix = format!("{property}: ");
        let mut examples: Vec<(&String, &(usize, String))> = all
            .samples
            .iter()
            .filter(|(text, _)| text.starts_with(&prefix))
            .collect();
        examples.sort_by(|a, b| b.1.0.cmp(&a.1.0).then(a.0.cmp(b.0)));
        for (text, (count, page)) in examples {
            println!("  {count:>5}  {text}    [{page}]");
        }
    }
}
