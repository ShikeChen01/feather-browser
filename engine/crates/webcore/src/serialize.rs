//! HTML fragment serialization (WHATWG HTML §13.3 "Serializing HTML
//! fragments"): the algorithms behind `innerHTML` and `outerHTML`.
//!
//! Fully iterative (an explicit heap work stack, never native recursion over
//! DOM depth), output-capped, and allocation-checked (`try_reserve`), so a
//! hostile tree cannot overflow the native stack or exhaust memory.
//!
//! `feather-dom` has `inner_html` / `outer_html` too; this version adds what
//! a script-facing getter needs: a size cap and `Result` instead of an
//! unbounded `String`, the "scripting enabled" switch for `<noscript>`, and
//! detection of a template-contents cycle. With default options the output
//! is the same.

use std::fmt;

use feather_dom::{
    AttrNamespace, Attribute, Document, Namespace, NodeId, NodeKind, ShadowRootMode,
    SlotAssignmentMode,
};

/// Default cap on serialized output: 32 MiB.
pub const DEFAULT_MAX_OUTPUT_BYTES: usize = 32 * 1024 * 1024;

/// Errors returned by the serializers.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum SerializeError {
    /// The output would exceed [`SerializeOptions::max_output_bytes`].
    OutputTooLarge,
    /// An allocation failed.
    OutOfMemory,
    /// The tree visited more nodes than the document holds (a cycle created
    /// through misuse of the tree-mutation API, e.g. a template whose
    /// contents contain the template itself).
    MalformedTree,
}

impl fmt::Display for SerializeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SerializeError::OutputTooLarge => f.write_str("serialized output exceeds the size cap"),
            SerializeError::OutOfMemory => f.write_str("out of memory while serializing"),
            SerializeError::MalformedTree => f.write_str("document tree contains a cycle"),
        }
    }
}

impl std::error::Error for SerializeError {}

/// Knobs for [`serialize_children_with`] / [`serialize_node_with`].
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct SerializeOptions {
    /// Maximum output size in bytes.
    pub max_output_bytes: usize,
    /// Whether scripting is enabled for the node (HTML §13.3: text inside
    /// `<noscript>` is emitted raw only when scripting is enabled).
    pub scripting_enabled: bool,
    /// Escape `<` and `>` in attribute values, as the HTML standard has
    /// required since 2025 (Chrome 138+, Firefox 140+, and
    /// `feather-dom`'s own serializer). On by default; `false` gives the
    /// older `&`, U+00A0, `"`-only attribute escaping.
    pub escape_lt_gt_in_attributes: bool,
}

impl Default for SerializeOptions {
    fn default() -> Self {
        Self {
            max_output_bytes: DEFAULT_MAX_OUTPUT_BYTES,
            scripting_enabled: true,
            escape_lt_gt_in_attributes: true,
        }
    }
}

/// `innerHTML` getter: serializes the children of `node` (for a
/// `<template>`, the children of its template contents).
pub fn serialize_children(doc: &Document, node: NodeId) -> Result<String, SerializeError> {
    serialize_children_with(doc, node, SerializeOptions::default())
}

/// `outerHTML` getter: serializes `node` itself as if it were the only child
/// of a fictional parent. Document and fragment nodes serialize their
/// children.
pub fn serialize_node(doc: &Document, node: NodeId) -> Result<String, SerializeError> {
    serialize_node_with(doc, node, SerializeOptions::default())
}

/// [`serialize_children`] with explicit options.
pub fn serialize_children_with(
    doc: &Document,
    node: NodeId,
    options: SerializeOptions,
) -> Result<String, SerializeError> {
    serialize_children_with_shadow_options(doc, node, options, false, &[])
}

/// HTML `Element.prototype.getHTML({ serializableShadowRoots })` /
/// `ShadowRoot.prototype.getHTML({ serializableShadowRoots })`:
/// serializes the children of `node`, emitting declarative
/// `<template shadowrootmode="open|closed" ...>...</template>` elements for
/// any shadow host whose shadow root has `serializable == true` when
/// `serializable_shadow_roots` is `true`.
pub fn serialize_children_with_shadow(
    doc: &Document,
    node: NodeId,
    serializable_shadow_roots: bool,
) -> Result<String, SerializeError> {
    serialize_children_with_shadow_options(
        doc,
        node,
        SerializeOptions::default(),
        serializable_shadow_roots,
        &[],
    )
}

/// Full `getHTML({ serializableShadowRoots, shadowRoots })` serializer with
/// explicit [`SerializeOptions`] and an explicit list of shadow roots to
/// include even if their `serializable` flag is `false`.
pub fn serialize_children_with_shadow_options(
    doc: &Document,
    node: NodeId,
    options: SerializeOptions,
    serializable_shadow_roots: bool,
    explicit_shadow_roots: &[NodeId],
) -> Result<String, SerializeError> {
    let mut out = Output::new(options.max_output_bytes);
    if serializes_as_void(doc, node) {
        return Ok(out.buf);
    }
    let shadow = ShadowSerializeConfig {
        serializable_shadow_roots,
        explicit_shadow_roots,
    };
    let container = doc.template_contents(node).unwrap_or(node);
    let raw = is_raw_text_parent(doc, node, options.scripting_enabled);
    let mut initial = Vec::new();
    push_work(
        &mut initial,
        Work::Siblings {
            next: doc.first_child(container),
            raw,
        },
    )?;
    if let Some(sr) = doc.shadow_root(node)
        && shadow.should_serialize(doc, sr)
    {
        push_work(&mut initial, Work::ShadowTemplate(sr))?;
    }
    run_stack(doc, initial, options, shadow, &mut out)?;
    Ok(out.buf)
}

/// Serializes `shadow_root` itself as a declarative shadow DOM
/// `<template shadowrootmode="open|closed" ...>...</template>` element.
/// Nested serializable shadow roots inside `shadow_root` are included when
/// `serializable_shadow_roots` is `true`. Returns an empty string if
/// `shadow_root` is not a shadow root.
pub fn serialize_shadow_root(
    doc: &Document,
    shadow_root: NodeId,
    serializable_shadow_roots: bool,
) -> Result<String, SerializeError> {
    if !doc.is_shadow_root(shadow_root) {
        return Ok(String::new());
    }
    let options = SerializeOptions::default();
    let shadow = ShadowSerializeConfig {
        serializable_shadow_roots,
        explicit_shadow_roots: &[],
    };
    let mut out = Output::new(options.max_output_bytes);
    let mut initial = Vec::new();
    push_work(&mut initial, Work::ShadowTemplate(shadow_root))?;
    run_stack(doc, initial, options, shadow, &mut out)?;
    Ok(out.buf)
}

/// [`serialize_node`] with explicit options.
pub fn serialize_node_with(
    doc: &Document,
    node: NodeId,
    options: SerializeOptions,
) -> Result<String, SerializeError> {
    match doc.kind(node) {
        NodeKind::Document | NodeKind::DocumentFragment => {
            serialize_children_with(doc, node, options)
        }
        _ => {
            let mut out = Output::new(options.max_output_bytes);
            let mut initial = Vec::new();
            push_work(&mut initial, Work::Single { node, raw: false })?;
            run_stack(doc, initial, options, ShadowSerializeConfig::NONE, &mut out)?;
            Ok(out.buf)
        }
    }
}

/// True for HTML elements whose serialization has no children or end tag
/// (the void elements plus the legacy `basefont`, `bgsound`, `frame`,
/// `keygen`, `param`).
pub fn serializes_as_void(doc: &Document, node: NodeId) -> bool {
    if doc.known_namespace(node) != Some(Namespace::Html) {
        return false;
    }
    let Some(name) = doc.element_name(node) else {
        return false;
    };
    matches!(
        doc.atom_str(name.local),
        "area"
            | "base"
            | "basefont"
            | "bgsound"
            | "br"
            | "col"
            | "embed"
            | "frame"
            | "hr"
            | "img"
            | "input"
            | "keygen"
            | "link"
            | "meta"
            | "param"
            | "source"
            | "track"
            | "wbr"
    )
}

/// True if text children of `node` are serialized without escaping.
fn is_raw_text_parent(doc: &Document, node: NodeId, scripting_enabled: bool) -> bool {
    if doc.known_namespace(node) != Some(Namespace::Html) {
        return false;
    }
    let Some(name) = doc.element_name(node) else {
        return false;
    };
    match doc.atom_str(name.local) {
        "style" | "script" | "xmp" | "iframe" | "noembed" | "noframes" | "plaintext" => true,
        "noscript" => scripting_enabled,
        _ => false,
    }
}

#[derive(Clone, Copy)]
struct ShadowSerializeConfig<'a> {
    serializable_shadow_roots: bool,
    explicit_shadow_roots: &'a [NodeId],
}

impl ShadowSerializeConfig<'_> {
    const NONE: ShadowSerializeConfig<'static> = ShadowSerializeConfig {
        serializable_shadow_roots: false,
        explicit_shadow_roots: &[],
    };

    fn is_active(self) -> bool {
        self.serializable_shadow_roots || !self.explicit_shadow_roots.is_empty()
    }

    fn should_serialize(self, doc: &Document, sr: NodeId) -> bool {
        if !self.is_active() {
            return false;
        }
        let Some(data) = doc.shadow_root_data(sr) else {
            return false;
        };
        (self.serializable_shadow_roots && data.serializable)
            || self.explicit_shadow_roots.contains(&sr)
    }
}

enum Work {
    /// Serialize `next` and every following sibling.
    Siblings { next: Option<NodeId>, raw: bool },
    /// Serialize exactly one node (the `outerHTML` root).
    Single { node: NodeId, raw: bool },
    /// Emit the end tag of an element.
    EndTag(NodeId),
    /// Emit a declarative shadow root `<template shadowrootmode="...">...</template>`.
    ShadowTemplate(NodeId),
    /// Emit a static literal closing tag (e.g. `</template>`).
    Literal(&'static str),
}

struct Output {
    buf: String,
    max: usize,
}

impl Output {
    fn new(max: usize) -> Self {
        Self {
            buf: String::new(),
            max,
        }
    }

    fn push_str(&mut self, s: &str) -> Result<(), SerializeError> {
        let new_len = self
            .buf
            .len()
            .checked_add(s.len())
            .ok_or(SerializeError::OutputTooLarge)?;
        if new_len > self.max {
            return Err(SerializeError::OutputTooLarge);
        }
        if self.buf.capacity() - self.buf.len() < s.len() {
            // Amortized doubling, but never past the cap.
            let want = self.buf.capacity().saturating_mul(2).max(new_len).min(self.max);
            let additional = want.saturating_sub(self.buf.len());
            if self.buf.try_reserve(additional).is_err() {
                self.buf
                    .try_reserve(s.len())
                    .map_err(|_| SerializeError::OutOfMemory)?;
            }
        }
        self.buf.push_str(s);
        Ok(())
    }

    fn push_escaped(&mut self, s: &str, attr_mode: bool, lt_gt_in_attr: bool) -> Result<(), SerializeError> {
        let mut last = 0usize;
        for (i, c) in s.char_indices() {
            let rep = match c {
                '&' => "&amp;",
                '\u{A0}' => "&nbsp;",
                '"' if attr_mode => "&quot;",
                '<' if !attr_mode || lt_gt_in_attr => "&lt;",
                '>' if !attr_mode || lt_gt_in_attr => "&gt;",
                _ => continue,
            };
            if let Some(chunk) = s.get(last..i) {
                self.push_str(chunk)?;
            }
            self.push_str(rep)?;
            last = i + c.len_utf8();
        }
        if let Some(chunk) = s.get(last..) {
            self.push_str(chunk)?;
        }
        Ok(())
    }
}

fn push_work(stack: &mut Vec<Work>, work: Work) -> Result<(), SerializeError> {
    stack.try_reserve(1).map_err(|_| SerializeError::OutOfMemory)?;
    stack.push(work);
    Ok(())
}

fn run_stack(
    doc: &Document,
    mut stack: Vec<Work>,
    options: SerializeOptions,
    shadow: ShadowSerializeConfig<'_>,
    out: &mut Output,
) -> Result<(), SerializeError> {
    // Every node (including shadow roots) is entered at most once in a well-formed tree.
    let budget = doc.node_count().saturating_add(1);
    let mut visited = 0usize;
    while let Some(work) = stack.pop() {
        let (node, raw) = match work {
            Work::EndTag(element) => {
                out.push_str("</")?;
                write_tag_name(doc, element, out)?;
                out.push_str(">")?;
                continue;
            }
            Work::Literal(lit) => {
                out.push_str(lit)?;
                continue;
            }
            Work::ShadowTemplate(sr) => {
                visited += 1;
                if visited > budget {
                    return Err(SerializeError::MalformedTree);
                }
                let Some(data) = doc.shadow_root_data(sr) else {
                    continue;
                };
                out.push_str("<template shadowrootmode=\"")?;
                out.push_str(match data.mode {
                    ShadowRootMode::Open => "open",
                    ShadowRootMode::Closed => "closed",
                })?;
                out.push_str("\"")?;
                if data.delegates_focus {
                    out.push_str(" shadowrootdelegatesfocus=\"\"")?;
                }
                if data.serializable {
                    out.push_str(" shadowrootserializable=\"\"")?;
                }
                if data.clonable {
                    out.push_str(" shadowrootclonable=\"\"")?;
                }
                if data.slot_assignment == SlotAssignmentMode::Manual {
                    out.push_str(" shadowrootslotassignment=\"manual\"")?;
                }
                out.push_str(">")?;
                push_work(&mut stack, Work::Literal("</template>"))?;
                push_work(
                    &mut stack,
                    Work::Siblings {
                        next: doc.first_child(sr),
                        raw: false,
                    },
                )?;
                continue;
            }
            Work::Siblings { next: None, .. } => continue,
            Work::Siblings {
                next: Some(node),
                raw,
            } => {
                push_work(
                    &mut stack,
                    Work::Siblings {
                        next: doc.next_sibling(node),
                        raw,
                    },
                )?;
                (node, raw)
            }
            Work::Single { node, raw } => (node, raw),
        };
        visited += 1;
        if visited > budget {
            return Err(SerializeError::MalformedTree);
        }
        match doc.kind(node) {
            NodeKind::Element => {
                out.push_str("<")?;
                write_tag_name(doc, node, out)?;
                for attr in doc.attributes(node) {
                    out.push_str(" ")?;
                    write_attr_name(doc, attr, out)?;
                    out.push_str("=\"")?;
                    out.push_escaped(doc.attr_value(attr), true, options.escape_lt_gt_in_attributes)?;
                    out.push_str("\"")?;
                }
                out.push_str(">")?;
                if serializes_as_void(doc, node) {
                    continue;
                }
                push_work(&mut stack, Work::EndTag(node))?;
                let container = doc.template_contents(node).unwrap_or(node);
                push_work(
                    &mut stack,
                    Work::Siblings {
                        next: doc.first_child(container),
                        raw: is_raw_text_parent(doc, node, options.scripting_enabled),
                    },
                )?;
                if shadow.is_active()
                    && let Some(sr) = doc.shadow_root(node)
                    && shadow.should_serialize(doc, sr)
                {
                    push_work(&mut stack, Work::ShadowTemplate(sr))?;
                }
            }
            NodeKind::Text => {
                let data = doc.text(node).unwrap_or("");
                if raw {
                    out.push_str(data)?;
                } else {
                    out.push_escaped(data, false, false)?;
                }
            }
            NodeKind::Comment => {
                out.push_str("<!--")?;
                out.push_str(doc.comment(node).unwrap_or(""))?;
                out.push_str("-->")?;
            }
            NodeKind::ProcessingInstruction => {
                out.push_str("<?")?;
                if let Some(pi) = doc.processing_instruction(node) {
                    out.push_str(&pi.target)?;
                    out.push_str(" ")?;
                    out.push_str(&pi.data)?;
                }
                out.push_str(">")?;
            }
            NodeKind::Doctype => {
                out.push_str("<!DOCTYPE ")?;
                if let Some(dt) = doc.doctype(node) {
                    out.push_str(&dt.name)?;
                }
                out.push_str(">")?;
            }
            NodeKind::Document | NodeKind::DocumentFragment => {
                // Only reachable through a malformed tree (a document or
                // fragment cannot be a child); serialize its children.
                push_work(
                    &mut stack,
                    Work::Siblings {
                        next: doc.first_child(node),
                        raw: false,
                    },
                )?;
            }
        }
    }
    Ok(())
}

/// The tag name: the local name for HTML/MathML/SVG elements, otherwise the
/// qualified name.
fn write_tag_name(doc: &Document, element: NodeId, out: &mut Output) -> Result<(), SerializeError> {
    let Some(name) = doc.element_name(element) else {
        return Ok(());
    };
    if doc.known_namespace(element).is_none()
        && let Some(prefix) = doc.element_prefix(element)
    {
        out.push_str(prefix)?;
        out.push_str(":")?;
    }
    out.push_str(doc.atom_str(name.local))
}

/// The attribute's serialized name (HTML §13.3 step "attribute's serialized
/// name").
fn write_attr_name(doc: &Document, attr: &Attribute, out: &mut Output) -> Result<(), SerializeError> {
    let local = doc.atom_str(attr.name);
    match attr.ns {
        AttrNamespace::None => {}
        AttrNamespace::Xml => out.push_str("xml:")?,
        AttrNamespace::Xmlns => {
            if local == "xmlns" {
                return out.push_str("xmlns");
            }
            out.push_str("xmlns:")?;
        }
        AttrNamespace::XLink => out.push_str("xlink:")?,
        AttrNamespace::Other => {
            if let Some(prefix) = doc.attr_prefix(attr).filter(|p| !p.is_empty()) {
                out.push_str(prefix)?;
                out.push_str(":")?;
            }
        }
    }
    out.push_str(local)
}

#[cfg(test)]
mod tests {
    use super::*;
    use feather_dom::{AttrPrefix, atom};

    fn el(doc: &mut Document, name: &str) -> NodeId {
        let a = doc.intern(name);
        doc.create_element(Namespace::Html, a)
    }

    #[test]
    fn basic_inner_and_outer() {
        let mut doc = Document::new();
        let div = el(&mut doc, "div");
        let span = el(&mut doc, "span");
        doc.set_attribute(div, atom::ID, "a\"b&c\u{A0}<d>");
        doc.append_child(div, span);
        doc.insert_text(span, None, "x < y & z > w\u{A0}\"q\"");
        assert_eq!(
            serialize_children(&doc, div).ok().as_deref(),
            Some("<span>x &lt; y &amp; z &gt; w&nbsp;\"q\"</span>")
        );
        assert_eq!(
            serialize_node(&doc, div).ok().as_deref(),
            Some("<div id=\"a&quot;b&amp;c&nbsp;&lt;d&gt;\"><span>x &lt; y &amp; z &gt; w&nbsp;\"q\"</span></div>")
        );
        assert_eq!(serialize_node(&doc, div).ok(), Some(doc.outer_html(div)), "agrees with feather-dom");
        let legacy = SerializeOptions {
            escape_lt_gt_in_attributes: false,
            ..SerializeOptions::default()
        };
        assert_eq!(
            serialize_node_with(&doc, div, legacy).ok().as_deref(),
            Some("<div id=\"a&quot;b&amp;c&nbsp;<d>\"><span>x &lt; y &amp; z &gt; w&nbsp;\"q\"</span></div>")
        );
    }

    #[test]
    fn void_elements() {
        let mut doc = Document::new();
        let p = el(&mut doc, "p");
        let br = el(&mut doc, "br");
        let img = el(&mut doc, "img");
        let src = doc.intern("src");
        doc.set_attribute(img, src, "a.png");
        doc.append_child(p, br);
        doc.append_child(p, img);
        // A child stuffed into a void element is not serialized.
        let t = doc.create_text("hidden");
        doc.append_child(br, t);
        let out = serialize_children(&doc, p).unwrap_or_default();
        assert!(out.starts_with("<br><img "), "{out}");
        assert!(!out.contains("hidden"));
        assert!(!out.contains("</br>"));
        assert_eq!(serialize_children(&doc, br).ok().as_deref(), Some(""));
        assert_eq!(serialize_node(&doc, br).ok().as_deref(), Some("<br>"));
    }

    #[test]
    fn raw_text_elements() {
        for name in ["style", "script", "xmp", "iframe", "noembed", "noframes", "plaintext", "noscript"] {
            let mut doc = Document::new();
            let e = el(&mut doc, name);
            doc.insert_text(e, None, "a<b>&c");
            assert_eq!(
                serialize_node(&doc, e).ok(),
                Some(format!("<{name}>a<b>&c</{name}>")),
                "{name}"
            );
            assert_eq!(serialize_children(&doc, e).ok().as_deref(), Some("a<b>&c"));
        }
        // noscript escapes when scripting is disabled.
        let mut doc = Document::new();
        let e = el(&mut doc, "noscript");
        doc.insert_text(e, None, "<");
        let opts = SerializeOptions {
            scripting_enabled: false,
            ..SerializeOptions::default()
        };
        assert_eq!(serialize_children_with(&doc, e, opts).ok().as_deref(), Some("&lt;"));
        // An SVG <style> is not an HTML raw-text element.
        let s = doc.intern("style");
        let svg_style = doc.create_element(Namespace::Svg, s);
        doc.insert_text(svg_style, None, "<");
        assert_eq!(serialize_children(&doc, svg_style).ok().as_deref(), Some("&lt;"));
    }

    #[test]
    fn comments_doctype_pi_and_attr_namespaces() {
        let mut doc = Document::new();
        let dt = doc.create_doctype("html", "", "");
        doc.append_child(doc.root(), dt);
        let html = el(&mut doc, "html");
        doc.append_child(doc.root(), html);
        let c = doc.create_comment(" hi ");
        doc.append_child(html, c);
        let pi = doc.create_processing_instruction("xml-stylesheet", "href=\"a\"");
        doc.append_child(html, pi);
        let svg_atom = doc.intern("svg");
        let svg = doc.create_element(Namespace::Svg, svg_atom);
        let href = doc.intern("href");
        let lang = doc.intern("lang");
        let xmlns = doc.intern("xmlns");
        let xl = doc.intern("xl");
        doc.push_attribute(svg, AttrNamespace::XLink, AttrPrefix::XLink, href, "#a");
        doc.push_attribute(svg, AttrNamespace::Xml, AttrPrefix::Xml, lang, "en");
        doc.push_attribute(svg, AttrNamespace::Xmlns, AttrPrefix::None, xmlns, "http://www.w3.org/2000/svg");
        doc.push_attribute(svg, AttrNamespace::Xmlns, AttrPrefix::Xmlns, xl, "http://www.w3.org/1999/xlink");
        doc.append_child(html, svg);
        let out = serialize_children(&doc, doc.root()).unwrap_or_default();
        assert_eq!(
            out,
            "<!DOCTYPE html><html><!-- hi --><?xml-stylesheet href=\"a\"><svg xlink:href=\"#a\" xml:lang=\"en\" xmlns=\"http://www.w3.org/2000/svg\" xmlns:xl=\"http://www.w3.org/1999/xlink\"></svg></html>"
        );
    }

    #[test]
    fn template_contents_serialized() {
        let mut doc = Document::new();
        let t = doc.create_element(Namespace::Html, atom::TEMPLATE);
        let frag = doc.create_fragment();
        doc.set_template_contents(t, frag);
        let b = el(&mut doc, "b");
        doc.append_child(frag, b);
        doc.insert_text(b, None, "x");
        assert_eq!(serialize_children(&doc, t).ok().as_deref(), Some("<b>x</b>"));
        assert_eq!(
            serialize_node(&doc, t).ok().as_deref(),
            Some("<template><b>x</b></template>")
        );
    }

    #[test]
    fn deep_tree_no_stack_overflow() {
        let mut doc = Document::new();
        let root = el(&mut doc, "div");
        let mut cur = root;
        for _ in 0..10_000 {
            let d = doc.create_element(Namespace::Html, atom::DIV);
            doc.append_child(cur, d);
            cur = d;
        }
        doc.insert_text(cur, None, "leaf");
        let out = serialize_node(&doc, root).unwrap_or_default();
        assert_eq!(out.len(), 10_001 * ("<div>".len() + "</div>".len()) + 4);
        assert!(out.starts_with("<div><div>"));
        let open = 10_001 * "<div>".len();
        assert_eq!(out.get(open - 5..open + 10), Some("<div>leaf</div>"));
        assert!(out.ends_with("</div></div>"));
    }

    #[test]
    fn output_cap_enforced() {
        let mut doc = Document::new();
        let d = el(&mut doc, "div");
        doc.insert_text(d, None, &"&".repeat(1000));
        let opts = SerializeOptions {
            max_output_bytes: 100,
            ..SerializeOptions::default()
        };
        assert_eq!(
            serialize_children_with(&doc, d, opts),
            Err(SerializeError::OutputTooLarge)
        );
    }

    #[test]
    fn template_cycle_detected() {
        let mut doc = Document::new();
        let t = doc.create_element(Namespace::Html, atom::TEMPLATE);
        let frag = doc.create_fragment();
        doc.set_template_contents(t, frag);
        doc.append_child(frag, t);
        assert_eq!(serialize_node(&doc, t), Err(SerializeError::MalformedTree));
    }

    #[test]
    fn declarative_shadow_root_get_html_serialization() {
        use feather_dom::ShadowRootInit;

        let mut doc = Document::new();
        let container = el(&mut doc, "div");
        let host_open = el(&mut doc, "div");
        let host_closed = el(&mut doc, "section");
        let host_non_ser = el(&mut doc, "span");
        doc.append_child(doc.root(), container);
        doc.append_child(container, host_open);
        doc.append_child(container, host_closed);
        doc.append_child(container, host_non_ser);

        // Open, serializable, delegatesFocus, clonable shadow root with nested shadow host + light child.
        let sr_open = doc
            .attach_shadow(
                host_open,
                ShadowRootInit {
                    mode: ShadowRootMode::Open,
                    delegates_focus: true,
                    slot_assignment: SlotAssignmentMode::Named,
                    clonable: true,
                    serializable: true,
                },
            )
            .unwrap();
        let nested_host = el(&mut doc, "div");
        let nested_sr = doc
            .attach_shadow(
                nested_host,
                ShadowRootInit {
                    mode: ShadowRootMode::Closed,
                    delegates_focus: false,
                    slot_assignment: SlotAssignmentMode::Manual,
                    clonable: false,
                    serializable: true,
                },
            )
            .unwrap();
        let nested_p = el(&mut doc, "p");
        doc.insert_text(nested_p, None, "deep");
        doc.append_child(nested_sr, nested_p);
        doc.append_child(sr_open, nested_host);
        let slot = doc.create_element(Namespace::Html, atom::SLOT);
        doc.append_child(sr_open, slot);
        let light_child = el(&mut doc, "em");
        doc.insert_text(light_child, None, "light");
        doc.append_child(host_open, light_child);

        // Closed, serializable shadow root.
        let sr_closed = doc
            .attach_shadow(
                host_closed,
                ShadowRootInit {
                    mode: ShadowRootMode::Closed,
                    delegates_focus: false,
                    slot_assignment: SlotAssignmentMode::Named,
                    clonable: false,
                    serializable: true,
                },
            )
            .unwrap();
        doc.insert_text(sr_closed, None, "secret");

        // Open, NON-serializable shadow root.
        let sr_non_ser = doc
            .attach_shadow(host_non_ser, ShadowRootInit::open())
            .unwrap();
        doc.insert_text(sr_non_ser, None, "hidden");
        doc.insert_text(host_non_ser, None, "visible");

        // serializable_shadow_roots = false omits ALL shadow roots.
        assert_eq!(
            serialize_children_with_shadow(&doc, container, false).ok().as_deref(),
            Some("<div><em>light</em></div><section></section><span>visible</span>")
        );

        // serializable_shadow_roots = true emits serializable shadow roots (including nested!),
        // omits non-serializable shadow root.
        let got = serialize_children_with_shadow(&doc, container, true).unwrap();
        assert_eq!(
            got,
            concat!(
                "<div>",
                "<template shadowrootmode=\"open\" shadowrootdelegatesfocus=\"\" shadowrootserializable=\"\" shadowrootclonable=\"\">",
                "<div>",
                "<template shadowrootmode=\"closed\" shadowrootserializable=\"\" shadowrootslotassignment=\"manual\">",
                "<p>deep</p>",
                "</template>",
                "</div>",
                "<slot></slot>",
                "</template>",
                "<em>light</em>",
                "</div>",
                "<section><template shadowrootmode=\"closed\" shadowrootserializable=\"\">secret</template></section>",
                "<span>visible</span>",
            )
        );

        // Calling getHTML directly on a shadow host includes its own shadow root before light children.
        assert_eq!(
            serialize_children_with_shadow(&doc, host_closed, true).ok().as_deref(),
            Some("<template shadowrootmode=\"closed\" shadowrootserializable=\"\">secret</template>")
        );

        // Explicit shadowRoots list includes a non-serializable shadow root!
        assert_eq!(
            serialize_children_with_shadow_options(
                &doc,
                host_non_ser,
                SerializeOptions::default(),
                false,
                &[sr_non_ser],
            )
            .ok()
            .as_deref(),
            Some("<template shadowrootmode=\"open\">hidden</template>visible")
        );

        // serialize_shadow_root helper serializes the shadow root wrapper directly.
        assert_eq!(
            serialize_shadow_root(&doc, sr_closed, true).ok().as_deref(),
            Some("<template shadowrootmode=\"closed\" shadowrootserializable=\"\">secret</template>")
        );
        assert_eq!(
            serialize_shadow_root(&doc, host_closed, true).ok().as_deref(),
            Some("")
        );
    }
}
