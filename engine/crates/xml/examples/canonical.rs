//! Prints the canonical form (James Clark's "Canonical XML", the format of
//! the W3C suite's expected outputs) of XML documents, for comparing this
//! parser's result with another parser's.
//!
//! ```text
//! cargo run -p feather-xml --example canonical --release --target-dir target/xml -- [--expanded] <file or directory>...
//! ```
//!
//! A directory stands for every `.xht` and `.xml` file under it. For each
//! document the output is a line `== <path>` and then either the canonical
//! form or `ERROR <line>:<column>: <message>`.
//!
//! With `--expanded`, names are written as `{namespace}local` and
//! namespace declarations are left out: the form shows what the prefixes
//! were resolved to, whatever they were.

#[path = "../tests/support/mod.rs"]
mod support;

use std::io::Write;
use std::path::Path;

use feather_dom::{AttrNamespace, Document, NodeId, NodeKind};

fn expanded_name(namespace: Option<&str>, local: &str) -> String {
    match namespace {
        Some(uri) => format!("{{{uri}}}{local}"),
        None => local.to_string(),
    }
}

fn escape(text: &str, out: &mut String) {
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

/// The canonical form with expanded names.
fn expanded_form(doc: &Document) -> String {
    enum Step {
        Visit(NodeId),
        Close(NodeId),
    }
    let name_of = |id: NodeId| {
        let local = doc
            .element_name(id)
            .map_or("", |name| doc.atom_str(name.local));
        expanded_name(doc.namespace_uri(id), local)
    };
    let mut out = String::new();
    let mut stack: Vec<Step> = doc.children(doc.root()).map(Step::Visit).collect();
    stack.reverse();
    while let Some(step) = stack.pop() {
        let id = match step {
            Step::Close(id) => {
                out.push_str(&format!("</{}>", name_of(id)));
                continue;
            }
            Step::Visit(id) => id,
        };
        match doc.kind(id) {
            NodeKind::Element => {
                out.push('<');
                out.push_str(&name_of(id));
                let mut attributes: Vec<(String, &str)> = doc
                    .attributes(id)
                    .iter()
                    .filter(|a| a.ns != AttrNamespace::Xmlns)
                    .map(|a| {
                        let name = expanded_name(doc.attr_namespace_uri(a), doc.atom_str(a.name));
                        (name, doc.attr_value(a))
                    })
                    .collect();
                attributes.sort();
                for (name, value) in attributes {
                    out.push_str(&format!(" {name}=\""));
                    escape(value, &mut out);
                    out.push('"');
                }
                out.push('>');
                stack.push(Step::Close(id));
                let inner = doc.template_contents(id).unwrap_or(id);
                let children: Vec<NodeId> = doc.children(inner).collect();
                stack.extend(children.into_iter().rev().map(Step::Visit));
            }
            NodeKind::Text => escape(doc.text(id).unwrap_or(""), &mut out),
            NodeKind::ProcessingInstruction => {
                if let Some(pi) = doc.processing_instruction(id) {
                    out.push_str(&format!("<?{} {}?>", pi.target, pi.data));
                }
            }
            _ => {}
        }
    }
    out
}

fn main() {
    let stdout = std::io::stdout();
    let mut out = std::io::BufWriter::new(stdout.lock());
    let expanded = std::env::args().any(|a| a == "--expanded");
    for arg in std::env::args().skip(1).filter(|a| a != "--expanded") {
        let root = Path::new(&arg);
        let mut files = Vec::new();
        if root.is_dir() {
            files.extend(support::files_under(root, "xht"));
            files.extend(support::files_under(root, "xml"));
            files.sort();
        } else {
            files.push(root.to_path_buf());
        }
        for path in files {
            let name = support::relative(&path, root);
            let result = std::fs::read(&path)
                .map_err(|e| e.to_string())
                .and_then(|bytes| support::decode(&bytes))
                .and_then(|text| feather_xml::parse_document(&text).map_err(|e| e.to_string()));
            let body = match result {
                Ok(document) if expanded => expanded_form(&document),
                Ok(document) => support::canonical_form(&document),
                Err(error) => format!("ERROR {error}"),
            };
            if writeln!(out, "== {name}\n{body}").is_err() {
                return;
            }
        }
    }
}
