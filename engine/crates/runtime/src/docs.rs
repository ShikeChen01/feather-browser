//! Documents other than the page's own: `new Document()`,
//! `DOMImplementation.createHTMLDocument` / `createDocument`, `DOMParser`,
//! `XMLSerializer`, cloning a document, `importNode` / `adoptNode` (DOM 4
//! §4.5, DOM Parsing §3 and §4).
//!
//! Every document of a runtime lives in the one `feather_dom::Document`
//! arena the embedder lends: the page's document is the arena's root, and
//! each other document is a document node of its own (`create_document_node`)
//! that is not connected to the root. What makes it a document (HTML or
//! XML, its content type, its address) is a [`DocData`] in `HostState::docs`;
//! which document a node belongs to is `HostState::owners` (a node that is
//! not there belongs to the page). Moving a node between documents
//! (insertion, `adoptNode`) is then a change of that table only, and every
//! tree algorithm works across documents unchanged.

use feather_dom::{Document, Namespace, NodeId, NodeKind, QuirksMode, atom};
use feather_js::{Args, Cx, JsResult, NativeSpec, ObjRef, Value};
use feather_url::Url;

use crate::binding::{op, Iface, Interface, host, node_of, this_tagged, wrap};
use crate::host::{HostState, TAG_IMPL, TAG_PARSER, word};
use crate::util::{HTML_NS, MATHML_NS, SVG_NS, XML_NS, XMLNS_NS, arg_string, dom_error, next_in_tree, nullable_string};

/// What a document other than the page's own is.
pub(crate) struct DocData {
    /// An HTML document (names are lowercased, `createCDATASection`
    /// throws, HTML serialization); otherwise an XML document.
    pub html: bool,
    /// The interface of its wrapper.
    pub iface: Iface,
    pub content_type: &'static str,
    pub url: Url,
    pub quirks: QuirksMode,
    /// Its `DOMImplementation`, weakly.
    pub implementation: Option<ObjRef>,
    /// The frame that shows it.
    pub frame: Option<u32>,
}

// ----- which document a node is in -----

impl HostState {
    /// The node document of `node` (a document is its own).
    pub(crate) fn node_document(&self, node: NodeId) -> NodeId {
        if self.owners.is_empty() {
            return if self.doc.kind(node) == NodeKind::Document { node } else { self.doc.root() };
        }
        if self.doc.kind(node) == NodeKind::Document {
            return node;
        }
        self.owners.get(&node.get()).copied().unwrap_or_else(|| self.doc.root())
    }

    /// Whether `doc` (a document node) is an HTML document.
    pub(crate) fn is_html_document(&self, doc: NodeId) -> bool {
        if doc == self.doc.root() {
            return !self.xml_document;
        }
        self.docs.get(&doc.get()).is_none_or(|d| d.html)
    }

    /// Whether `node`'s node document is an HTML document.
    pub(crate) fn in_html_document(&self, node: NodeId) -> bool {
        if self.docs.is_empty() {
            return !self.xml_document;
        }
        self.is_html_document(self.node_document(node))
    }

    /// Whether `node` is connected: its root is a document (the page's or
    /// another), walking across shadow boundaries.
    pub(crate) fn in_a_document(&self, node: NodeId) -> bool {
        if node == self.doc.root() || self.doc.is_connected(node) {
            return true;
        }
        !self.docs.is_empty() && self.doc.kind(self.doc.composed_root(node)) == NodeKind::Document
    }

    /// The address of `doc`.
    pub(crate) fn document_url(&self, doc: NodeId) -> &Url {
        match self.docs.get(&doc.get()) {
            Some(d) if doc != self.doc.root() => &d.url,
            _ => &self.url,
        }
    }

    pub(crate) fn document_quirks(&self, doc: NodeId) -> QuirksMode {
        match self.docs.get(&doc.get()) {
            Some(d) if doc != self.doc.root() => d.quirks,
            _ => self.doc.quirks_mode(),
        }
    }

    /// The content type of `doc`.
    pub(crate) fn content_type(&self, doc: NodeId) -> &'static str {
        match self.docs.get(&doc.get()) {
            Some(d) if doc != self.doc.root() => d.content_type,
            _ if self.xml_document => "application/xhtml+xml",
            _ => "text/html",
        }
    }
}

/// Makes `node` and everything under it (template contents too) belong to
/// `doc`.
pub(crate) fn adopt(h: &mut HostState, node: NodeId, doc: NodeId) {
    if h.doc.kind(node) == NodeKind::Document {
        return;
    }
    let main = doc == h.doc.root();
    if main && h.owners.is_empty() {
        return;
    }
    let mut work = vec![node];
    let mut steps = 0usize;
    let limit = h.doc.node_count() + 1;
    while let Some(top) = work.pop() {
        steps += 1;
        if steps > limit {
            break;
        }
        // Walk `top`'s subtree.
        let mut at = Some(top);
        while let Some(n) = at {
            if main {
                h.owners.remove(&n.get());
            } else {
                h.owners.insert(n.get(), doc);
            }
            if let Some(contents) = h.doc.template_contents(n) {
                work.push(contents);
            }
            if let Some(sr) = h.doc.shadow_root(n) {
                work.push(sr);
            }
            at = next_in_tree(&h.doc, top, n);
            steps += 1;
            if steps > limit {
                break;
            }
        }
    }
}

/// The adopting part of insertion: `node` (and a fragment's children)
/// moves to the node document of `parent` if it is in another.
pub(crate) fn adopt_into(h: &mut HostState, node: NodeId, parent: NodeId) {
    if h.owners.is_empty() && h.docs.is_empty() {
        return;
    }
    let target = h.node_document(parent);
    if h.node_document(node) != target {
        adopt(h, node, target);
    }
}

/// A new, empty document node.
pub(crate) fn new_document(h: &mut HostState, html: bool, iface: Iface, content_type: &'static str, url: Url) -> NodeId {
    let node = h.doc.create_document_node();
    h.docs.insert(
        node.get(),
        DocData {
            html,
            iface,
            content_type,
            url,
            quirks: QuirksMode::NoQuirks,
            implementation: None,
            frame: None,
        },
    );
    node
}

fn about_blank(fallback: &Url) -> Url {
    Url::parse("about:blank", None).unwrap_or_else(|_| fallback.clone())
}

/// Creates in `doc` (owned by `owner`) a copy of `node`'s children from
/// another arena `src`, appended to `parent`.
pub(crate) fn import_children(h: &mut HostState, src: &Document, from: NodeId, parent: NodeId, owner: NodeId) {
    // (source node, destination parent)
    let mut work: Vec<(NodeId, NodeId)> = src.children(from).map(|c| (c, parent)).collect();
    work.reverse();
    let main = owner == h.doc.root();
    while let Some((n, into)) = work.pop() {
        let copy = match src.kind(n) {
            NodeKind::Element => {
                let Some(name) = src.element_name(n) else { continue };
                let local = h.doc.intern(src.atom_str(name.local));
                let prefix = src.element_prefix(n).unwrap_or("");
                let e = match (src.known_namespace(n), prefix.is_empty()) {
                    (Some(ns), true) => h.doc.create_element(ns, local),
                    _ => {
                        let uri = src.namespace_uri(n).unwrap_or("").to_string();
                        let prefix = prefix.to_string();
                        h.doc.create_element_ns(&uri, &prefix, local)
                    }
                };
                for a in src.attributes(n) {
                    let uri = src.attr_namespace_uri(a).unwrap_or("").to_string();
                    let prefix = src.attr_prefix(a).unwrap_or("").to_string();
                    let name = h.doc.intern(src.atom_str(a.name));
                    let value = src.attr_value(a).to_string();
                    h.doc.push_attribute_ns(e, &uri, &prefix, name, &value);
                }
                if let Some(contents) = src.template_contents(n) {
                    let fragment = h.doc.create_fragment();
                    h.doc.set_template_contents(e, fragment);
                    if !main {
                        h.owners.insert(fragment.get(), owner);
                    }
                    let mut kids: Vec<(NodeId, NodeId)> = src.children(contents).map(|c| (c, fragment)).collect();
                    kids.reverse();
                    work.extend(kids);
                }
                if let Some(src_sr) = src.shadow_root(n)
                    && let Some(sr_data) = src.shadow_root_data(src_sr)
                {
                    let init = feather_dom::ShadowRootInit {
                        mode: sr_data.mode,
                        delegates_focus: sr_data.delegates_focus,
                        slot_assignment: sr_data.slot_assignment,
                        clonable: sr_data.clonable,
                        serializable: sr_data.serializable,
                    };
                    if let Ok(dst_sr) = h.doc.attach_shadow(e, init) {
                        if !main {
                            h.owners.insert(dst_sr.get(), owner);
                        }
                        let mut kids: Vec<(NodeId, NodeId)> = src.children(src_sr).map(|c| (c, dst_sr)).collect();
                        kids.reverse();
                        work.extend(kids);
                    }
                }
                let mut kids: Vec<(NodeId, NodeId)> = src.children(n).map(|c| (c, e)).collect();
                kids.reverse();
                work.extend(kids);
                e
            }
            NodeKind::Text => {
                let t = src.text(n).unwrap_or("").to_string();
                h.doc.create_text(&t)
            }
            NodeKind::Comment => {
                let t = src.comment(n).unwrap_or("").to_string();
                h.doc.create_comment(&t)
            }
            NodeKind::ProcessingInstruction => {
                let (t, d) = src
                    .processing_instruction(n)
                    .map(|p| (p.target.to_string(), p.data.to_string()))
                    .unwrap_or_default();
                h.doc.create_processing_instruction(&t, &d)
            }
            NodeKind::Doctype => {
                let (a, b, c) = src
                    .doctype(n)
                    .map(|d| (d.name.to_string(), d.public_id.to_string(), d.system_id.to_string()))
                    .unwrap_or_default();
                h.doc.create_doctype(&a, &b, &c)
            }
            NodeKind::Document | NodeKind::DocumentFragment => continue,
        };
        if !main {
            h.owners.insert(copy.get(), owner);
        }
        h.doc.append_child(into, copy);
    }
}

/// Appends a new element to `parent`, owned by `owner`.
fn append_element(h: &mut HostState, parent: NodeId, owner: NodeId, name: feather_dom::Atom) -> NodeId {
    let e = h.doc.create_element(Namespace::Html, name);
    h.owners.insert(e.get(), owner);
    h.doc.append_child(parent, e);
    e
}

/// DOM "createHTMLDocument(title)".
pub(crate) fn create_html_document(h: &mut HostState, title: Option<&str>) -> NodeId {
    let url = about_blank(&h.url);
    let doc = new_document(h, true, Iface::HTMLDocument, "text/html", url);
    let doctype = h.doc.create_doctype("html", "", "");
    h.owners.insert(doctype.get(), doc);
    h.doc.append_child(doc, doctype);
    let html = append_element(h, doc, doc, atom::HTML);
    let head = append_element(h, html, doc, atom::HEAD);
    if let Some(title) = title {
        let t = append_element(h, head, doc, atom::TITLE);
        let text = h.doc.create_text(title);
        h.owners.insert(text.get(), doc);
        h.doc.append_child(t, text);
    }
    append_element(h, html, doc, atom::BODY);
    doc
}

/// A frame's first document: `about:blank`, `<html><head></head><body>`.
pub(crate) fn create_blank_document(h: &mut HostState, url: Url) -> NodeId {
    let doc = new_document(h, true, Iface::HTMLDocument, "text/html", url);
    let html = append_element(h, doc, doc, atom::HTML);
    append_element(h, html, doc, atom::HEAD);
    append_element(h, html, doc, atom::BODY);
    doc
}

/// A copy of document `node` (its data; children are the caller's).
pub(crate) fn clone_document_node(h: &mut HostState, node: NodeId) -> NodeId {
    let (html, iface, content_type, url, quirks) = if node == h.doc.root() {
        let html = !h.xml_document;
        (
            html,
            if html { Iface::HTMLDocument } else { Iface::XMLDocument },
            h.content_type(node),
            h.url.clone(),
            h.doc.quirks_mode(),
        )
    } else {
        match h.docs.get(&node.get()) {
            Some(d) => (d.html, d.iface, d.content_type, d.url.clone(), d.quirks),
            None => (true, Iface::HTMLDocument, "text/html", about_blank(&h.url), QuirksMode::NoQuirks),
        }
    };
    let copy = new_document(h, html, iface, content_type, url);
    if let Some(d) = h.docs.get_mut(&copy.get()) {
        d.quirks = quirks;
    }
    copy
}

// ----- freeing documents nobody can reach -----

/// After a collection: a document other than the page's whose wrapper
/// died, with no live wrapper of a node in it, is destroyed with
/// everything that belongs to it. `live_doc` tells whether a document is
/// still wanted.
pub(crate) fn free_unreachable(h: &mut HostState, wanted: &dyn Fn(&HostState, NodeId) -> bool) {
    if h.docs.is_empty() {
        return;
    }
    let candidates: Vec<NodeId> = h
        .docs
        .keys()
        .filter_map(|&raw| NodeId::from_raw(raw))
        .filter(|&d| !wanted(h, d))
        .collect();
    if candidates.is_empty() {
        return;
    }
    let dead: std::collections::HashSet<u32> = candidates.iter().map(|d| d.get()).collect();
    // The roots of everything owned by a dead document.
    let mut roots: Vec<NodeId> = Vec::new();
    let mut forget: Vec<NodeId> = Vec::new();
    for (&raw, owner) in &h.owners {
        if dead.contains(&owner.get())
            && let Some(n) = NodeId::from_raw(raw)
        {
            forget.push(n);
            if h.doc.parent(n).is_none() {
                roots.push(n);
            }
        }
    }
    for n in &forget {
        h.owners.remove(&n.get());
        h.forget_node(*n);
    }
    for d in &candidates {
        h.docs.remove(&d.get());
        h.forget_node(*d);
        h.doc.destroy_subtree(*d);
    }
    for r in roots {
        // Template contents are reached through their template.
        if h.doc.kind(r) != NodeKind::Document {
            h.doc.destroy_subtree(r);
        }
    }
}

impl HostState {
    /// Drops what the host keeps about `node`, which is about to be
    /// destroyed (its id will be given to another node).
    pub(crate) fn forget_node(&mut self, node: NodeId) {
        crate::cssom::forget_node(self, node);
        self.open_writes.remove(&node);
        self.started.remove(&node);
        self.parser_inserted.remove(&node);
        self.async_cleared.remove(&node);
        self.script_urls.remove(&node);
        self.script_integrity.remove(&node);
        self.selectedness.remove(&node);
        self.checkedness.remove(&node);
        self.touched_selects.remove(&node);
        self.dialog_return.remove(&node);
        self.custom_element_nodes.remove(&node);
        self.compiled_handlers.retain(|(n, _)| *n != node);
        self.wrappers.remove(&node.get());
        if self.observers.has_registrations() {
            self.observers.forget_node(node);
        }
    }
}

// ----- DOMImplementation -----

/// The document of a `DOMImplementation`.
fn impl_document(cx: &mut Cx<'_>, this: Value) -> JsResult<NodeId> {
    let id = this_tagged(cx, this, TAG_IMPL)?;
    let h = host!(cx);
    match NodeId::from_raw(id) {
        Some(n) if h.doc.kind(n) == NodeKind::Document => Ok(n),
        _ => Ok(h.doc.root()),
    }
}

/// `document.implementation`.
pub(crate) fn implementation_of(cx: &mut Cx<'_>, doc: NodeId) -> JsResult<Value> {
    let existing = {
        let h = host!(cx);
        if doc == h.doc.root() {
            h.realm.implementation.as_object()
        } else {
            h.docs.get(&doc.get()).and_then(|d| d.implementation)
        }
    };
    if let Some(o) = existing {
        return Ok(Value::object(o));
    }
    let wrapper = wrap(cx, doc);
    let proto = crate::binding::proto_of(cx, Iface::DOMImplementation);
    let object = cx.new_host_object(proto, word(TAG_IMPL, doc.get()), &[wrapper]);
    let h = host!(cx);
    if doc == h.doc.root() {
        h.realm.implementation = Value::object(object);
    } else if let Some(d) = h.docs.get_mut(&doc.get()) {
        d.implementation = Some(object);
    }
    Ok(Value::object(object))
}

fn impl_has_feature(_cx: &mut Cx<'_>, _this: Value, _: Args) -> JsResult<Value> {
    Ok(Value::TRUE)
}

fn impl_create_document_type(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let doc = impl_document(cx, this)?;
    let name = arg_string(cx, &args, 0)?;
    let public = arg_string(cx, &args, 1)?;
    let system = arg_string(cx, &args, 2)?;
    if !crate::util::is_valid_doctype_name(&name) {
        return Err(dom_error(cx, "InvalidCharacterError", "The name is not valid."));
    }
    let h = host!(cx);
    let n = h.doc.create_doctype(&name, &public, &system);
    if doc != h.doc.root() {
        h.owners.insert(n.get(), doc);
    }
    Ok(wrap(cx, n))
}

fn impl_create_html_document(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    impl_document(cx, this)?;
    let title = match args.get(cx, 0) {
        v if v.is_undefined() => None,
        v => Some(cx.to_rust_string(v)?),
    };
    let doc = create_html_document(host!(cx), title.as_deref());
    Ok(wrap(cx, doc))
}

fn impl_create_document(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    impl_document(cx, this)?;
    let ns = nullable_string(cx, args.get(cx, 0), false)?;
    let qualified = match args.get(cx, 1) {
        v if v.is_null() => String::new(),
        v => cx.to_rust_string(v)?,
    };
    let doctype = match args.get(cx, 2) {
        v if v.is_nullish() => None,
        v => match node_of(cx, v) {
            Some(n) if host!(cx).doc.kind(n) == NodeKind::Doctype => Some(n),
            _ => {
                return Err(cx.type_error(
                    "Failed to execute 'createDocument' on 'DOMImplementation': parameter 3 is not of type 'DocumentType'.",
                ));
            }
        },
    };
    let element = if qualified.is_empty() {
        None
    } else {
        Some(crate::dom::create_element_ns(cx, ns.clone(), &qualified)?)
    };
    let content_type = match ns.as_deref() {
        Some(HTML_NS) => "application/xhtml+xml",
        Some(SVG_NS) => "image/svg+xml",
        _ => "application/xml",
    };
    let h = host!(cx);
    let url = about_blank(&h.url);
    let doc = new_document(h, false, Iface::XMLDocument, content_type, url);
    if let Some(d) = doctype {
        if let Some(p) = h.doc.parent(d) {
            let _ = p;
            h.doc.detach(d);
        }
        h.doc.append_child(doc, d);
        adopt(h, d, doc);
    }
    if let Some(e) = element {
        h.doc.append_child(doc, e);
        adopt(h, e, doc);
    }
    Ok(wrap(cx, doc))
}

pub(crate) static DOM_IMPLEMENTATION: Interface = Interface {
    methods: &[
        op!("hasFeature", 0, impl_has_feature),
        op!("createDocumentType", 3, impl_create_document_type),
        op!("createDocument", 2, impl_create_document),
        op!("createHTMLDocument", 0, impl_create_html_document),
    ],
    ..Interface::new("DOMImplementation", None)
};

/// `new Document()`: an XML document with nothing in it.
pub(crate) fn document_ctor(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let proto = crate::binding::proto_for_new(cx, &args, Iface::Document)?;
    let doc = {
        let h = host!(cx);
        let url = h.url.clone();
        new_document(h, false, Iface::Document, "application/xml", url)
    };
    let wrapper = wrap(cx, doc);
    if let Some(o) = wrapper.as_object() {
        let _ = cx.set_prototype_of(o, proto);
    }
    Ok(wrapper)
}

// ----- DOMParser -----

fn parser_ctor(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let proto = crate::binding::proto_for_new(cx, &args, Iface::DOMParser)?;
    Ok(Value::object(cx.new_host_object(proto, word(TAG_PARSER, 1), &[])))
}

/// The namespace of the error documents `DOMParser` makes (Gecko's).
const PARSER_ERROR_NS: &str = "http://www.mozilla.org/newlayout/xml/parsererror.xml";

/// Parses `text` as an HTML document into a new document of this runtime,
/// with explicit control over declarative shadow roots.
pub(crate) fn parse_html_document_with_dsd(
    h: &mut HostState,
    text: &str,
    url: Url,
    scripting: bool,
    declarative_shadow_roots: bool,
) -> NodeId {
    let options = feather_html::ParseOptions {
        scripting,
        ..feather_html::ParseOptions::default()
    }
    .with_declarative_shadow_roots(declarative_shadow_roots);
    let parsed = feather_html::parse_document_with(text, &options).document;
    let doc = new_document(h, true, Iface::HTMLDocument, "text/html", url);
    if let Some(d) = h.docs.get_mut(&doc.get()) {
        d.quirks = parsed.quirks_mode();
    }
    import_children(h, &parsed, parsed.root(), doc, doc);
    doc
}

/// Parses `text` as an HTML document into a new document of this runtime.
pub(crate) fn parse_html_document(h: &mut HostState, text: &str, url: Url, scripting: bool) -> NodeId {
    parse_html_document_with_dsd(h, text, url, scripting, true)
}

/// Parses `text` as an XML document; a document that is not well-formed
/// becomes a `parsererror` element.
pub(crate) fn parse_xml_document(h: &mut HostState, text: &str, content_type: &'static str, url: Url) -> NodeId {
    let parsed = feather_xml::parse_document_with(text, &feather_xml::ParseOptions::default());
    let doc = new_document(h, false, Iface::XMLDocument, content_type, url);
    match parsed.error {
        None => import_children(h, &parsed.document, parsed.document.root(), doc, doc),
        Some(error) => {
            let name = h.doc.intern("parsererror");
            let e = h.doc.create_element_ns(PARSER_ERROR_NS, "", name);
            h.owners.insert(e.get(), doc);
            let message = format!("XML Parsing Error: {} (line {}, column {})", error.message, error.line, error.column);
            let t = h.doc.create_text(&message);
            h.owners.insert(t.get(), doc);
            h.doc.append_child(e, t);
            h.doc.append_child(doc, e);
        }
    }
    doc
}

fn parse_from_string(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    this_tagged(cx, this, TAG_PARSER)?;
    let text = arg_string(cx, &args, 0)?;
    let kind = arg_string(cx, &args, 1)?;
    let content_type: &'static str = match kind.as_str() {
        "text/html" => "text/html",
        "text/xml" => "text/xml",
        "application/xml" => "application/xml",
        "application/xhtml+xml" => "application/xhtml+xml",
        "image/svg+xml" => "image/svg+xml",
        _ => {
            return Err(cx.type_error(&format!(
                "Failed to execute 'parseFromString' on 'DOMParser': The provided value '{kind}' is not a valid enum value of type DOMParserSupportedType."
            )));
        }
    };
    let doc = {
        let h = host!(cx);
        let url = h.url.clone();
        if content_type == "text/html" {
            // HTML spec: DOMParser.parseFromString does NOT parse declarative shadow roots.
            let doc = parse_html_document_with_dsd(h, &text, url, false, false);
            // Scripts in it never run.
            let mut at = h.doc.first_child(doc);
            while let Some(n) = at {
                if h.doc.is_html_element(n, atom::SCRIPT) {
                    h.started.insert(n);
                }
                at = next_in_tree(&h.doc, doc, n);
            }
            doc
        } else {
            parse_xml_document(h, &text, content_type, url)
        }
    };
    Ok(wrap(cx, doc))
}

pub(crate) static DOM_PARSER: Interface = Interface {
    ctor: Some(NativeSpec::constructor("DOMParser", 0, parser_ctor)),
    methods: &[op!("parseFromString", 2, parse_from_string)],
    ..Interface::new("DOMParser", None)
};

// ----- XMLSerializer -----

fn serializer_ctor(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let proto = crate::binding::proto_for_new(cx, &args, Iface::XMLSerializer)?;
    Ok(Value::object(cx.new_host_object(proto, word(TAG_PARSER, 2), &[])))
}

fn serialize_to_string(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    this_tagged(cx, this, TAG_PARSER)?;
    let value = args.get(cx, 0);
    let text = match node_of(cx, value) {
        Some(node) => {
            let h = host!(cx);
            xml_serialize(h, node, false).unwrap_or_default()
        }
        None => {
            if cx.host_data(value).map(crate::host::split).is_some_and(|(t, _)| t == crate::host::TAG_ATTR) {
                String::new()
            } else {
                return Err(cx.type_error(
                    "Failed to execute 'serializeToString' on 'XMLSerializer': parameter 1 is not of type 'Node'.",
                ));
            }
        }
    };
    Ok(cx.string(&text))
}

pub(crate) static XML_SERIALIZER: Interface = Interface {
    ctor: Some(NativeSpec::constructor("XMLSerializer", 0, serializer_ctor)),
    methods: &[op!("serializeToString", 1, serialize_to_string)],
    ..Interface::new("XMLSerializer", None)
};

// ----- the XML serialization (DOM Parsing §3.2) -----

/// The most a serialization may produce.
const MAX_OUTPUT: usize = 32 << 20;

/// A namespace prefix map: (namespace or "" for none, prefixes in order).
#[derive(Clone, Default)]
struct PrefixMap(Vec<(String, Vec<String>)>);

impl PrefixMap {
    fn initial() -> PrefixMap {
        PrefixMap(vec![(XML_NS.to_string(), vec!["xml".to_string()])])
    }

    fn add(&mut self, ns: &str, prefix: &str) {
        match self.0.iter_mut().find(|(n, _)| n == ns) {
            Some((_, list)) => list.push(prefix.to_string()),
            None => self.0.push((ns.to_string(), vec![prefix.to_string()])),
        }
    }

    fn has(&self, ns: &str, prefix: &str) -> bool {
        self.0.iter().any(|(n, list)| n == ns && list.iter().any(|p| p == prefix))
    }

    /// "Retrieve a preferred prefix string".
    fn preferred(&self, preferred: Option<&str>, ns: &str) -> Option<String> {
        let (_, list) = self.0.iter().find(|(n, _)| n == ns)?;
        if let Some(p) = preferred
            && list.iter().any(|q| q == p)
        {
            return Some(p.to_string());
        }
        list.last().cloned()
    }
}

fn escape_text(out: &mut String, text: &str) {
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            c => out.push(c),
        }
    }
}

fn escape_attr(out: &mut String, text: &str) {
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '"' => out.push_str("&quot;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '\t' => out.push_str("&#x9;"),
            '\n' => out.push_str("&#xA;"),
            '\r' => out.push_str("&#xD;"),
            c => out.push(c),
        }
    }
}

const VOID: &[&str] = &[
    "area", "base", "basefont", "bgsound", "br", "col", "embed", "frame", "hr", "img", "input", "keygen", "link",
    "meta", "param", "source", "track", "wbr",
];

/// An element's namespace URI (`None`: no namespace).
fn element_ns(doc: &Document, e: NodeId) -> Option<String> {
    match doc.known_namespace(e) {
        Some(Namespace::Html) => Some(HTML_NS.to_string()),
        Some(Namespace::Svg) => Some(SVG_NS.to_string()),
        Some(Namespace::MathMl) => Some(MATHML_NS.to_string()),
        None => doc.namespace_uri(e).map(str::to_string),
    }
}

enum Work {
    Node {
        node: NodeId,
        ns: Option<String>,
        map: PrefixMap,
    },
    Text(String),
}

/// The XML serialization of `node` (DOM Parsing "produce an XML
/// serialization"); `None` if it is too large. Iterative, so depth costs
/// heap, never the call stack.
pub(crate) fn xml_serialize(h: &HostState, node: NodeId, children_only: bool) -> Option<String> {
    let doc = &h.doc;
    let mut out = String::new();
    let mut index = 1u32;
    let mut work: Vec<Work> = Vec::new();
    if children_only {
        let target = doc.template_contents(node).unwrap_or(node);
        let ns = if doc.kind(node) == NodeKind::Element { element_ns(doc, node) } else { None };
        let kids: Vec<NodeId> = doc.children(target).collect();
        for &c in kids.iter().rev() {
            work.push(Work::Node {
                node: c,
                ns: ns.clone(),
                map: PrefixMap::initial(),
            });
        }
    } else {
        work.push(Work::Node {
            node,
            ns: None,
            map: PrefixMap::initial(),
        });
    }
    while let Some(item) = work.pop() {
        if out.len() > MAX_OUTPUT {
            return None;
        }
        let (n, context_ns, mut map) = match item {
            Work::Text(t) => {
                out.push_str(&t);
                continue;
            }
            Work::Node { node, ns, map } => (node, ns, map),
        };
        match doc.kind(n) {
            NodeKind::Document | NodeKind::DocumentFragment => {
                let kids: Vec<NodeId> = doc.children(n).collect();
                for &c in kids.iter().rev() {
                    work.push(Work::Node {
                        node: c,
                        ns: context_ns.clone(),
                        map: map.clone(),
                    });
                }
            }
            NodeKind::Text => escape_text(&mut out, doc.text(n).unwrap_or("")),
            NodeKind::Comment => {
                out.push_str("<!--");
                out.push_str(doc.comment(n).unwrap_or(""));
                out.push_str("-->");
            }
            NodeKind::ProcessingInstruction => {
                if let Some(p) = doc.processing_instruction(n) {
                    out.push_str("<?");
                    out.push_str(&p.target);
                    out.push(' ');
                    out.push_str(&p.data);
                    out.push_str("?>");
                }
            }
            NodeKind::Doctype => {
                if let Some(d) = doc.doctype(n) {
                    out.push_str("<!DOCTYPE ");
                    out.push_str(&d.name);
                    if !d.public_id.is_empty() {
                        out.push_str(" PUBLIC \"");
                        out.push_str(&d.public_id);
                        out.push('"');
                    } else if !d.system_id.is_empty() {
                        out.push_str(" SYSTEM");
                    }
                    if !d.system_id.is_empty() {
                        out.push_str(" \"");
                        out.push_str(&d.system_id);
                        out.push('"');
                    }
                    out.push('>');
                }
            }
            NodeKind::Element => {
                let Some(name) = doc.element_name(n) else { continue };
                let local = doc.atom_str(name.local).to_string();
                let ns = element_ns(doc, n);
                let ns_key = ns.clone().unwrap_or_default();
                // Record the namespace information.
                let mut local_prefixes: Vec<(String, String)> = Vec::new();
                let mut local_default: Option<String> = None;
                for a in doc.attributes(n) {
                    if doc.attr_namespace_uri(a) != Some(XMLNS_NS) {
                        continue;
                    }
                    let value = doc.attr_value(a).to_string();
                    if doc.attr_prefix(a).is_none() {
                        local_default = Some(value);
                        continue;
                    }
                    let prefix = doc.atom_str(a.name).to_string();
                    if value == XML_NS {
                        continue;
                    }
                    if map.has(&value, &prefix) {
                        continue;
                    }
                    map.add(&value, &prefix);
                    local_prefixes.push((prefix, value));
                }
                let mut inherited = context_ns.clone();
                let mut ignore_default = false;
                let qualified;
                if inherited == ns {
                    if local_default.is_some() {
                        ignore_default = true;
                    }
                    qualified = if ns.as_deref() == Some(XML_NS) { format!("xml:{local}") } else { local.clone() };
                    out.push('<');
                    out.push_str(&qualified);
                } else {
                    let prefix = doc.element_prefix(n).filter(|p| !p.is_empty()).map(str::to_string);
                    let candidate = if prefix.as_deref() == Some("xmlns") {
                        prefix.clone()
                    } else {
                        map.preferred(prefix.as_deref(), &ns_key).filter(|_| ns.is_some())
                    };
                    if let Some(c) = candidate {
                        qualified = if c.is_empty() { local.clone() } else { format!("{c}:{local}") };
                        if let Some(d) = &local_default
                            && d != XML_NS
                        {
                            inherited = if d.is_empty() { None } else { Some(d.clone()) };
                        }
                        out.push('<');
                        out.push_str(&qualified);
                    } else if let Some(mut p) = prefix {
                        if local_prefixes.iter().any(|(q, _)| *q == p) {
                            p = format!("ns{index}");
                            index += 1;
                        }
                        map.add(&ns_key, &p);
                        qualified = format!("{p}:{local}");
                        out.push('<');
                        out.push_str(&qualified);
                        out.push_str(" xmlns:");
                        out.push_str(&p);
                        out.push_str("=\"");
                        escape_attr(&mut out, &ns_key);
                        out.push('"');
                        if let Some(d) = &local_default {
                            inherited = if d.is_empty() { None } else { Some(d.clone()) };
                        }
                    } else if local_default.is_none() || local_default.as_deref() != Some(ns_key.as_str()) {
                        ignore_default = true;
                        qualified = local.clone();
                        inherited = ns.clone();
                        out.push('<');
                        out.push_str(&local);
                        out.push_str(" xmlns=\"");
                        escape_attr(&mut out, &ns_key);
                        out.push('"');
                    } else {
                        qualified = local.clone();
                        inherited = ns.clone();
                        out.push('<');
                        out.push_str(&local);
                    }
                }
                // The attributes.
                for a in doc.attributes(n) {
                    let attr_ns = doc.attr_namespace_uri(a).map(str::to_string);
                    let attr_prefix = doc.attr_prefix(a).map(str::to_string);
                    let attr_local = doc.atom_str(a.name).to_string();
                    let value = doc.attr_value(a);
                    let mut candidate: Option<String> = None;
                    if let Some(ans) = &attr_ns {
                        candidate = map.preferred(attr_prefix.as_deref(), ans);
                        if ans == XMLNS_NS {
                            let skip = value == XML_NS
                                || (attr_prefix.is_none() && ignore_default)
                                || (attr_prefix.is_some()
                                    && !local_prefixes.iter().any(|(p, v)| *p == attr_local && v == value));
                            if skip {
                                continue;
                            }
                            if attr_prefix.as_deref() == Some("xmlns") {
                                candidate = Some("xmlns".to_string());
                            }
                        } else if candidate.is_none() {
                            let p = loop {
                                let p = format!("ns{index}");
                                index += 1;
                                if !map.0.iter().any(|(_, l)| l.contains(&p)) {
                                    break p;
                                }
                            };
                            map.add(ans, &p);
                            out.push_str(" xmlns:");
                            out.push_str(&p);
                            out.push_str("=\"");
                            escape_attr(&mut out, ans);
                            out.push('"');
                            candidate = Some(p);
                        }
                    }
                    out.push(' ');
                    if let Some(c) = candidate.filter(|c| !c.is_empty()) {
                        out.push_str(&c);
                        out.push(':');
                    }
                    out.push_str(&attr_local);
                    out.push_str("=\"");
                    escape_attr(&mut out, value);
                    out.push('"');
                }
                let is_html = ns.as_deref() == Some(HTML_NS);
                let contents = if is_html && local == "template" { doc.template_contents(n) } else { None };
                let target = contents.unwrap_or(n);
                let empty = doc.first_child(target).is_none();
                if is_html && empty && VOID.contains(&local.as_str()) {
                    out.push_str(" />");
                    continue;
                }
                if !is_html && empty {
                    out.push_str("/>");
                    continue;
                }
                out.push('>');
                if is_html && VOID.contains(&local.as_str()) {
                    continue;
                }
                work.push(Work::Text(format!("</{qualified}>")));
                let kids: Vec<NodeId> = doc.children(target).collect();
                for &c in kids.iter().rev() {
                    work.push(Work::Node {
                        node: c,
                        ns: inherited.clone(),
                        map: map.clone(),
                    });
                }
            }
        }
    }
    Some(out)
}

/// The fragment parsing algorithm of an XML document: `markup` parsed in
/// the namespaces in scope at `context`, as children of a new fragment
/// owned by `owner`. `None` if it is not well-formed.
pub(crate) fn parse_xml_fragment(h: &mut HostState, context: NodeId, markup: &str, owner: NodeId) -> Option<NodeId> {
    // The namespaces in scope: the context's and its ancestors' default
    // namespace and prefixes.
    let mut decls = String::new();
    let mut seen: Vec<String> = Vec::new();
    let mut default_set = false;
    let mut at = Some(context);
    while let Some(e) = at {
        if h.doc.kind(e) != NodeKind::Element {
            break;
        }
        if !default_set {
            // The element's own namespace is the default for unprefixed names
            // only when it has no prefix.
            if h.doc.element_prefix(e).is_none_or(str::is_empty) {
                let ns = element_ns(&h.doc, e).unwrap_or_default();
                decls.push_str(" xmlns=\"");
                escape_attr(&mut decls, &ns);
                decls.push('"');
                default_set = true;
            }
        }
        for a in h.doc.attributes(e) {
            if h.doc.attr_namespace_uri(a) == Some(XMLNS_NS) && h.doc.attr_prefix(a).is_some() {
                let p = h.doc.atom_str(a.name).to_string();
                if !seen.contains(&p) {
                    decls.push_str(" xmlns:");
                    decls.push_str(&p);
                    decls.push_str("=\"");
                    escape_attr(&mut decls, h.doc.attr_value(a));
                    decls.push('"');
                    seen.push(p);
                }
            }
        }
        if let Some(p) = h.doc.element_prefix(e).filter(|p| !p.is_empty())
            && !seen.iter().any(|s| s == p)
        {
            let ns = element_ns(&h.doc, e).unwrap_or_default();
            decls.push_str(" xmlns:");
            decls.push_str(p);
            decls.push_str("=\"");
            escape_attr(&mut decls, &ns);
            decls.push('"');
            seen.push(p.to_string());
        }
        at = h.doc.parent(e);
    }
    let text = format!("<fragment-root{decls}>{markup}</fragment-root>");
    let parsed = feather_xml::parse_document_with(&text, &feather_xml::ParseOptions::default());
    if parsed.error.is_some() {
        return None;
    }
    let root = parsed.document.children(parsed.document.root()).find(|&c| parsed.document.kind(c) == NodeKind::Element)?;
    let fragment = h.doc.create_fragment();
    if owner != h.doc.root() {
        h.owners.insert(fragment.get(), owner);
    }
    import_children(h, &parsed.document, root, fragment, owner);
    Some(fragment)
}
