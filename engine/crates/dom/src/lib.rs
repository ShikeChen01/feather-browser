//! Feather's document tree.
//!
//! A [`Document`] owns every node of one tree in flat vectors. Nodes are
//! addressed by [`NodeId`], a non-zero 32-bit index, and linked to their
//! parent, first and last child and both siblings. A node is 32 bytes; text,
//! comment data and attribute values live in one shared string buffer, and
//! attribute lists in one shared vector, so building a tree allocates per
//! buffer growth, not per node.
//!
//! Element and attribute names are interned ([`Atom`]); see [`atom`].
//!
//! ```
//! use feather_dom::{atom, Document, Namespace, NodeKind};
//!
//! let mut doc = Document::new();
//! let html = doc.create_element(Namespace::Html, atom::HTML);
//! doc.append_child(doc.root(), html);
//! doc.insert_text(html, None, "Hello");
//! doc.insert_text(html, None, ", world");
//! let text = doc.first_child(html).unwrap();
//! assert_eq!(doc.kind(text), NodeKind::Text);
//! assert_eq!(doc.text(text), Some("Hello, world"));
//! ```

#![forbid(unsafe_code)]

pub mod atom;
mod serialize;

use std::collections::HashMap;
use std::num::NonZeroU32;

pub use atom::{Atom, Interner};

/// Handle to a node of a [`Document`]. `Option<NodeId>` is 4 bytes.
///
/// An id is only meaningful for the document that created it.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
pub struct NodeId(NonZeroU32);

impl NodeId {
    fn index(self) -> usize {
        self.0.get() as usize - 1
    }

    fn from_index(index: usize) -> NodeId {
        // A document cannot reach 2^32 nodes before memory runs out (that
        // would be 128 GiB of nodes); saturate rather than panic.
        let raw = u32::try_from(index + 1).unwrap_or(u32::MAX);
        NodeId(NonZeroU32::new(raw).unwrap_or(NonZeroU32::MAX))
    }

    /// The id as a number, starting at 1. Useful as a dense side-table key.
    pub fn get(self) -> u32 {
        self.0.get()
    }
}

/// Namespace of an element.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
#[repr(u8)]
pub enum Namespace {
    Html,
    MathMl,
    Svg,
}

impl Namespace {
    /// The namespace URI.
    pub fn uri(self) -> &'static str {
        match self {
            Namespace::Html => "http://www.w3.org/1999/xhtml",
            Namespace::MathMl => "http://www.w3.org/1998/Math/MathML",
            Namespace::Svg => "http://www.w3.org/2000/svg",
        }
    }

    /// The namespace with this URI, if it is one of the three.
    pub fn from_uri(uri: &str) -> Option<Namespace> {
        [Namespace::Html, Namespace::MathMl, Namespace::Svg]
            .into_iter()
            .find(|ns| ns.uri() == uri)
    }
}

/// Namespace of an attribute. Attributes written in HTML have none; the
/// parser gives a few attributes on SVG and MathML elements one.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
#[repr(u8)]
pub enum AttrNamespace {
    None,
    XLink,
    Xml,
    Xmlns,
    /// Any other namespace (only an XML document has such attributes). The
    /// URI is read with [`Document::attr_namespace_uri`].
    Other,
}

impl AttrNamespace {
    /// The namespace URI, if the attribute has a namespace. `None` also for
    /// [`AttrNamespace::Other`], whose URI only the document knows: see
    /// [`Document::attr_namespace_uri`].
    pub fn uri(self) -> Option<&'static str> {
        match self {
            AttrNamespace::None | AttrNamespace::Other => None,
            AttrNamespace::XLink => Some("http://www.w3.org/1999/xlink"),
            AttrNamespace::Xml => Some("http://www.w3.org/XML/1998/namespace"),
            AttrNamespace::Xmlns => Some("http://www.w3.org/2000/xmlns/"),
        }
    }
}

/// Namespace prefix of an attribute.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
#[repr(u8)]
pub enum AttrPrefix {
    None,
    XLink,
    Xml,
    Xmlns,
    /// Any other prefix (only an XML document has such attributes), read
    /// with [`Document::attr_prefix`].
    Other,
}

impl AttrPrefix {
    /// The prefix. `None` also for [`AttrPrefix::Other`], whose text only
    /// the document knows: see [`Document::attr_prefix`].
    pub fn as_str(self) -> Option<&'static str> {
        match self {
            AttrPrefix::None | AttrPrefix::Other => None,
            AttrPrefix::XLink => Some("xlink"),
            AttrPrefix::Xml => Some("xml"),
            AttrPrefix::Xmlns => Some("xmlns"),
        }
    }
}

/// The document's rendering mode, set by the parser from the DOCTYPE.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum QuirksMode {
    #[default]
    NoQuirks,
    LimitedQuirks,
    Quirks,
}

/// What a node is.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum NodeKind {
    Document,
    DocumentFragment,
    Doctype,
    Element,
    Text,
    Comment,
    ProcessingInstruction,
}

/// Namespace and local name of an element.
///
/// [`Namespace`] names three namespaces. An XML document can hold elements
/// in any other namespace, or in none; for those `ns` is a placeholder
/// ([`Namespace::MathMl`]) and [`Document::known_namespace`] returns `None`.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct ElementName {
    pub ns: Namespace,
    pub local: Atom,
}

/// A span of the document's string buffer.
#[derive(Clone, Copy)]
struct StrRef {
    start: u32,
    len: u32,
}

/// One attribute of an element: 16 bytes. The value is read with
/// [`Document::attr_value`].
#[derive(Clone, Copy)]
pub struct Attribute {
    /// Local name.
    pub name: Atom,
    pub ns: AttrNamespace,
    pub prefix: AttrPrefix,
    /// When `ns` or `prefix` is `Other`: index + 1 into
    /// `Document::xml_names`. 0 otherwise.
    xml_name: u16,
    value: StrRef,
}

/// What an XML document can say about an element beyond its [`Namespace`]
/// and local name. Kept in a side map, so the elements of an HTML document
/// (which never have one) pay nothing.
#[derive(Clone, Copy)]
struct XmlElementName {
    /// Set when the element is in no namespace (the empty atom) or in one
    /// that [`Namespace`] cannot name: the namespace URI.
    other_ns: Option<Atom>,
    /// The namespace prefix; the empty atom for none.
    prefix: Atom,
}

/// The [`Namespace`] stored for an element that is in none of the three.
/// [`Document::known_namespace`] and [`Document::namespace_uri`] tell the
/// truth about such an element.
const PLACEHOLDER_NAMESPACE: Namespace = Namespace::MathMl;

/// A document type node's data.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Doctype {
    pub name: Box<str>,
    pub public_id: Box<str>,
    pub system_id: Box<str>,
}

/// A processing instruction node's data.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct ProcessingInstruction {
    pub target: Box<str>,
    pub data: Box<str>,
}

/// `attr_len` value meaning the attribute list lives in `owned_attrs`.
const OWNED_ATTRS: u16 = u16::MAX;

#[derive(Clone, Copy)]
enum NodeData {
    Document,
    DocumentFragment,
    /// Index into `Document::doctypes`.
    Doctype(u32),
    /// `attr_start..attr_start + attr_len` in `Document::attrs`, or, when
    /// `attr_len` is [`OWNED_ATTRS`], index `attr_start` in `owned_attrs`.
    Element {
        ns: Namespace,
        attr_len: u16,
        name: Atom,
        attr_start: u32,
    },
    /// A span of `Document::text`.
    Text {
        start: u32,
        len: u32,
    },
    /// Index into `Document::owned_text`: a text node that grew after other
    /// data had been written behind it.
    TextOwned(u32),
    Comment {
        start: u32,
        len: u32,
    },
    /// Index into `Document::pis`.
    ProcessingInstruction(u32),
    /// A destroyed node waiting for reuse.
    Free,
}

/// One node of the tree: five links and 12 bytes of data, 32 bytes in all.
#[derive(Clone, Copy)]
pub struct Node {
    parent: Option<NodeId>,
    first_child: Option<NodeId>,
    last_child: Option<NodeId>,
    prev_sibling: Option<NodeId>,
    next_sibling: Option<NodeId>,
    data: NodeData,
}

/// What an id without a node reads as.
const NO_NODE: Node = Node {
    parent: None,
    first_child: None,
    last_child: None,
    prev_sibling: None,
    next_sibling: None,
    data: NodeData::Free,
};

/// A document tree. See the [crate documentation](crate).
pub struct Document {
    nodes: Vec<Node>,
    /// Takes the writes made through an id that has no node.
    scratch: Node,
    /// Text and comment data and attribute values.
    text: String,
    owned_text: Vec<String>,
    attrs: Vec<Attribute>,
    owned_attrs: Vec<Vec<Attribute>>,
    doctypes: Vec<Doctype>,
    pis: Vec<ProcessingInstruction>,
    /// `template` element -> its template contents fragment.
    templates: HashMap<NodeId, NodeId>,
    /// Elements of an XML document that have a prefix, or a namespace
    /// outside [`Namespace`].
    xml_elements: HashMap<NodeId, XmlElementName>,
    /// `(namespace URI, prefix)` of the attributes whose namespace or prefix
    /// is `Other`; `Attribute::xml_name` is an index + 1 into this.
    xml_names: Vec<(Atom, Atom)>,
    xml_name_index: HashMap<(Atom, Atom), u16>,
    atoms: Interner,
    quirks: QuirksMode,
    /// Head of the list of destroyed nodes, linked through `next_sibling`.
    free: Option<NodeId>,
}

impl Default for Document {
    fn default() -> Self {
        Self::new()
    }
}

/// Iterator over the children of a node.
pub struct Children<'a> {
    doc: &'a Document,
    next: Option<NodeId>,
}

impl Iterator for Children<'_> {
    type Item = NodeId;

    fn next(&mut self) -> Option<NodeId> {
        let id = self.next?;
        self.next = self.doc.next_sibling(id);
        Some(id)
    }
}

impl Document {
    /// Creates a document holding only its root, the document node.
    pub fn new() -> Document {
        let mut doc = Document {
            nodes: Vec::new(),
            scratch: NO_NODE,
            text: String::new(),
            owned_text: Vec::new(),
            attrs: Vec::new(),
            owned_attrs: Vec::new(),
            doctypes: Vec::new(),
            pis: Vec::new(),
            templates: HashMap::new(),
            xml_elements: HashMap::new(),
            xml_names: Vec::new(),
            xml_name_index: HashMap::new(),
            atoms: Interner::new(),
            quirks: QuirksMode::NoQuirks,
            free: None,
        };
        doc.alloc(NodeData::Document);
        doc
    }

    /// The document node.
    pub fn root(&self) -> NodeId {
        NodeId::from_index(0)
    }

    pub fn quirks_mode(&self) -> QuirksMode {
        self.quirks
    }

    pub fn set_quirks_mode(&mut self, mode: QuirksMode) {
        self.quirks = mode;
    }

    // ----- names -----

    /// Interns a name in this document.
    pub fn intern(&mut self, name: &str) -> Atom {
        self.atoms.intern(name)
    }

    /// The atom for a name, if this document already knows it.
    pub fn lookup_atom(&self, name: &str) -> Option<Atom> {
        self.atoms.get(name)
    }

    /// The name behind an atom.
    pub fn atom_str(&self, atom: Atom) -> &str {
        self.atoms.resolve(atom)
    }

    // ----- node storage -----

    /// The node with this id. An id that is not one of this document's (it
    /// came from another, larger document) reads as a destroyed node.
    fn node(&self, id: NodeId) -> &Node {
        self.nodes.get(id.index()).unwrap_or(&NO_NODE)
    }

    /// As [`node`](Self::node), for writing: what is written through an id
    /// that is not this document's lands in a node nobody reads.
    fn node_mut(&mut self, id: NodeId) -> &mut Node {
        match self.nodes.get_mut(id.index()) {
            Some(node) => node,
            None => {
                self.scratch = NO_NODE;
                &mut self.scratch
            }
        }
    }

    fn alloc(&mut self, data: NodeData) -> NodeId {
        let node = Node {
            parent: None,
            first_child: None,
            last_child: None,
            prev_sibling: None,
            next_sibling: None,
            data,
        };
        if let Some(id) = self.free {
            self.free = self.node(id).next_sibling;
            *self.node_mut(id) = node;
            return id;
        }
        self.nodes.push(node);
        NodeId::from_index(self.nodes.len() - 1)
    }

    /// Copies `s` into the string buffer. The buffer holds at most 4 GiB;
    /// beyond that the string is dropped.
    fn alloc_str(&mut self, s: &str) -> StrRef {
        let empty = StrRef { start: 0, len: 0 };
        let (Ok(start), Ok(len)) = (u32::try_from(self.text.len()), u32::try_from(s.len())) else {
            return empty;
        };
        if start.checked_add(len).is_none() {
            return empty;
        }
        self.text.push_str(s);
        StrRef { start, len }
    }

    fn str_ref(&self, r: StrRef) -> &str {
        let start = r.start as usize;
        self.text.get(start..start + r.len as usize).unwrap_or("")
    }

    /// Number of node slots, including destroyed ones.
    pub fn node_count(&self) -> usize {
        self.nodes.len()
    }

    /// Approximate heap bytes held by the document.
    pub fn heap_bytes(&self) -> usize {
        self.nodes.capacity() * size_of::<Node>()
            + self.text.capacity()
            + self.owned_text.iter().map(String::capacity).sum::<usize>()
            + self.attrs.capacity() * size_of::<Attribute>()
            + self
                .owned_attrs
                .iter()
                .map(|v| v.capacity() * size_of::<Attribute>())
                .sum::<usize>()
            + self.doctypes.capacity() * size_of::<Doctype>()
            + self.pis.capacity() * size_of::<ProcessingInstruction>()
            + self.templates.capacity() * size_of::<(NodeId, NodeId)>()
            + self.xml_elements.capacity() * size_of::<(NodeId, XmlElementName)>()
            + self.xml_names.capacity() * size_of::<(Atom, Atom)>()
            + self.xml_name_index.capacity() * size_of::<((Atom, Atom), u16)>()
            + self.atoms.heap_bytes()
    }

    // ----- creating nodes -----

    /// Creates a detached element without attributes.
    pub fn create_element(&mut self, ns: Namespace, name: Atom) -> NodeId {
        self.alloc(NodeData::Element {
            ns,
            attr_len: 0,
            name,
            attr_start: 0,
        })
    }

    /// Creates a detached element without attributes from what an XML
    /// parser knows of it: the namespace URI (`""` for no namespace), the
    /// prefix (`""` for none) and the local name.
    ///
    /// An element in the HTML, MathML or SVG namespace is the same element
    /// [`create_element`](Self::create_element) makes, with its prefix
    /// remembered. For any other namespace, and for none,
    /// [`known_namespace`](Self::known_namespace) is `None`,
    /// [`is_element`](Self::is_element) is false for every namespace, and
    /// [`namespace_uri`](Self::namespace_uri) gives the URI.
    /// [`element_name`](Self::element_name) still returns the local name,
    /// with a placeholder for the namespace.
    pub fn create_element_ns(&mut self, namespace_uri: &str, prefix: &str, local: Atom) -> NodeId {
        let known = Namespace::from_uri(namespace_uri);
        let element = self.create_element(known.unwrap_or(PLACEHOLDER_NAMESPACE), local);
        if known.is_none() || !prefix.is_empty() {
            let name = XmlElementName {
                other_ns: match known {
                    Some(_) => None,
                    None => Some(self.intern(namespace_uri)),
                },
                prefix: self.intern(prefix),
            };
            self.xml_elements.insert(element, name);
        }
        element
    }

    /// Creates a detached text node.
    pub fn create_text(&mut self, data: &str) -> NodeId {
        let r = self.alloc_str(data);
        self.alloc(NodeData::Text {
            start: r.start,
            len: r.len,
        })
    }

    /// Creates a detached comment node.
    pub fn create_comment(&mut self, data: &str) -> NodeId {
        let r = self.alloc_str(data);
        self.alloc(NodeData::Comment {
            start: r.start,
            len: r.len,
        })
    }

    /// Creates a detached document type node.
    pub fn create_doctype(&mut self, name: &str, public_id: &str, system_id: &str) -> NodeId {
        let index = u32::try_from(self.doctypes.len()).unwrap_or(u32::MAX);
        self.doctypes.push(Doctype {
            name: name.into(),
            public_id: public_id.into(),
            system_id: system_id.into(),
        });
        self.alloc(NodeData::Doctype(index))
    }

    /// Creates a detached processing instruction node.
    pub fn create_processing_instruction(&mut self, target: &str, data: &str) -> NodeId {
        let index = u32::try_from(self.pis.len()).unwrap_or(u32::MAX);
        self.pis.push(ProcessingInstruction {
            target: target.into(),
            data: data.into(),
        });
        self.alloc(NodeData::ProcessingInstruction(index))
    }

    /// Creates a detached document fragment.
    pub fn create_fragment(&mut self) -> NodeId {
        self.alloc(NodeData::DocumentFragment)
    }

    /// Creates a detached element with the same name and attributes as
    /// `element` (no children, no template contents). Returns a plain
    /// fragment-less copy; `None` if `element` is not an element.
    pub fn clone_element_shallow(&mut self, element: NodeId) -> Option<NodeId> {
        let NodeData::Element { ns, name, .. } = self.node(element).data else {
            return None;
        };
        let copy = self.create_element(ns, name);
        if let Some(xml_name) = self.xml_elements.get(&element).copied() {
            self.xml_elements.insert(copy, xml_name);
        }
        let (from, len) = self.attr_span(element);
        if len > 0
            && let Ok(start) = u32::try_from(self.attrs.len())
            && start.checked_add(len as u32).is_some()
        {
            // The source list is a span of the shared vector: copy the span.
            self.attrs.extend_from_within(from..from + len);
            if let NodeData::Element {
                attr_len,
                attr_start,
                ..
            } = &mut self.node_mut(copy).data
            {
                *attr_start = start;
                *attr_len = len as u16;
            }
        } else if !self.attributes(element).is_empty() {
            let list = self.attributes(element).to_vec();
            self.set_owned_attrs(copy, list);
        }
        Some(copy)
    }

    /// Copies a span of the string buffer to its end.
    fn copy_str(&mut self, r: StrRef) -> StrRef {
        let empty = StrRef { start: 0, len: 0 };
        let from = r.start as usize;
        let to = from + r.len as usize;
        let Ok(start) = u32::try_from(self.text.len()) else {
            return empty;
        };
        if start.checked_add(r.len).is_none() || self.text.get(from..to).is_none() {
            return empty;
        }
        self.text.extend_from_within(from..to);
        StrRef { start, len: r.len }
    }

    /// A detached copy of one node, without its children.
    fn clone_node_shallow(&mut self, id: NodeId) -> Option<NodeId> {
        match self.node(id).data {
            NodeData::Element { .. } => self.clone_element_shallow(id),
            NodeData::Text { start, len } => {
                let r = self.copy_str(StrRef { start, len });
                Some(self.alloc(NodeData::Text {
                    start: r.start,
                    len: r.len,
                }))
            }
            NodeData::TextOwned(_) => {
                let data = self.text(id).unwrap_or("").to_owned();
                Some(self.create_text(&data))
            }
            NodeData::Comment { start, len } => {
                let r = self.copy_str(StrRef { start, len });
                Some(self.alloc(NodeData::Comment {
                    start: r.start,
                    len: r.len,
                }))
            }
            NodeData::Doctype(index) => {
                let data = self.doctypes.get(index as usize).cloned()?;
                let index = u32::try_from(self.doctypes.len()).unwrap_or(u32::MAX);
                self.doctypes.push(data);
                Some(self.alloc(NodeData::Doctype(index)))
            }
            NodeData::ProcessingInstruction(index) => {
                let data = self.pis.get(index as usize).cloned()?;
                let index = u32::try_from(self.pis.len()).unwrap_or(u32::MAX);
                self.pis.push(data);
                Some(self.alloc(NodeData::ProcessingInstruction(index)))
            }
            NodeData::DocumentFragment => Some(self.create_fragment()),
            NodeData::Document | NodeData::Free => None,
        }
    }

    /// "Clone a node" with its subtree: a detached deep copy of `root`,
    /// template contents included. `None` for the document node itself.
    pub fn clone_subtree(&mut self, root: NodeId) -> Option<NodeId> {
        let root_copy = self.clone_node_shallow(root)?;
        // (source, copy) pairs whose children are still to be copied.
        let mut work = vec![(root, root_copy)];
        while let Some((source, copy)) = work.pop() {
            if let Some(contents) = self.template_contents(source) {
                let contents_copy = self.create_fragment();
                self.set_template_contents(copy, contents_copy);
                work.push((contents, contents_copy));
            }
            let mut child = self.node(source).first_child;
            while let Some(c) = child {
                child = self.node(c).next_sibling;
                let Some(child_copy) = self.clone_node_shallow(c) else {
                    continue;
                };
                self.append_child(copy, child_copy);
                if self.node(c).first_child.is_some() || self.templates.contains_key(&c) {
                    work.push((c, child_copy));
                }
            }
        }
        Some(root_copy)
    }

    // ----- destroying nodes -----

    /// Returns a node's slot to the document for reuse. The node is detached
    /// first and its children are left parentless. The caller must not use
    /// `id` (or any copy of it) afterwards: the next node created may get
    /// the same id. The document node itself is never destroyed.
    pub fn destroy_node(&mut self, id: NodeId) {
        if id == self.root() || matches!(self.node(id).data, NodeData::Free) {
            return;
        }
        self.detach(id);
        let mut child = self.node(id).first_child;
        while let Some(c) = child {
            child = self.node(c).next_sibling;
            let n = self.node_mut(c);
            n.parent = None;
            n.prev_sibling = None;
            n.next_sibling = None;
        }
        self.templates.remove(&id);
        self.xml_elements.remove(&id);
        let free = self.free;
        *self.node_mut(id) = Node {
            parent: None,
            first_child: None,
            last_child: None,
            prev_sibling: None,
            next_sibling: free,
            data: NodeData::Free,
        };
        self.free = Some(id);
    }

    /// Detaches `root` and destroys it together with everything below it
    /// (template contents included). The same caution as for
    /// [`destroy_node`](Self::destroy_node) applies to every id in the
    /// subtree.
    pub fn destroy_subtree(&mut self, root: NodeId) {
        if root == self.root() {
            return;
        }
        self.detach(root);
        let mut work = vec![root];
        while let Some(id) = work.pop() {
            if let Some(contents) = self.template_contents(id) {
                work.push(contents);
            }
            let mut child = self.node(id).first_child;
            while let Some(c) = child {
                child = self.node(c).next_sibling;
                work.push(c);
            }
            self.destroy_node(id);
        }
    }

    // ----- reading nodes -----

    /// What kind of node `id` is. A destroyed node reads as an empty
    /// comment.
    pub fn kind(&self, id: NodeId) -> NodeKind {
        match self.node(id).data {
            NodeData::Document => NodeKind::Document,
            NodeData::DocumentFragment => NodeKind::DocumentFragment,
            NodeData::Doctype(_) => NodeKind::Doctype,
            NodeData::Element { .. } => NodeKind::Element,
            NodeData::Text { .. } | NodeData::TextOwned(_) => NodeKind::Text,
            NodeData::Comment { .. } | NodeData::Free => NodeKind::Comment,
            NodeData::ProcessingInstruction(_) => NodeKind::ProcessingInstruction,
        }
    }

    pub fn parent(&self, id: NodeId) -> Option<NodeId> {
        self.node(id).parent
    }

    pub fn first_child(&self, id: NodeId) -> Option<NodeId> {
        self.node(id).first_child
    }

    pub fn last_child(&self, id: NodeId) -> Option<NodeId> {
        self.node(id).last_child
    }

    pub fn prev_sibling(&self, id: NodeId) -> Option<NodeId> {
        self.node(id).prev_sibling
    }

    pub fn next_sibling(&self, id: NodeId) -> Option<NodeId> {
        self.node(id).next_sibling
    }

    /// The children of a node, first to last.
    pub fn children(&self, id: NodeId) -> Children<'_> {
        Children {
            doc: self,
            next: self.node(id).first_child,
        }
    }

    /// Namespace and local name, if `id` is an element.
    pub fn element_name(&self, id: NodeId) -> Option<ElementName> {
        match self.node(id).data {
            NodeData::Element { ns, name, .. } => Some(ElementName { ns, local: name }),
            _ => None,
        }
    }

    /// True if `id` is an element with this namespace and local name.
    pub fn is_element(&self, id: NodeId, ns: Namespace, local: Atom) -> bool {
        matches!(self.node(id).data, NodeData::Element { ns: n, name, .. } if n == ns && name == local)
            && self.other_namespace(id).is_none()
    }

    /// The namespace URI of an element that is in none of the three
    /// namespaces of [`Namespace`]; the empty atom when it is in no
    /// namespace at all.
    fn other_namespace(&self, id: NodeId) -> Option<Atom> {
        if self.xml_elements.is_empty() {
            return None;
        }
        self.xml_elements.get(&id).and_then(|name| name.other_ns)
    }

    /// The namespace of an element, if it is the HTML, MathML or SVG
    /// namespace. `None` for an element of an XML document that is in
    /// another namespace or in none, and for a node that is not an element.
    pub fn known_namespace(&self, id: NodeId) -> Option<Namespace> {
        match self.node(id).data {
            NodeData::Element { ns, .. } if self.other_namespace(id).is_none() => Some(ns),
            _ => None,
        }
    }

    /// The namespace URI of an element. `None` for an element in no
    /// namespace and for a node that is not an element.
    pub fn namespace_uri(&self, id: NodeId) -> Option<&str> {
        let NodeData::Element { ns, .. } = self.node(id).data else {
            return None;
        };
        match self.other_namespace(id) {
            None => Some(ns.uri()),
            Some(uri) if uri == atom::EMPTY => None,
            Some(uri) => Some(self.atom_str(uri)),
        }
    }

    /// The namespace prefix an XML document gave an element (`svg` for
    /// `<svg:rect>`). Elements made by the HTML parser have none.
    pub fn element_prefix(&self, id: NodeId) -> Option<&str> {
        if self.xml_elements.is_empty() {
            return None;
        }
        let prefix = self.xml_elements.get(&id)?.prefix;
        (prefix != atom::EMPTY).then(|| self.atom_str(prefix))
    }

    /// True if `id` is an HTML element with this local name.
    pub fn is_html_element(&self, id: NodeId, local: Atom) -> bool {
        self.is_element(id, Namespace::Html, local)
    }

    /// The data of a text node.
    pub fn text(&self, id: NodeId) -> Option<&str> {
        match self.node(id).data {
            NodeData::Text { start, len } => Some(self.str_ref(StrRef { start, len })),
            NodeData::TextOwned(index) => Some(
                self.owned_text
                    .get(index as usize)
                    .map_or("", String::as_str),
            ),
            _ => None,
        }
    }

    /// The data of a comment node.
    pub fn comment(&self, id: NodeId) -> Option<&str> {
        match self.node(id).data {
            NodeData::Comment { start, len } => Some(self.str_ref(StrRef { start, len })),
            _ => None,
        }
    }

    /// The data of a document type node.
    pub fn doctype(&self, id: NodeId) -> Option<&Doctype> {
        match self.node(id).data {
            NodeData::Doctype(index) => self.doctypes.get(index as usize),
            _ => None,
        }
    }

    /// The data of a processing instruction node.
    pub fn processing_instruction(&self, id: NodeId) -> Option<&ProcessingInstruction> {
        match self.node(id).data {
            NodeData::ProcessingInstruction(index) => self.pis.get(index as usize),
            _ => None,
        }
    }

    // ----- attributes -----

    /// `(start, len)` of an element's attributes in the shared vector; (0, 0)
    /// for owned lists and non-elements.
    fn attr_span(&self, id: NodeId) -> (usize, usize) {
        match self.node(id).data {
            NodeData::Element {
                attr_len,
                attr_start,
                ..
            } if attr_len != OWNED_ATTRS => (attr_start as usize, attr_len as usize),
            _ => (0, 0),
        }
    }

    /// The attributes of an element, in source order. Empty for other nodes.
    pub fn attributes(&self, id: NodeId) -> &[Attribute] {
        match self.node(id).data {
            NodeData::Element {
                attr_len,
                attr_start,
                ..
            } => {
                if attr_len == OWNED_ATTRS {
                    self.owned_attrs
                        .get(attr_start as usize)
                        .map_or(&[], Vec::as_slice)
                } else {
                    let start = attr_start as usize;
                    self.attrs
                        .get(start..start + attr_len as usize)
                        .unwrap_or(&[])
                }
            }
            _ => &[],
        }
    }

    /// The value of an attribute obtained from [`attributes`](Self::attributes).
    pub fn attr_value(&self, attr: &Attribute) -> &str {
        self.str_ref(attr.value)
    }

    /// `(namespace URI, prefix)` of an attribute that needed more than the
    /// two enums can say.
    fn attr_xml_name(&self, attr: &Attribute) -> Option<(Atom, Atom)> {
        let index = usize::from(attr.xml_name).checked_sub(1)?;
        self.xml_names.get(index).copied()
    }

    /// The namespace URI of an attribute, whatever the namespace. `None`
    /// for an attribute in no namespace.
    pub fn attr_namespace_uri(&self, attr: &Attribute) -> Option<&str> {
        match attr.ns {
            AttrNamespace::Other => self.attr_xml_name(attr).map(|(ns, _)| self.atom_str(ns)),
            known => known.uri(),
        }
    }

    /// The namespace prefix of an attribute, whatever the prefix.
    pub fn attr_prefix(&self, attr: &Attribute) -> Option<&str> {
        match attr.prefix {
            AttrPrefix::Other => self
                .attr_xml_name(attr)
                .map(|(_, prefix)| self.atom_str(prefix)),
            known => known.as_str(),
        }
    }

    /// The value of the attribute without a namespace called `name`.
    pub fn attribute(&self, id: NodeId, name: Atom) -> Option<&str> {
        self.attributes(id)
            .iter()
            .find(|a| a.name == name && a.ns == AttrNamespace::None)
            .map(|a| self.str_ref(a.value))
    }

    /// True if the element has an attribute without a namespace called `name`.
    pub fn has_attribute(&self, id: NodeId, name: Atom) -> bool {
        self.attributes(id)
            .iter()
            .any(|a| a.name == name && a.ns == AttrNamespace::None)
    }

    fn set_owned_attrs(&mut self, id: NodeId, list: Vec<Attribute>) {
        let Ok(index) = u32::try_from(self.owned_attrs.len()) else {
            return;
        };
        self.owned_attrs.push(list);
        if let NodeData::Element {
            attr_len,
            attr_start,
            ..
        } = &mut self.node_mut(id).data
        {
            *attr_len = OWNED_ATTRS;
            *attr_start = index;
        }
    }

    /// Appends an attribute to an element without looking for an existing
    /// one of the same name. Does nothing if `id` is not an element.
    pub fn push_attribute(
        &mut self,
        id: NodeId,
        ns: AttrNamespace,
        prefix: AttrPrefix,
        name: Atom,
        value: &str,
    ) {
        // `Other` says "ask the document", and there is nothing to ask
        // about here: use `push_attribute_ns` for such attributes.
        let ns = match ns {
            AttrNamespace::Other => AttrNamespace::None,
            known => known,
        };
        let prefix = match prefix {
            AttrPrefix::Other => AttrPrefix::None,
            known => known,
        };
        self.push_attribute_raw(id, ns, prefix, 0, name, value);
    }

    /// Appends an attribute from what an XML parser knows of it: the
    /// namespace URI (`""` for no namespace), the prefix (`""` for none)
    /// and the local name. Like [`push_attribute`](Self::push_attribute),
    /// it does not look for an existing attribute of the same name.
    ///
    /// The XLink, XML and XMLNS namespaces and their usual prefixes become
    /// the corresponding [`AttrNamespace`] and [`AttrPrefix`]; anything else
    /// is [`AttrNamespace::Other`] or [`AttrPrefix::Other`], read back with
    /// [`attr_namespace_uri`](Self::attr_namespace_uri) and
    /// [`attr_prefix`](Self::attr_prefix).
    pub fn push_attribute_ns(
        &mut self,
        id: NodeId,
        namespace_uri: &str,
        prefix: &str,
        local: Atom,
        value: &str,
    ) {
        let ns = match namespace_uri {
            "" => AttrNamespace::None,
            "http://www.w3.org/1999/xlink" => AttrNamespace::XLink,
            "http://www.w3.org/XML/1998/namespace" => AttrNamespace::Xml,
            "http://www.w3.org/2000/xmlns/" => AttrNamespace::Xmlns,
            _ => AttrNamespace::Other,
        };
        let known_prefix = match prefix {
            "" => AttrPrefix::None,
            "xlink" => AttrPrefix::XLink,
            "xml" => AttrPrefix::Xml,
            "xmlns" => AttrPrefix::Xmlns,
            _ => AttrPrefix::Other,
        };
        if ns != AttrNamespace::Other && known_prefix != AttrPrefix::Other {
            self.push_attribute_raw(id, ns, known_prefix, 0, local, value);
            return;
        }
        let key = (self.intern(namespace_uri), self.intern(prefix));
        let index = match self.xml_name_index.get(&key) {
            Some(&index) => index,
            None => match u16::try_from(self.xml_names.len() + 1) {
                Ok(index) => {
                    self.xml_names.push(key);
                    self.xml_name_index.insert(key, index);
                    index
                }
                // More than 65,535 different (namespace, prefix) pairs in
                // one document: keep the attribute under its qualified
                // name, in no namespace, as the HTML parser would.
                Err(_) => {
                    let separator = if prefix.is_empty() { "" } else { ":" };
                    let qualified =
                        self.intern(&format!("{prefix}{separator}{}", self.atom_str(local)));
                    self.push_attribute_raw(
                        id,
                        AttrNamespace::None,
                        AttrPrefix::None,
                        0,
                        qualified,
                        value,
                    );
                    return;
                }
            },
        };
        self.push_attribute_raw(id, ns, known_prefix, index, local, value);
    }

    fn push_attribute_raw(
        &mut self,
        id: NodeId,
        ns: AttrNamespace,
        prefix: AttrPrefix,
        xml_name: u16,
        name: Atom,
        value: &str,
    ) {
        let NodeData::Element {
            attr_len,
            attr_start,
            ..
        } = self.node(id).data
        else {
            return;
        };
        let value = self.alloc_str(value);
        let attr = Attribute {
            name,
            ns,
            prefix,
            xml_name,
            value,
        };
        if attr_len == OWNED_ATTRS {
            if let Some(list) = self.owned_attrs.get_mut(attr_start as usize) {
                list.push(attr);
            }
            return;
        }
        let len = attr_len as usize;
        let start = if len == 0 {
            self.attrs.len()
        } else {
            attr_start as usize
        };
        // The list can grow in place only while it is the last one written.
        if start + len == self.attrs.len()
            && attr_len < OWNED_ATTRS - 1
            && let Ok(start32) = u32::try_from(start)
            && self.attrs.len() < u32::MAX as usize
        {
            self.attrs.push(attr);
            if let NodeData::Element {
                attr_len,
                attr_start,
                ..
            } = &mut self.node_mut(id).data
            {
                *attr_start = start32;
                *attr_len += 1;
            }
            return;
        }
        let mut list = Vec::with_capacity(len + 4);
        list.extend_from_slice(self.attributes(id));
        list.push(attr);
        self.set_owned_attrs(id, list);
    }

    /// Sets the attribute without a namespace called `name`, replacing its
    /// value if the element already has it.
    pub fn set_attribute(&mut self, id: NodeId, name: Atom, value: &str) {
        let NodeData::Element {
            attr_len,
            attr_start,
            ..
        } = self.node(id).data
        else {
            return;
        };
        let position = self
            .attributes(id)
            .iter()
            .position(|a| a.name == name && a.ns == AttrNamespace::None);
        let Some(position) = position else {
            self.push_attribute(id, AttrNamespace::None, AttrPrefix::None, name, value);
            return;
        };
        let value = self.alloc_str(value);
        let slot = if attr_len == OWNED_ATTRS {
            self.owned_attrs
                .get_mut(attr_start as usize)
                .and_then(|list| list.get_mut(position))
        } else {
            self.attrs.get_mut(attr_start as usize + position)
        };
        if let Some(slot) = slot {
            slot.value = value;
        }
    }

    // ----- template contents -----

    /// The template contents fragment of a `template` element.
    pub fn template_contents(&self, id: NodeId) -> Option<NodeId> {
        self.templates.get(&id).copied()
    }

    /// Associates a fragment with a `template` element as its contents.
    pub fn set_template_contents(&mut self, template: NodeId, contents: NodeId) {
        self.templates.insert(template, contents);
    }

    // ----- changing the tree -----

    /// Removes a node from its parent. The node keeps its children.
    pub fn detach(&mut self, id: NodeId) {
        let Node {
            parent,
            prev_sibling,
            next_sibling,
            ..
        } = *self.node(id);
        let Some(parent) = parent else {
            return;
        };
        match prev_sibling {
            Some(prev) => self.node_mut(prev).next_sibling = next_sibling,
            None => self.node_mut(parent).first_child = next_sibling,
        }
        match next_sibling {
            Some(next) => self.node_mut(next).prev_sibling = prev_sibling,
            None => self.node_mut(parent).last_child = prev_sibling,
        }
        let n = self.node_mut(id);
        n.parent = None;
        n.prev_sibling = None;
        n.next_sibling = None;
    }

    /// Appends `child` as the last child of `parent`, removing it from its
    /// current parent first.
    ///
    /// The caller must not make a node its own descendant; the tree would
    /// stop being a tree.
    pub fn append_child(&mut self, parent: NodeId, child: NodeId) {
        self.insert_before(parent, child, None);
    }

    /// Inserts `child` into `parent` before `reference`, or as the last
    /// child when `reference` is `None` or is not a child of `parent`.
    /// `child` is removed from its current parent first.
    pub fn insert_before(&mut self, parent: NodeId, child: NodeId, reference: Option<NodeId>) {
        if child == parent || reference == Some(child) {
            return;
        }
        self.detach(child);
        let reference = reference.filter(|r| self.node(*r).parent == Some(parent));
        let prev = match reference {
            Some(r) => self.node(r).prev_sibling,
            None => self.node(parent).last_child,
        };
        {
            let n = self.node_mut(child);
            n.parent = Some(parent);
            n.prev_sibling = prev;
            n.next_sibling = reference;
        }
        match prev {
            Some(p) => self.node_mut(p).next_sibling = Some(child),
            None => self.node_mut(parent).first_child = Some(child),
        }
        match reference {
            Some(r) => self.node_mut(r).prev_sibling = Some(child),
            None => self.node_mut(parent).last_child = Some(child),
        }
    }

    /// Moves every child of `from` to the end of `to`'s children, in order.
    pub fn reparent_children(&mut self, from: NodeId, to: NodeId) {
        if from == to {
            return;
        }
        let Some(first) = self.node(from).first_child else {
            return;
        };
        let last = self.node(from).last_child;
        let mut child = Some(first);
        while let Some(c) = child {
            let n = self.node_mut(c);
            n.parent = Some(to);
            child = n.next_sibling;
        }
        {
            let n = self.node_mut(from);
            n.first_child = None;
            n.last_child = None;
        }
        let old_last = self.node(to).last_child;
        self.node_mut(first).prev_sibling = old_last;
        match old_last {
            Some(l) => self.node_mut(l).next_sibling = Some(first),
            None => self.node_mut(to).first_child = Some(first),
        }
        self.node_mut(to).last_child = last;
    }

    /// Inserts character data into `parent` before `reference` (or at the
    /// end): appended to the text node just before that position if there
    /// is one, otherwise as a new text node.
    pub fn insert_text(&mut self, parent: NodeId, reference: Option<NodeId>, data: &str) {
        if data.is_empty() {
            return;
        }
        let reference = reference.filter(|r| self.node(*r).parent == Some(parent));
        let prev = match reference {
            Some(r) => self.node(r).prev_sibling,
            None => self.node(parent).last_child,
        };
        if let Some(prev) = prev
            && self.append_to_text(prev, data)
        {
            return;
        }
        let text = self.create_text(data);
        self.insert_before(parent, text, reference);
    }

    /// Appends to a text node's data. Returns false if `id` is not a text
    /// node.
    pub fn append_to_text(&mut self, id: NodeId, data: &str) -> bool {
        match self.node(id).data {
            NodeData::Text { start, len } => {
                let end = start as usize + len as usize;
                let grown = u32::try_from(data.len())
                    .ok()
                    .and_then(|add| len.checked_add(add))
                    .filter(|new_len| start.checked_add(*new_len).is_some());
                if end == self.text.len()
                    && let Some(new_len) = grown
                {
                    // Still the last thing in the buffer: grow in place.
                    self.text.push_str(data);
                    self.node_mut(id).data = NodeData::Text {
                        start,
                        len: new_len,
                    };
                } else {
                    // Something was written behind it. Give the node its own
                    // string so repeated appends stay linear.
                    let old = self.str_ref(StrRef { start, len });
                    let mut owned = String::with_capacity((old.len() + data.len()) * 2);
                    owned.push_str(old);
                    owned.push_str(data);
                    if let Ok(index) = u32::try_from(self.owned_text.len()) {
                        self.owned_text.push(owned);
                        self.node_mut(id).data = NodeData::TextOwned(index);
                    }
                }
                true
            }
            NodeData::TextOwned(index) => {
                if let Some(owned) = self.owned_text.get_mut(index as usize) {
                    owned.push_str(data);
                }
                true
            }
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes() {
        assert_eq!(size_of::<Node>(), 32);
        assert_eq!(size_of::<Option<NodeId>>(), 4);
        assert_eq!(size_of::<Attribute>(), 16);
        assert_eq!(size_of::<Atom>(), 4);
    }

    fn names(doc: &Document, parent: NodeId) -> Vec<String> {
        doc.children(parent)
            .map(|c| match doc.element_name(c) {
                Some(n) => doc.atom_str(n.local).to_string(),
                None => format!("{:?}", doc.kind(c)),
            })
            .collect()
    }

    #[test]
    fn append_insert_detach() {
        let mut doc = Document::new();
        let root = doc.root();
        let a = doc.create_element(Namespace::Html, atom::A);
        let b = doc.create_element(Namespace::Html, atom::B);
        let i = doc.create_element(Namespace::Html, atom::I);
        doc.append_child(root, a);
        doc.append_child(root, i);
        doc.insert_before(root, b, Some(i));
        assert_eq!(names(&doc, root), ["a", "b", "i"]);
        assert_eq!(doc.parent(b), Some(root));
        assert_eq!(doc.prev_sibling(b), Some(a));
        assert_eq!(doc.next_sibling(b), Some(i));
        assert_eq!(doc.first_child(root), Some(a));
        assert_eq!(doc.last_child(root), Some(i));

        doc.detach(b);
        assert_eq!(names(&doc, root), ["a", "i"]);
        assert_eq!(doc.parent(b), None);
        assert_eq!(doc.next_sibling(a), Some(i));
        assert_eq!(doc.prev_sibling(i), Some(a));

        // Moving a node that already has a parent.
        doc.append_child(a, i);
        assert_eq!(names(&doc, root), ["a"]);
        assert_eq!(names(&doc, a), ["i"]);
        assert_eq!(doc.last_child(root), Some(a));

        // A reference that is not a child of the parent means "append".
        doc.insert_before(root, b, Some(i));
        assert_eq!(names(&doc, root), ["a", "b"]);

        doc.detach(a);
        doc.detach(b);
        assert_eq!(doc.first_child(root), None);
        assert_eq!(doc.last_child(root), None);
    }

    #[test]
    fn reparent_children_moves_all() {
        let mut doc = Document::new();
        let from = doc.create_element(Namespace::Html, atom::DIV);
        let to = doc.create_element(Namespace::Html, atom::P);
        let kept = doc.create_element(Namespace::Html, atom::A);
        doc.append_child(to, kept);
        for name in [atom::B, atom::I, atom::U] {
            let c = doc.create_element(Namespace::Html, name);
            doc.append_child(from, c);
        }
        doc.reparent_children(from, to);
        assert_eq!(names(&doc, to), ["a", "b", "i", "u"]);
        assert_eq!(doc.first_child(from), None);
        assert_eq!(doc.last_child(from), None);
        for c in doc.children(to) {
            assert_eq!(doc.parent(c), Some(to));
        }
        let back: Vec<NodeId> = {
            let mut v = Vec::new();
            let mut n = doc.last_child(to);
            while let Some(id) = n {
                v.push(id);
                n = doc.prev_sibling(id);
            }
            v
        };
        assert_eq!(back.len(), 4);
        doc.reparent_children(from, to); // nothing to move
        assert_eq!(names(&doc, to), ["a", "b", "i", "u"]);
    }

    #[test]
    fn text_merges_with_adjacent_text() {
        let mut doc = Document::new();
        let p = doc.create_element(Namespace::Html, atom::P);
        doc.insert_text(p, None, "one");
        doc.insert_text(p, None, " two");
        assert_eq!(doc.children(p).count(), 1);
        let t = doc.first_child(p).unwrap();
        assert_eq!(doc.text(t), Some("one two"));

        // Write something behind the text, then append again.
        let c = doc.create_comment("in the way");
        doc.insert_text(p, None, " three");
        doc.insert_text(p, None, " four");
        assert_eq!(doc.text(t), Some("one two three four"));
        assert_eq!(doc.comment(c), Some("in the way"));

        // Text before a reference node merges with the node before it.
        let b = doc.create_element(Namespace::Html, atom::B);
        doc.append_child(p, b);
        doc.insert_text(p, Some(b), "!");
        assert_eq!(doc.text(t), Some("one two three four!"));
        doc.insert_text(p, None, "after");
        assert_eq!(doc.children(p).count(), 3);
        assert_eq!(doc.text(doc.last_child(p).unwrap()), Some("after"));
        doc.insert_text(p, None, "");
        assert_eq!(doc.children(p).count(), 3);
    }

    #[test]
    fn attributes_grow_in_place_or_move() {
        let mut doc = Document::new();
        let a = doc.create_element(Namespace::Html, atom::A);
        doc.push_attribute(a, AttrNamespace::None, AttrPrefix::None, atom::HREF, "x");
        doc.push_attribute(a, AttrNamespace::None, AttrPrefix::None, atom::ID, "y");
        let b = doc.create_element(Namespace::Html, atom::B);
        doc.push_attribute(b, AttrNamespace::None, AttrPrefix::None, atom::CLASS, "c");
        // `a` is no longer last in the shared vector.
        doc.push_attribute(a, AttrNamespace::None, AttrPrefix::None, atom::TITLE, "z");
        doc.push_attribute(a, AttrNamespace::XLink, AttrPrefix::XLink, atom::HREF, "w");
        assert_eq!(doc.attributes(a).len(), 4);
        assert_eq!(doc.attribute(a, atom::HREF), Some("x"));
        assert_eq!(doc.attribute(a, atom::ID), Some("y"));
        assert_eq!(doc.attribute(a, atom::TITLE), Some("z"));
        assert_eq!(doc.attribute(b, atom::CLASS), Some("c"));
        assert!(!doc.has_attribute(b, atom::HREF));

        doc.set_attribute(a, atom::ID, "new");
        doc.set_attribute(b, atom::CLASS, "d");
        doc.set_attribute(b, atom::LANG, "en");
        assert_eq!(doc.attribute(a, atom::ID), Some("new"));
        assert_eq!(doc.attribute(b, atom::CLASS), Some("d"));
        assert_eq!(doc.attribute(b, atom::LANG), Some("en"));
        assert_eq!(doc.attributes(a).len(), 4);

        let copy = doc.clone_element_shallow(a).unwrap();
        assert_eq!(doc.attributes(copy).len(), 4);
        assert_eq!(doc.attribute(copy, atom::ID), Some("new"));
        let copy_b = doc.clone_element_shallow(b).unwrap();
        assert_eq!(doc.attribute(copy_b, atom::LANG), Some("en"));
        assert!(doc.is_html_element(copy_b, atom::B));
    }

    #[test]
    fn many_attributes() {
        let mut doc = Document::new();
        let a = doc.create_element(Namespace::Html, atom::A);
        for i in 0..70_000 {
            let name = doc.intern(&format!("data-{i}"));
            doc.push_attribute(a, AttrNamespace::None, AttrPrefix::None, name, "v");
        }
        assert_eq!(doc.attributes(a).len(), 70_000);
        let last = doc.intern("data-69999");
        assert_eq!(doc.attribute(a, last), Some("v"));
        let copy = doc.clone_element_shallow(a).unwrap();
        assert_eq!(doc.attributes(copy).len(), 70_000);
    }

    #[test]
    fn destroyed_nodes_are_reused() {
        let mut doc = Document::new();
        let a = doc.create_element(Namespace::Html, atom::A);
        let child = doc.create_element(Namespace::Html, atom::B);
        doc.append_child(doc.root(), a);
        doc.append_child(a, child);
        let before = doc.node_count();
        doc.destroy_node(a);
        assert_eq!(doc.first_child(doc.root()), None);
        assert_eq!(doc.parent(child), None);
        let again = doc.create_text("x");
        assert_eq!(again, a);
        assert_eq!(doc.node_count(), before);
        doc.destroy_node(doc.root());
        assert_eq!(doc.kind(doc.root()), NodeKind::Document);
    }

    #[test]
    fn other_node_kinds() {
        let mut doc = Document::new();
        let dt = doc.create_doctype("html", "", "about:legacy-compat");
        let pi = doc.create_processing_instruction("target", "data");
        let frag = doc.create_fragment();
        let tpl = doc.create_element(Namespace::Html, atom::TEMPLATE);
        doc.set_template_contents(tpl, frag);
        assert_eq!(doc.kind(dt), NodeKind::Doctype);
        assert_eq!(&*doc.doctype(dt).unwrap().system_id, "about:legacy-compat");
        assert_eq!(&*doc.processing_instruction(pi).unwrap().target, "target");
        assert_eq!(doc.kind(frag), NodeKind::DocumentFragment);
        assert_eq!(doc.template_contents(tpl), Some(frag));
        assert_eq!(doc.template_contents(frag), None);
        assert_eq!(doc.quirks_mode(), QuirksMode::NoQuirks);
        doc.set_quirks_mode(QuirksMode::Quirks);
        assert_eq!(doc.quirks_mode(), QuirksMode::Quirks);
    }

    #[test]
    fn xml_names() {
        let mut doc = Document::new();
        // A prefixed element in a known namespace is the same element.
        let rect = doc.create_element_ns(Namespace::Svg.uri(), "svg", atom::RECT);
        assert!(doc.is_element(rect, Namespace::Svg, atom::RECT));
        assert_eq!(doc.known_namespace(rect), Some(Namespace::Svg));
        assert_eq!(doc.namespace_uri(rect), Some(Namespace::Svg.uri()));
        assert_eq!(doc.element_prefix(rect), Some("svg"));
        let div = doc.create_element_ns(Namespace::Html.uri(), "", atom::DIV);
        assert!(doc.is_html_element(div, atom::DIV));
        assert_eq!(doc.element_prefix(div), None);

        // Another namespace, and none.
        let other = doc.create_element_ns("urn:example", "ex", atom::DIV);
        let none = doc.create_element_ns("", "", atom::MATH);
        for (element, uri) in [(other, Some("urn:example")), (none, None)] {
            assert_eq!(doc.kind(element), NodeKind::Element);
            assert_eq!(doc.known_namespace(element), None);
            assert_eq!(doc.namespace_uri(element), uri);
            assert!(doc.element_name(element).is_some());
        }
        assert!(!doc.is_html_element(other, atom::DIV));
        assert!(!doc.is_element(none, Namespace::MathMl, atom::MATH));
        assert_eq!(doc.element_prefix(other), Some("ex"));
        assert_eq!(doc.element_prefix(none), None);

        // Attributes.
        doc.push_attribute_ns(other, "", "", atom::ID, "a");
        doc.push_attribute_ns(
            other,
            "http://www.w3.org/1999/xlink",
            "xlink",
            atom::HREF,
            "b",
        );
        doc.push_attribute_ns(
            other,
            "http://www.w3.org/1999/xlink",
            "xl",
            atom::TITLE,
            "c",
        );
        doc.push_attribute_ns(other, "urn:example", "ex", atom::CLASS, "d");
        doc.push_attribute_ns(other, "urn:example", "", atom::LANG, "e");
        let read: Vec<_> = doc
            .attributes(other)
            .iter()
            .map(|a| {
                (
                    a.ns,
                    doc.attr_namespace_uri(a),
                    doc.attr_prefix(a),
                    doc.atom_str(a.name),
                    doc.attr_value(a),
                )
            })
            .collect();
        let xlink = Some("http://www.w3.org/1999/xlink");
        assert_eq!(
            read,
            [
                (AttrNamespace::None, None, None, "id", "a"),
                (AttrNamespace::XLink, xlink, Some("xlink"), "href", "b"),
                (AttrNamespace::XLink, xlink, Some("xl"), "title", "c"),
                (
                    AttrNamespace::Other,
                    Some("urn:example"),
                    Some("ex"),
                    "class",
                    "d"
                ),
                (AttrNamespace::Other, Some("urn:example"), None, "lang", "e"),
            ]
        );
        // Only the attribute in no namespace answers to its bare name.
        assert_eq!(doc.attribute(other, atom::ID), Some("a"));
        assert_eq!(doc.attribute(other, atom::CLASS), None);

        // Copies keep the names; destroying forgets them.
        doc.append_child(other, none);
        let copy = doc.clone_subtree(other).unwrap();
        assert_eq!(doc.namespace_uri(copy), Some("urn:example"));
        assert_eq!(doc.element_prefix(copy), Some("ex"));
        assert_eq!(doc.known_namespace(doc.first_child(copy).unwrap()), None);
        assert_eq!(
            doc.outer_html(copy),
            "<ex:div id=\"a\" xlink:href=\"b\" xlink:title=\"c\" ex:class=\"d\" lang=\"e\">\
             <math></math></ex:div>"
        );
        let holder = doc.create_fragment();
        doc.append_child(holder, copy);
        assert_eq!(
            doc.to_test_format(holder),
            "| <{urn:example} div>\n\
             |   id=\"a\"\n\
             |   xlink href=\"b\"\n\
             |   xlink title=\"c\"\n\
             |   {urn:example} class=\"d\"\n\
             |   {urn:example} lang=\"e\"\n\
             |   <{} math>"
        );
        doc.destroy_subtree(copy);
        let reused = doc.create_element(Namespace::Html, atom::DIV);
        assert!(doc.is_html_element(reused, atom::DIV));
        assert_eq!(doc.element_prefix(reused), None);
    }

    #[test]
    fn foreign_ids_do_not_panic() {
        let mut big = Document::new();
        let mut last = big.root();
        for _ in 0..50 {
            last = big.create_element(Namespace::Html, atom::DIV);
        }
        // `last` does not exist in a fresh document.
        let mut doc = Document::new();
        let div = doc.create_element(Namespace::Html, atom::DIV);
        doc.append_child(doc.root(), div);
        std::hint::black_box(doc.kind(last));
        assert_eq!(doc.parent(last), None);
        assert_eq!(doc.element_name(last), None);
        assert_eq!(doc.text(last), None);
        assert!(doc.attributes(last).is_empty());
        assert_eq!(doc.children(last).count(), 0);
        doc.append_child(div, last);
        doc.append_child(last, div);
        doc.insert_before(doc.root(), last, Some(div));
        doc.insert_text(last, None, "x");
        doc.set_attribute(last, atom::ID, "x");
        doc.reparent_children(last, div);
        doc.reparent_children(div, last);
        doc.detach(last);
        doc.destroy_subtree(last);
        doc.destroy_node(last);
        assert_eq!(doc.clone_subtree(last), None);
        std::hint::black_box(doc.outer_html(doc.root()));
        std::hint::black_box(doc.to_test_format(doc.root()));
        std::hint::black_box(doc.outer_html(last));
        // A dynamic name of another document resolves to nothing here.
        let name = big.intern("x-custom-element");
        assert_eq!(doc.atom_str(name), "");
    }

    #[test]
    fn clone_and_destroy_subtrees() {
        let mut doc = Document::new();
        let div = doc.create_element(Namespace::Html, atom::DIV);
        doc.set_attribute(div, atom::ID, "x");
        doc.append_child(doc.root(), div);
        doc.insert_text(div, None, "one");
        let comment = doc.create_comment("two");
        doc.append_child(div, comment);
        let pi = doc.create_processing_instruction("three", "3");
        doc.append_child(div, pi);
        let tpl = doc.create_element(Namespace::Html, atom::TEMPLATE);
        let contents = doc.create_fragment();
        doc.set_template_contents(tpl, contents);
        let inner = doc.create_element(Namespace::Svg, atom::SVG);
        doc.append_child(contents, inner);
        doc.append_child(div, tpl);

        let copy = doc.clone_subtree(div).unwrap();
        assert_ne!(copy, div);
        assert_eq!(doc.parent(copy), None);
        let html = "<div id=\"x\">one<!--two--><?three 3?><template><svg></svg></template></div>";
        assert_eq!(doc.outer_html(div), html);
        assert_eq!(doc.outer_html(copy), html);
        // The copy shares nothing with the original.
        doc.insert_text(copy, None, "!");
        assert_eq!(doc.outer_html(div), html);
        assert_ne!(
            doc.template_contents(
                doc.last_child(copy)
                    .and_then(|t| doc.prev_sibling(t))
                    .unwrap()
            ),
            Some(contents)
        );
        assert_eq!(doc.clone_subtree(doc.root()), None);

        // Destroying the copy frees every one of its slots for reuse and
        // leaves the original alone.
        let slots = doc.node_count();
        doc.destroy_subtree(copy);
        assert_eq!(doc.first_child(copy), None);
        for _ in 0..8 {
            doc.create_fragment();
        }
        assert_eq!(doc.node_count(), slots);
        assert_eq!(doc.outer_html(div), html);

        // A long chain is copied and destroyed without recursion.
        let top = doc.create_element(Namespace::Html, atom::DIV);
        let mut parent = top;
        for _ in 0..100_000 {
            let child = doc.create_element(Namespace::Html, atom::B);
            doc.append_child(parent, child);
            parent = child;
        }
        let deep = doc.clone_subtree(top).unwrap();
        let slots = doc.node_count();
        doc.destroy_subtree(deep);
        doc.destroy_subtree(doc.root());
        assert_eq!(doc.kind(doc.root()), NodeKind::Document);
        let again = doc.clone_subtree(top).unwrap();
        assert_eq!(doc.node_count(), slots);
        assert!(doc.first_child(again).is_some());
    }
}
