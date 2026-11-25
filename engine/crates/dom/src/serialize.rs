//! Turning a tree back into text: the html5lib tree-construction test
//! format, and HTML (the standard's fragment serialization algorithm).
//!
//! Both walk the tree with an explicit stack, so a deeply nested tree cannot
//! overflow the call stack.

use std::cmp::Ordering;

use crate::{AttrNamespace, Attribute, Document, Namespace, NodeData, NodeId, atom};

/// One line of the test format: `| `, two spaces per level, then the text.
fn start_line(out: &mut String, depth: usize) {
    if !out.is_empty() {
        out.push('\n');
    }
    out.push_str("| ");
    for _ in 0..depth {
        out.push_str("  ");
    }
}

fn utf16_cmp(a: &str, b: &str) -> Ordering {
    a.encode_utf16().cmp(b.encode_utf16())
}

impl Document {
    /// The *attribute name string* of the test format: the local name, with
    /// `xlink `, `xml ` or `xmlns ` in front for a namespaced attribute.
    fn test_attr_name(&self, attr: &Attribute) -> String {
        let designator = match attr.ns {
            AttrNamespace::None => "",
            AttrNamespace::XLink => "xlink ",
            AttrNamespace::Xml => "xml ",
            AttrNamespace::Xmlns => "xmlns ",
            // The format has no word for other namespaces: `{uri} name`.
            AttrNamespace::Other => {
                let uri = self.attr_namespace_uri(attr).unwrap_or("");
                return format!("{{{uri}}} {}", self.atom_str(attr.name));
            }
        };
        format!("{designator}{}", self.atom_str(attr.name))
    }

    /// The tag name the HTML serialization uses: the local name for an
    /// element in the HTML, MathML or SVG namespace, otherwise the
    /// qualified name.
    fn write_tag_name(&self, id: NodeId, local: crate::Atom, out: &mut String) {
        if self.known_namespace(id).is_none()
            && let Some(prefix) = self.element_prefix(id)
        {
            out.push_str(prefix);
            out.push(':');
        }
        out.push_str(self.atom_str(local));
    }

    /// Dumps the children of `root` in the format of the html5lib
    /// tree-construction tests (`| <html>`, `|   <head>`, ...), without a
    /// trailing newline.
    pub fn to_test_format(&self, root: NodeId) -> String {
        let mut out = String::new();
        // Each entry is "the next node to write at this depth".
        let mut stack: Vec<(Option<NodeId>, usize)> = vec![(self.first_child(root), 0)];
        while let Some((next, depth)) = stack.pop() {
            let Some(id) = next else {
                continue;
            };
            stack.push((self.next_sibling(id), depth));
            start_line(&mut out, depth);
            match self.node(id).data {
                NodeData::Element { ns, name, .. } => {
                    out.push('<');
                    match self.known_namespace(id) {
                        Some(_) => out.push_str(match ns {
                            Namespace::Html => "",
                            Namespace::MathMl => "math ",
                            Namespace::Svg => "svg ",
                        }),
                        // The format has no word for other namespaces:
                        // `<{uri} name>`, `<{} name>` for no namespace.
                        None => {
                            out.push('{');
                            out.push_str(self.namespace_uri(id).unwrap_or(""));
                            out.push_str("} ");
                        }
                    }
                    out.push_str(self.atom_str(name));
                    out.push('>');
                    let mut attrs: Vec<(String, &str)> = self
                        .attributes(id)
                        .iter()
                        .map(|a| (self.test_attr_name(a), self.attr_value(a)))
                        .collect();
                    attrs.sort_by(|a, b| utf16_cmp(&a.0, &b.0));
                    for (name, value) in attrs {
                        start_line(&mut out, depth + 1);
                        out.push_str(&name);
                        out.push_str("=\"");
                        out.push_str(value);
                        out.push('"');
                    }
                    stack.push((self.first_child(id), depth + 1));
                    if let Some(contents) = self.template_contents(id) {
                        start_line(&mut out, depth + 1);
                        out.push_str("content");
                        stack.push((self.first_child(contents), depth + 2));
                    }
                }
                NodeData::Text { .. } | NodeData::TextOwned(_) => {
                    out.push('"');
                    out.push_str(self.text(id).unwrap_or(""));
                    out.push('"');
                }
                NodeData::Comment { .. } => {
                    out.push_str("<!-- ");
                    out.push_str(self.comment(id).unwrap_or(""));
                    out.push_str(" -->");
                }
                NodeData::Doctype(_) => {
                    out.push_str("<!DOCTYPE ");
                    if let Some(doctype) = self.doctype(id) {
                        out.push_str(&doctype.name);
                        if !doctype.public_id.is_empty() || !doctype.system_id.is_empty() {
                            out.push_str(" \"");
                            out.push_str(&doctype.public_id);
                            out.push_str("\" \"");
                            out.push_str(&doctype.system_id);
                            out.push('"');
                        }
                    }
                    out.push('>');
                }
                NodeData::ProcessingInstruction(_) => {
                    out.push_str("<?");
                    if let Some(pi) = self.processing_instruction(id) {
                        out.push_str(&pi.target);
                        out.push(' ');
                        out.push_str(&pi.data);
                    }
                    out.push_str("?>");
                }
                NodeData::Document => out.push_str("#document"),
                NodeData::DocumentFragment => out.push_str("#document-fragment"),
                NodeData::Free => out.push_str("#destroyed"),
            }
        }
        out
    }

    /// True for the elements whose serialization has no end tag.
    fn serializes_as_void(&self, id: NodeId) -> bool {
        match self.node(id).data {
            NodeData::Element {
                ns: Namespace::Html,
                name,
                ..
            } => matches!(
                name,
                atom::AREA
                    | atom::BASE
                    | atom::BR
                    | atom::COL
                    | atom::EMBED
                    | atom::HR
                    | atom::IMG
                    | atom::INPUT
                    | atom::LINK
                    | atom::META
                    | atom::SOURCE
                    | atom::TRACK
                    | atom::WBR
                    | atom::BASEFONT
                    | atom::BGSOUND
                    | atom::FRAME
                    | atom::KEYGEN
                    | atom::PARAM
            ),
            _ => false,
        }
    }

    /// True if text children of `id` are written without escaping.
    fn has_literal_text(&self, id: NodeId) -> bool {
        match self.node(id).data {
            NodeData::Element {
                ns: Namespace::Html,
                name,
                ..
            } => matches!(
                name,
                atom::STYLE
                    | atom::SCRIPT
                    | atom::XMP
                    | atom::IFRAME
                    | atom::NOEMBED
                    | atom::NOFRAMES
                    | atom::PLAINTEXT
            ),
            _ => false,
        }
    }

    fn write_attr_name(&self, attr: &Attribute, out: &mut String) {
        let local = self.atom_str(attr.name);
        match attr.ns {
            AttrNamespace::None => {}
            AttrNamespace::Xml => out.push_str("xml:"),
            AttrNamespace::Xmlns => {
                if attr.name == atom::XMLNS {
                    out.push_str("xmlns");
                    return;
                }
                out.push_str("xmlns:");
            }
            AttrNamespace::XLink => out.push_str("xlink:"),
            // "Otherwise, the attribute's serialized name is its qualified
            // name."
            AttrNamespace::Other => {
                if let Some(prefix) = self.attr_prefix(attr) {
                    out.push_str(prefix);
                    out.push(':');
                }
            }
        }
        out.push_str(local);
    }

    /// Serializes the children of `node` as HTML: what `innerHTML` returns
    /// (with scripting disabled). For a `template` element these are the
    /// children of its template contents.
    pub fn inner_html(&self, node: NodeId) -> String {
        let mut out = String::new();
        if !self.serializes_as_void(node) {
            let inner = self.template_contents(node).unwrap_or(node);
            self.write_html(self.first_child(inner), false, &mut out);
        }
        out
    }

    /// Serializes `node` itself and everything below it as HTML.
    pub fn outer_html(&self, node: NodeId) -> String {
        let mut out = String::new();
        match self.node(node).data {
            NodeData::Document | NodeData::DocumentFragment => {
                self.write_html(self.first_child(node), false, &mut out);
            }
            _ => self.write_html(Some(node), true, &mut out),
        }
        out
    }

    /// Writes `first` and (unless `only_first`) its following siblings.
    fn write_html(&self, first: Option<NodeId>, only_first: bool, out: &mut String) {
        enum Step {
            Visit(Option<NodeId>),
            Close(NodeId),
        }
        let mut stack = vec![Step::Visit(first)];
        let mut top_level = true;
        while let Some(step) = stack.pop() {
            let id = match step {
                Step::Close(id) => {
                    if let NodeData::Element { name, .. } = self.node(id).data {
                        out.push_str("</");
                        self.write_tag_name(id, name, out);
                        out.push('>');
                    }
                    continue;
                }
                Step::Visit(None) => continue,
                Step::Visit(Some(id)) => id,
            };
            if !(top_level && only_first) {
                stack.push(Step::Visit(self.next_sibling(id)));
            }
            top_level = false;
            match self.node(id).data {
                NodeData::Element { name, .. } => {
                    out.push('<');
                    self.write_tag_name(id, name, out);
                    for attr in self.attributes(id) {
                        out.push(' ');
                        self.write_attr_name(attr, out);
                        out.push_str("=\"");
                        escape(self.attr_value(attr), true, out);
                        out.push('"');
                    }
                    out.push('>');
                    if self.serializes_as_void(id) {
                        continue;
                    }
                    stack.push(Step::Close(id));
                    let inner = self.template_contents(id).unwrap_or(id);
                    stack.push(Step::Visit(self.first_child(inner)));
                }
                NodeData::Text { .. } | NodeData::TextOwned(_) => {
                    let data = self.text(id).unwrap_or("");
                    let literal = self.parent(id).is_some_and(|p| self.has_literal_text(p));
                    if literal {
                        out.push_str(data);
                    } else {
                        escape(data, false, out);
                    }
                }
                NodeData::Comment { .. } => {
                    out.push_str("<!--");
                    out.push_str(self.comment(id).unwrap_or(""));
                    out.push_str("-->");
                }
                NodeData::ProcessingInstruction(_) => {
                    if let Some(pi) = self.processing_instruction(id) {
                        out.push_str("<?");
                        out.push_str(&pi.target);
                        out.push(' ');
                        out.push_str(&pi.data);
                        out.push_str("?>");
                    }
                }
                NodeData::Doctype(_) => {
                    out.push_str("<!DOCTYPE ");
                    if let Some(doctype) = self.doctype(id) {
                        out.push_str(&doctype.name);
                    }
                    out.push('>');
                }
                NodeData::Document | NodeData::DocumentFragment | NodeData::Free => {}
            }
        }
    }
}

/// Escapes a string as the standard's "escaping a string" steps require.
fn escape(s: &str, attribute_mode: bool, out: &mut String) {
    let mut rest = s;
    while let Some(i) =
        rest.find(|c: char| matches!(c, '&' | '\u{a0}' | '<' | '>') || (attribute_mode && c == '"'))
    {
        out.push_str(&rest[..i]);
        let mut chars = rest[i..].chars();
        match chars.next() {
            Some('&') => out.push_str("&amp;"),
            Some('\u{a0}') => out.push_str("&nbsp;"),
            Some('<') => out.push_str("&lt;"),
            Some('>') => out.push_str("&gt;"),
            Some('"') => out.push_str("&quot;"),
            _ => {}
        }
        rest = chars.as_str();
    }
    out.push_str(rest);
}

#[cfg(test)]
mod tests {
    use crate::{AttrNamespace, AttrPrefix, Document, Namespace, atom};

    fn sample() -> Document {
        let mut doc = Document::new();
        let root = doc.root();
        let dt = doc.create_doctype("html", "", "");
        doc.append_child(root, dt);
        let html = doc.create_element(Namespace::Html, atom::HTML);
        doc.append_child(root, html);
        let body = doc.create_element(Namespace::Html, atom::BODY);
        doc.append_child(html, body);
        let p = doc.create_element(Namespace::Html, atom::P);
        doc.push_attribute(
            p,
            AttrNamespace::None,
            AttrPrefix::None,
            atom::TITLE,
            "a\"b",
        );
        doc.push_attribute(p, AttrNamespace::None, AttrPrefix::None, atom::CLASS, "c");
        doc.append_child(body, p);
        doc.insert_text(p, None, "1 < 2 & 3\u{a0}");
        let br = doc.create_element(Namespace::Html, atom::BR);
        doc.append_child(p, br);
        let c = doc.create_comment(" note ");
        doc.append_child(p, c);
        let svg = doc.create_element(Namespace::Svg, atom::SVG);
        doc.push_attribute(
            svg,
            AttrNamespace::XLink,
            AttrPrefix::XLink,
            atom::HREF,
            "#x",
        );
        doc.push_attribute(
            svg,
            AttrNamespace::Xmlns,
            AttrPrefix::None,
            atom::XMLNS,
            "u",
        );
        doc.append_child(body, svg);
        let script = doc.create_element(Namespace::Html, atom::SCRIPT);
        doc.insert_text(script, None, "a < b");
        doc.append_child(body, script);
        let tpl = doc.create_element(Namespace::Html, atom::TEMPLATE);
        let contents = doc.create_fragment();
        doc.set_template_contents(tpl, contents);
        let i = doc.create_element(Namespace::Html, atom::I);
        doc.append_child(contents, i);
        doc.append_child(body, tpl);
        let pi = doc.create_processing_instruction("go", "now");
        doc.append_child(body, pi);
        doc
    }

    #[test]
    fn test_format() {
        let doc = sample();
        let expected = "\
| <!DOCTYPE html>
| <html>
|   <body>
|     <p>
|       class=\"c\"
|       title=\"a\"b\"
|       \"1 < 2 & 3\u{a0}\"
|       <br>
|       <!--  note  -->
|     <svg svg>
|       xlink href=\"#x\"
|       xmlns xmlns=\"u\"
|     <script>
|       \"a < b\"
|     <template>
|       content
|         <i>
|     <?go now?>";
        assert_eq!(doc.to_test_format(doc.root()), expected);
    }

    #[test]
    fn html() {
        let doc = sample();
        let expected = "<!DOCTYPE html><html><body>\
<p title=\"a&quot;b\" class=\"c\">1 &lt; 2 &amp; 3&nbsp;<br><!-- note --></p>\
<svg xlink:href=\"#x\" xmlns=\"u\"></svg><script>a < b</script>\
<template><i></i></template><?go now?></body></html>";
        assert_eq!(doc.outer_html(doc.root()), expected);
        let body = doc
            .first_child(doc.last_child(doc.root()).unwrap())
            .unwrap();
        let p = doc.first_child(body).unwrap();
        assert_eq!(doc.inner_html(p), "1 &lt; 2 &amp; 3&nbsp;<br><!-- note -->");
        assert_eq!(
            doc.outer_html(p),
            "<p title=\"a&quot;b\" class=\"c\">1 &lt; 2 &amp; 3&nbsp;<br><!-- note --></p>"
        );
        let br = doc.children(p).nth(1).unwrap();
        assert_eq!(doc.inner_html(br), "");
        assert_eq!(doc.outer_html(br), "<br>");
    }

    #[test]
    fn deep_tree_does_not_overflow() {
        fn nested(depth: usize) -> Document {
            let mut doc = Document::new();
            let mut parent = doc.root();
            for _ in 0..depth {
                let div = doc.create_element(Namespace::Html, atom::DIV);
                doc.append_child(parent, div);
                parent = div;
            }
            doc
        }
        let doc = nested(200_000);
        assert_eq!(doc.outer_html(doc.root()).len(), 200_000 * 11);
        // The test format indents two spaces per level, so its size grows
        // with the square of the depth; a shallower tree is deep enough to
        // show that the walk is not recursive.
        let doc = nested(3_000);
        assert_eq!(doc.to_test_format(doc.root()).lines().count(), 3_000);
    }
}
