//! Shared by `tests/conformance.rs`, `tests/robustness.rs` and
//! `examples/conformance.rs`: the W3C XML Conformance Test Suite, the
//! `.xht` pages of the CSS 2 reference tests, and the comparison of this
//! parser's trees with the HTML parser's.

#![allow(dead_code)]

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use feather_dom::{Document, Namespace, NodeId, NodeKind};
use feather_xml::{ParseOptions, Parsed};

pub fn engine_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// The directory holding the suite's `xmlconf.xml`: `FEATHER_XMLCONF` if
/// set, else `conformance/xmlconf`, else `target/xmlconf/xmlconf`.
pub fn xmlconf_dir() -> Option<PathBuf> {
    let candidates = [
        std::env::var_os("FEATHER_XMLCONF").map(PathBuf::from),
        Some(engine_dir().join("conformance/xmlconf")),
        Some(engine_dir().join("conformance/xmlconf/xmlconf")),
        Some(engine_dir().join("target/xmlconf/xmlconf")),
    ];
    candidates
        .into_iter()
        .flatten()
        .find(|dir| dir.join("xmlconf.xml").is_file())
}

/// The CSS 2 reference tests: `FEATHER_CSS2` if set, else the pinned copy.
pub fn css2_dir() -> Option<PathBuf> {
    let dir = std::env::var_os("FEATHER_CSS2")
        .map(PathBuf::from)
        .unwrap_or_else(|| engine_dir().join("conformance/wpt-css2/css/CSS2"));
    dir.is_dir().then_some(dir)
}

/// Every file under `dir`, sorted by path.
pub fn all_files(dir: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut pending = vec![dir.to_path_buf()];
    while let Some(dir) = pending.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                pending.push(path);
            } else {
                found.push(path);
            }
        }
    }
    found.sort();
    found
}

/// Every file under `dir` with this extension, sorted by path.
pub fn files_under(dir: &Path, extension: &str) -> Vec<PathBuf> {
    let mut found = all_files(dir);
    found.retain(|path| path.extension().is_some_and(|x| x == extension));
    found
}

/// `path` relative to `base`, with forward slashes.
pub fn relative(path: &Path, base: &Path) -> String {
    path.strip_prefix(base)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}

// ===== decoding: what the loader does before the parser =====

fn utf16(bytes: &[u8], big_endian: bool) -> Result<String, String> {
    if !bytes.len().is_multiple_of(2) {
        return Err("UTF-16 text with an odd number of bytes".into());
    }
    let units = bytes.chunks_exact(2).map(|pair| {
        if big_endian {
            u16::from_be_bytes([pair[0], pair[1]])
        } else {
            u16::from_le_bytes([pair[0], pair[1]])
        }
    });
    char::decode_utf16(units)
        .collect::<Result<String, _>>()
        .map_err(|e| format!("invalid UTF-16: {e}"))
}

/// Decodes a document the way XML 1.0 (4.3.3) asks, strictly: the encoding
/// comes from [`feather_xml::detect_encoding`], bytes that are not valid in
/// it are a fatal error, and so is an encoding declaration that the
/// byte-order mark contradicts. A byte-order mark stays in the text as
/// U+FEFF: the parser skips one, so a second one is the error it should be.
///
/// This stands in for the engine's loader. It decodes what the test data
/// needs: UTF-8, UTF-16, ISO-8859-1, ISO-8859-15, US-ASCII, and text that
/// is all ASCII whatever (ASCII-compatible) encoding it declares.
pub fn decode(bytes: &[u8]) -> Result<String, String> {
    if feather_xml::encoding_declaration_conflicts(bytes) {
        return Err("the byte-order mark contradicts the encoding declaration".into());
    }
    let label = feather_xml::detect_encoding(bytes).map(str::to_ascii_lowercase);
    let text = match label.as_deref() {
        None | Some("utf-8" | "utf8") => {
            String::from_utf8(bytes.to_vec()).map_err(|e| format!("invalid UTF-8: {e}"))?
        }
        Some("utf-16be") => utf16(bytes, true)?,
        Some("utf-16le") => utf16(bytes, false)?,
        Some("utf-16") => return Err("UTF-16 is declared but the bytes are not UTF-16".into()),
        Some("iso-8859-1" | "latin1") => bytes.iter().map(|&b| b as char).collect(),
        Some("iso-8859-15") => bytes
            .iter()
            .map(|&b| match b {
                0xA4 => '\u{20AC}',
                0xA6 => '\u{160}',
                0xA8 => '\u{161}',
                0xB4 => '\u{17D}',
                0xB8 => '\u{17E}',
                0xBC => '\u{152}',
                0xBD => '\u{153}',
                0xBE => '\u{178}',
                b => b as char,
            })
            .collect(),
        Some("us-ascii" | "ascii") if !bytes.is_ascii() => {
            return Err("a byte above 0x7F in US-ASCII".into());
        }
        Some(other) if !bytes.is_ascii() || other.starts_with("utf-32") => {
            return Err(format!("this harness has no decoder for '{other}'"));
        }
        Some(_) => bytes.iter().map(|&b| b as char).collect(),
    };
    Ok(text)
}

// ===== the W3C XML Conformance Test Suite =====

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    /// Must be accepted.
    Valid,
    /// Well-formed but not valid: a non-validating parser must accept it.
    Invalid,
    /// Must be rejected.
    NotWf,
    /// An error a processor may report or not.
    Error,
}

#[derive(Clone, Debug)]
pub struct TestCase {
    pub id: String,
    /// `xmltest`, `sun`, `oasis`, `ibm`, `eduni` or `japanese`.
    pub collection: String,
    /// The test document, relative to the suite directory.
    pub uri: String,
    pub path: PathBuf,
    pub kind: Kind,
    /// `none`, `general`, `parameter` or `both`: the external entities the
    /// expected result depends on.
    pub entities: String,
    pub version: String,
    pub edition: String,
    pub recommendation: String,
    /// False for the documents that use colons in ways Namespaces in XML
    /// does not allow: they are to be run without namespace processing.
    pub namespaces: bool,
    /// The expected canonical form, if the catalogue gives one.
    pub output: Option<PathBuf>,
    pub sections: String,
    pub description: String,
}

/// Why a test does not count for this parser.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Skip {
    /// For XML 1.1 or Namespaces 1.1.
    Xml11,
    /// For the first four editions of XML 1.0 only (they had another
    /// definition of names).
    OldEdition,
    /// The catalogue says the result depends on external entities, which
    /// this parser never reads.
    ExternalEntities,
    /// An "error" test: either outcome conforms.
    Optional,
}

impl TestCase {
    pub fn skip(&self) -> Option<Skip> {
        let has = |list: &str, item: &str| list.split_whitespace().any(|x| x == item);
        if (!self.version.is_empty() && !has(&self.version, "1.0"))
            || matches!(self.recommendation.as_str(), "XML1.1" | "NS1.1")
        {
            return Some(Skip::Xml11);
        }
        if !self.edition.is_empty() && !has(&self.edition, "5") {
            return Some(Skip::OldEdition);
        }
        if self.entities != "none" {
            return Some(Skip::ExternalEntities);
        }
        if self.kind == Kind::Error {
            return Some(Skip::Optional);
        }
        None
    }
}

/// `(entity name, system identifier)` of the external entities the master
/// catalogue declares: one per collection catalogue.
fn catalogue_files(master: &str) -> Vec<String> {
    let mut files = Vec::new();
    for declaration in master.split("<!ENTITY").skip(1) {
        let mut words = declaration.split_whitespace();
        let (Some(_name), Some("SYSTEM"), Some(literal)) =
            (words.next(), words.next(), words.next())
        else {
            continue;
        };
        let literal = literal.trim_end_matches('>');
        files.push(literal.trim_matches(['"', '\'']).to_string());
    }
    files
}

fn attribute(doc: &Document, element: NodeId, name: &str) -> Option<String> {
    let atom = doc.lookup_atom(name)?;
    doc.attribute(element, atom).map(str::to_string)
}

fn text_content(doc: &Document, root: NodeId) -> String {
    let mut out = String::new();
    let mut stack = vec![root];
    while let Some(id) = stack.pop() {
        if let Some(text) = doc.text(id) {
            out.push_str(text);
        }
        let children: Vec<NodeId> = doc.children(id).collect();
        stack.extend(children.into_iter().rev());
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Reads the suite's catalogues. The master file pulls each collection's
/// catalogue in as an external entity; this parser does not read external
/// entities, so the harness parses each catalogue file on its own (wrapped
/// in an element, since some are a bare list of `TEST` elements). A test's
/// `URI` is relative to its catalogue file.
pub fn load_catalogue(dir: &Path) -> Vec<TestCase> {
    let master = fs::read_to_string(dir.join("xmlconf.xml")).expect("xmlconf.xml");
    let mut tests = Vec::new();
    for file in catalogue_files(&master) {
        let path = dir.join(&file);
        let text = fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("cannot read {}: {e}", path.display()));
        // A text declaration cannot stand in the middle of a document.
        let body = match text.strip_prefix("<?xml") {
            Some(rest) => rest.split_once("?>").map_or("", |(_, body)| body),
            None => &text,
        };
        let wrapped = format!("<catalogue>{body}</catalogue>");
        let doc = feather_xml::parse_document(&wrapped)
            .unwrap_or_else(|e| panic!("{} does not parse: {e}", path.display()));
        let base = path.parent().unwrap_or(dir);
        let collection = file.split('/').next().unwrap_or("").to_string();
        let mut stack = vec![doc.root()];
        while let Some(id) = stack.pop() {
            let children: Vec<NodeId> = doc.children(id).collect();
            stack.extend(children.into_iter().rev());
            let is_test = doc
                .element_name(id)
                .is_some_and(|name| doc.atom_str(name.local) == "TEST");
            if !is_test {
                continue;
            }
            let get = |name: &str| attribute(&doc, id, name).unwrap_or_default();
            let uri = get("URI");
            let kind = match get("TYPE").as_str() {
                "valid" => Kind::Valid,
                "invalid" => Kind::Invalid,
                "not-wf" => Kind::NotWf,
                "error" => Kind::Error,
                other => panic!("{}: unknown TYPE '{other}'", get("ID")),
            };
            let test_path = base.join(&uri);
            tests.push(TestCase {
                id: get("ID"),
                collection: collection.clone(),
                uri: relative(&test_path, dir),
                path: test_path,
                kind,
                // The defaults are those of the suite's own DTD.
                entities: attribute(&doc, id, "ENTITIES").unwrap_or_else(|| "none".into()),
                version: get("VERSION"),
                edition: get("EDITION"),
                recommendation: attribute(&doc, id, "RECOMMENDATION")
                    .unwrap_or_else(|| "XML1.0".into()),
                namespaces: get("NAMESPACE") != "no",
                output: attribute(&doc, id, "OUTPUT").map(|o| base.join(o)),
                sections: get("SECTIONS"),
                description: text_content(&doc, id),
            });
        }
    }
    tests
}

/// What the parser made of one test document.
pub struct Outcome {
    pub accepted: bool,
    /// Why it was rejected.
    pub message: String,
    /// The canonical form of what was parsed, if it was accepted.
    pub canonical: Option<String>,
}

/// The options a test is run with: the default ones, except that the
/// catalogue says which documents are not namespace documents.
pub fn options_for(test: &TestCase, options: &ParseOptions) -> ParseOptions {
    ParseOptions {
        namespaces: test.namespaces && options.namespaces,
        ..*options
    }
}

pub fn run(test: &TestCase, options: &ParseOptions) -> Outcome {
    let bytes = match fs::read(&test.path) {
        Ok(bytes) => bytes,
        Err(e) => {
            return Outcome {
                accepted: false,
                message: format!("cannot read the file: {e}"),
                canonical: None,
            };
        }
    };
    let text = match decode(&bytes) {
        Ok(text) => text,
        Err(message) => {
            return Outcome {
                accepted: false,
                message: format!("decoding: {message}"),
                canonical: None,
            };
        }
    };
    let Parsed { document, error } =
        feather_xml::parse_document_with(&text, &options_for(test, options));
    match error {
        Some(error) => Outcome {
            accepted: false,
            message: error.to_string(),
            canonical: None,
        },
        None => Outcome {
            accepted: true,
            message: String::new(),
            canonical: Some(canonical_form(&document)),
        },
    }
}

/// Whether the outcome is the one the suite asks of a non-validating
/// parser.
pub fn passed(test: &TestCase, outcome: &Outcome) -> bool {
    match test.kind {
        Kind::Valid | Kind::Invalid => outcome.accepted,
        Kind::NotWf => !outcome.accepted,
        Kind::Error => true,
    }
}

/// The expected canonical form of a test, as far as a tree can give it:
/// the suite's "second canonical form" starts with a DOCTYPE declaration
/// listing the notations, which the tree does not keep.
pub fn expected_canonical(test: &TestCase) -> Option<String> {
    let bytes = fs::read(test.output.as_ref()?).ok()?;
    let text = decode(&bytes).ok()?;
    let text = text.strip_prefix('\u{FEFF}').unwrap_or(&text);
    let body = match text.strip_prefix("<!DOCTYPE") {
        Some(rest) => rest.split_once("]>").map_or(rest, |(_, body)| body),
        None => text,
    };
    Some(body.trim_start_matches(['\n', '\r']).to_string())
}

fn escape_canonical(text: &str, out: &mut String) {
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\t' => out.push_str("&#9;"),
            '\n' => out.push_str("&#10;"),
            '\r' => out.push_str("&#13;"),
            c => out.push(c),
        }
    }
}

fn qualified_element_name(doc: &Document, id: NodeId) -> String {
    let local = doc
        .element_name(id)
        .map_or("", |name| doc.atom_str(name.local));
    match doc.element_prefix(id) {
        Some(prefix) => format!("{prefix}:{local}"),
        None => local.to_string(),
    }
}

fn qualified_attribute_name(doc: &Document, attr: &feather_dom::Attribute) -> String {
    let local = doc.atom_str(attr.name);
    match doc.attr_prefix(attr) {
        Some(prefix) => format!("{prefix}:{local}"),
        None => local.to_string(),
    }
}

/// James Clark's "Canonical XML", the form the suite's expected outputs
/// are in: processing instructions and the root element, attributes in
/// order of their names, no comments, a fixed set of character escapes.
pub fn canonical_form(doc: &Document) -> String {
    enum Step {
        Visit(NodeId),
        Close(NodeId),
    }
    let mut out = String::new();
    let mut stack: Vec<Step> = doc.children(doc.root()).map(Step::Visit).collect();
    stack.reverse();
    while let Some(step) = stack.pop() {
        let id = match step {
            Step::Close(id) => {
                out.push_str("</");
                out.push_str(&qualified_element_name(doc, id));
                out.push('>');
                continue;
            }
            Step::Visit(id) => id,
        };
        match doc.kind(id) {
            NodeKind::Element => {
                out.push('<');
                out.push_str(&qualified_element_name(doc, id));
                let mut attributes: Vec<(String, &str)> = doc
                    .attributes(id)
                    .iter()
                    .map(|a| (qualified_attribute_name(doc, a), doc.attr_value(a)))
                    .collect();
                attributes.sort();
                for (name, value) in attributes {
                    out.push(' ');
                    out.push_str(&name);
                    out.push_str("=\"");
                    escape_canonical(value, &mut out);
                    out.push('"');
                }
                out.push('>');
                stack.push(Step::Close(id));
                let inner = doc.template_contents(id).unwrap_or(id);
                let children: Vec<NodeId> = doc.children(inner).collect();
                stack.extend(children.into_iter().rev().map(Step::Visit));
            }
            NodeKind::Text => escape_canonical(doc.text(id).unwrap_or(""), &mut out),
            NodeKind::ProcessingInstruction => {
                if let Some(pi) = doc.processing_instruction(id) {
                    out.push_str("<?");
                    out.push_str(&pi.target);
                    out.push(' ');
                    out.push_str(&pi.data);
                    out.push_str("?>");
                }
            }
            _ => {}
        }
    }
    out
}

/// The score of one collection.
#[derive(Clone, Default, Debug)]
pub struct Score {
    /// Tests that count, and how many of them have the required outcome.
    pub total: usize,
    pub passed: usize,
    pub valid: (usize, usize),
    pub invalid: (usize, usize),
    pub not_wf: (usize, usize),
    /// Tests left out, by reason.
    pub skipped: BTreeMap<Skip, usize>,
    /// Of the tests left out because they may need external entities: how
    /// many must be accepted, and how many of those were.
    pub external_accept: (usize, usize),
    /// ... and how many must be rejected, and how many were.
    pub external_reject: (usize, usize),
    /// Accepted tests that come with an expected canonical form, and how
    /// many produced exactly it.
    pub canonical: (usize, usize),
    /// `(id, uri, what happened)` of each test that counts and failed.
    pub failures: Vec<(String, String, String)>,
    /// The same for canonical forms that differ.
    pub canonical_failures: Vec<(String, String, String)>,
    /// `(id, error message, description)` of each document that was
    /// rejected as the suite requires: for checking by eye that the
    /// reason is the one the test is about.
    pub rejections: Vec<(String, String, String)>,
}

pub const COLLECTIONS: [&str; 6] = ["xmltest", "sun", "oasis", "ibm", "eduni", "japanese"];

/// Runs the whole suite. The result maps a collection to its score.
pub fn run_suite(dir: &Path, options: &ParseOptions) -> BTreeMap<String, Score> {
    let mut scores: BTreeMap<String, Score> = BTreeMap::new();
    for test in load_catalogue(dir) {
        let score = scores.entry(test.collection.clone()).or_default();
        let outcome = run(&test, options);
        if let Some(skip) = test.skip() {
            *score.skipped.entry(skip).or_default() += 1;
            if skip == Skip::ExternalEntities {
                match test.kind {
                    Kind::Valid | Kind::Invalid => {
                        score.external_accept.1 += 1;
                        score.external_accept.0 += usize::from(outcome.accepted);
                    }
                    Kind::NotWf => {
                        score.external_reject.1 += 1;
                        score.external_reject.0 += usize::from(!outcome.accepted);
                    }
                    Kind::Error => {}
                }
            }
            continue;
        }
        let ok = passed(&test, &outcome);
        score.total += 1;
        score.passed += usize::from(ok);
        let class = match test.kind {
            Kind::Valid => &mut score.valid,
            Kind::Invalid => &mut score.invalid,
            Kind::NotWf | Kind::Error => &mut score.not_wf,
        };
        class.1 += 1;
        class.0 += usize::from(ok);
        if ok && test.kind == Kind::NotWf {
            score.rejections.push((
                test.id.clone(),
                outcome.message.clone(),
                test.description.clone(),
            ));
        }
        if !ok {
            let what = if outcome.accepted {
                format!("accepted, must be rejected: {}", test.description)
            } else {
                format!("rejected ({}): {}", outcome.message, test.description)
            };
            score
                .failures
                .push((test.id.clone(), test.uri.clone(), what));
        }
        if let (Some(actual), Some(expected)) = (&outcome.canonical, expected_canonical(&test)) {
            score.canonical.1 += 1;
            if *actual == expected {
                score.canonical.0 += 1;
            } else {
                score.canonical_failures.push((
                    test.id.clone(),
                    test.uri.clone(),
                    format!("expected {expected:?}\n      actual {actual:?}"),
                ));
            }
        }
    }
    scores
}

// ===== comparing with the HTML parser's tree =====

fn namespace_word(doc: &Document, id: NodeId) -> String {
    match doc.known_namespace(id) {
        Some(Namespace::Html) => String::new(),
        Some(Namespace::Svg) => "svg ".into(),
        Some(Namespace::MathMl) => "math ".into(),
        None => format!("{{{}}} ", doc.namespace_uri(id).unwrap_or("")),
    }
}

/// One line per node, indented by depth: a tree in a form two parsers'
/// results can be compared in. Text nodes that are only white space are
/// left out. Attributes are listed by qualified name (`xml:lang`,
/// `xmlns`), because the HTML parser keeps such an attribute of an HTML
/// element under that name in no namespace, while an XML parser splits it.
pub fn comparable(doc: &Document) -> Vec<String> {
    let mut lines = Vec::new();
    let mut stack: Vec<(NodeId, usize)> = doc.children(doc.root()).map(|c| (c, 0)).collect();
    stack.reverse();
    while let Some((id, depth)) = stack.pop() {
        let indent = "  ".repeat(depth);
        match doc.kind(id) {
            NodeKind::Element => {
                let local = doc
                    .element_name(id)
                    .map_or("", |name| doc.atom_str(name.local));
                lines.push(format!("{indent}<{}{local}>", namespace_word(doc, id)));
                let mut attributes: Vec<String> = doc
                    .attributes(id)
                    .iter()
                    .map(|a| {
                        format!(
                            "{indent}  @{}={:?}",
                            qualified_attribute_name(doc, a),
                            doc.attr_value(a)
                        )
                    })
                    .collect();
                attributes.sort();
                lines.extend(attributes);
                let inner = doc.template_contents(id).unwrap_or(id);
                let children: Vec<NodeId> = doc.children(inner).collect();
                stack.extend(children.into_iter().rev().map(|c| (c, depth + 1)));
            }
            NodeKind::Text => {
                let text = doc.text(id).unwrap_or("");
                if !text
                    .trim_matches([' ', '\t', '\n', '\r', '\x0C'])
                    .is_empty()
                {
                    lines.push(format!("{indent}{text:?}"));
                }
            }
            NodeKind::Comment => {
                lines.push(format!("{indent}<!--{}-->", doc.comment(id).unwrap_or("")));
            }
            NodeKind::Doctype => {
                if let Some(d) = doc.doctype(id) {
                    lines.push(format!(
                        "{indent}<!DOCTYPE {} {:?} {:?}>",
                        d.name, d.public_id, d.system_id
                    ));
                }
            }
            NodeKind::ProcessingInstruction => {
                if let Some(pi) = doc.processing_instruction(id) {
                    lines.push(format!("{indent}<?{} {}?>", pi.target, pi.data));
                }
            }
            NodeKind::Document | NodeKind::DocumentFragment => {}
        }
    }
    lines
}

/// How this parser's tree for a page relates to the HTML parser's tree for
/// the same text.
pub enum Agreement {
    /// The same nodes.
    Same,
    /// Different; `cause` names why, `html` and `xml` are the first lines
    /// of [`comparable`] that differ.
    Different {
        cause: &'static str,
        html: String,
        xml: String,
    },
}

pub struct Comparison {
    pub agreement: Agreement,
    /// The HTML parser made a node of the XML declaration (a comment
    /// `?xml version="1.0"?`); that node was set aside before the trees
    /// were compared.
    pub xml_declaration_node: bool,
}

/// Compares the tree this parser built for `text` with the HTML parser's.
pub fn compare_with_html(text: &str, xml: &Document) -> Comparison {
    // A byte-order mark is not part of the text for either parser; the
    // HTML parser expects its caller to have removed it.
    let html = feather_html::parse_document(text.strip_prefix('\u{FEFF}').unwrap_or(text));
    let mut html_lines = comparable(&html);
    let xml_lines = comparable(xml);
    // `xml` is not an allowed processing-instruction target in HTML, so
    // the HTML tokenizer makes a comment of the declaration.
    let xml_declaration_node = html_lines
        .first()
        .is_some_and(|l| l.starts_with("<!--?xml ") || l.starts_with("<?xml "));
    if xml_declaration_node {
        html_lines.remove(0);
    }
    let first = html_lines
        .iter()
        .zip(&xml_lines)
        .position(|(a, b)| a != b)
        .or_else(|| {
            (html_lines.len() != xml_lines.len()).then(|| html_lines.len().min(xml_lines.len()))
        });
    let agreement = match first {
        None => Agreement::Same,
        Some(i) => {
            let line =
                |lines: &[String]| lines.get(i).map_or("(end)", |l| l.trim_start()).to_string();
            Agreement::Different {
                cause: classify(&html_lines, &xml_lines, i),
                html: line(&html_lines),
                xml: line(&xml_lines),
            }
        }
    };
    Comparison {
        agreement,
        xml_declaration_node,
    }
}

fn indent(line: &str) -> usize {
    line.len() - line.trim_start().len()
}

/// The element line that the node at line `i` is a child of.
fn parent(lines: &[String], i: usize) -> &str {
    let Some(line) = lines.get(i) else {
        return "";
    };
    let depth = indent(line);
    lines[..i]
        .iter()
        .rev()
        .find(|l| indent(l) < depth && l.trim_start().starts_with('<'))
        .map_or("", |l| l.trim_start())
}

/// Names the reason for the first difference between two trees, at line
/// `i` of their [`comparable`] forms.
fn classify(html: &[String], xml: &[String], i: usize) -> &'static str {
    let (h_full, x_full) = (
        html.get(i).map_or("", String::as_str),
        xml.get(i).map_or("", String::as_str),
    );
    let (h, x) = (h_full.trim_start(), x_full.trim_start());
    let is_text = |l: &str| l.starts_with('"');
    let is_element = |l: &str| l.starts_with('<') && !l.starts_with("<!") && !l.starts_with("<?");
    let raw_text_parent = matches!(
        parent(xml, i),
        "<style>" | "<script>" | "<title>" | "<textarea>" | "<iframe>" | "<noframes>" | "<xmp>"
    ) || matches!(parent(html, i), "<style>" | "<script>");

    if h.starts_with('@') && x.starts_with('@') {
        let spaced = h
            .replace("\\n", " ")
            .replace("\\t", " ")
            .replace("\\r", " ");
        return if spaced == x {
            "attribute value normalisation: a line break or tab in an attribute value is a space in XML"
        } else {
            "an attribute value differs otherwise"
        };
    }
    if is_text(h) && h.contains("<![CDATA[") {
        return "CDATA section in <style> or <script>: its markers are part of the text in HTML";
    }
    if h.starts_with("<!--[CDATA[") {
        return "CDATA section in ordinary content: a comment in HTML";
    }
    if is_text(h) && is_text(x) {
        if raw_text_parent {
            return if h.contains("<!--") {
                "comment in <style> or <script>: a comment node in XML, part of the text in HTML"
            } else if h.contains('&') {
                "character or entity reference in <style> or <script>: decoded in XML, literal in HTML"
            } else {
                "text of <style> or <script> differs otherwise"
            };
        }
        let (h_text, x_text) = (h.trim_matches('"'), x.trim_matches('"'));
        if x_text.strip_prefix("\\n") == Some(h_text) {
            return "newline right after <pre> or <textarea>: dropped by HTML, kept by XML";
        }
        if h_text
            .strip_prefix(x_text)
            .is_some_and(|rest| rest.replace("\\n", "").trim().is_empty())
        {
            return "white space after </body>: HTML appends it to the body's last text, XML leaves it outside body";
        }
        // `{:?}` writes a C1 control character as `\u{80}`.
        if (0x80..=0x9f).any(|c| x.contains(&format!("\\u{{{c:x}}}"))) {
            return "reference to a C1 control character (&#x80;): HTML maps it through windows-1252, XML takes the number as written";
        }
        return "text differs otherwise";
    }
    if h == "<tbody>" && x == "<tr>" {
        return "implied <tbody>: HTML wraps table rows in one, XML does not";
    }
    if h == "<colgroup>" && x == "<col>" {
        return "implied <colgroup>: HTML wraps <col> in one, XML does not";
    }
    if h == "<head>" && x != "<head>" {
        return "no <head> in the source: HTML supplies one, XML has only what is written";
    }
    if h == "<body>" && is_text(x) {
        return "text before <body> (in <head>): HTML opens <body> for it, XML leaves it where it is written";
    }
    if h.contains(':')
        && is_element(h)
        && (x.starts_with("<svg ") || x.starts_with("<math ") || x.starts_with("<{"))
    {
        return "prefixed element (<svg:svg>): in the prefix's namespace in XML, an HTML element named 'svg:svg' in HTML";
    }
    if h.starts_with("<!DOCTYPE") && x.starts_with("<!DOCTYPE") {
        return "DOCTYPE: HTML lower-cases the name";
    }
    if is_text(h) && is_element(x) {
        return if matches!(
            x,
            "<table>"
                | "<tbody>"
                | "<tr>"
                | "<td>"
                | "<th>"
                | "<colgroup>"
                | "<col>"
                | "<caption>"
                | "<thead>"
                | "<tfoot>"
        ) {
            "text directly inside a table: HTML moves it in front of the table, XML leaves it there"
        } else {
            "markup inside <iframe>, <noframes> or <title>: elements in XML, text in HTML"
        };
    }
    if h == x && indent(h_full) > indent(x_full) {
        return "empty-element tag on a non-void element (<div/>): closed in XML, left open in HTML";
    }
    if h == x && indent(h_full) < indent(x_full) {
        return "nesting HTML does not allow (a block in <p>, a table part outside a table): HTML closes or moves the element, XML nests as written";
    }
    "other"
}

// ===== the `.xht` pages of the CSS 2 reference tests =====

/// What became of every `.xht` page.
#[derive(Default)]
pub struct PageScore {
    pub total: usize,
    /// Pages that parse without error.
    pub parsed: usize,
    /// `(page, why)` of each page that does not.
    pub errors: Vec<(String, String)>,
    /// Of the pages that parse: those for which the HTML parser builds the
    /// same tree from the same text.
    pub same: usize,
    /// Pages whose XML declaration the HTML parser made a node of.
    pub declaration_nodes: usize,
    /// The other pages by the cause of the first difference: how many, and
    /// a few of them with the two lines that differ.
    pub causes: BTreeMap<&'static str, (usize, Vec<String>)>,
}

/// Parses every `.xht` file under `dir` and compares each tree with the
/// HTML parser's. `examples` is how many pages to keep per cause.
pub fn run_pages(dir: &Path, options: &ParseOptions, examples: usize) -> PageScore {
    let mut score = PageScore::default();
    for path in files_under(dir, "xht") {
        score.total += 1;
        let name = relative(&path, dir);
        let text = match fs::read(&path)
            .map_err(|e| e.to_string())
            .and_then(|bytes| decode(&bytes))
        {
            Ok(text) => text,
            Err(e) => {
                score.errors.push((name, format!("decoding: {e}")));
                continue;
            }
        };
        let result = feather_xml::parse_document_with(&text, options);
        if let Some(error) = result.error {
            score.errors.push((name, error.to_string()));
            continue;
        }
        score.parsed += 1;
        let comparison = compare_with_html(&text, &result.document);
        score.declaration_nodes += usize::from(comparison.xml_declaration_node);
        match comparison.agreement {
            Agreement::Same => score.same += 1,
            Agreement::Different { cause, html, xml } => {
                let entry = score.causes.entry(cause).or_default();
                entry.0 += 1;
                if entry.1.len() < examples {
                    entry
                        .1
                        .push(format!("{name}\n      html: {html}\n      xml:  {xml}"));
                }
            }
        }
    }
    score
}
