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
mod shadow;

use std::cmp::Ordering;
use std::collections::HashMap;
use std::num::NonZeroU32;

pub use atom::{Atom, Interner};
pub use shadow::{
    ShadowError, ShadowRootData, ShadowRootInit, ShadowRootMode, SlotAssignmentMode,
    is_valid_shadow_host_name,
};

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

    /// The id whose number [`NodeId::get`] gave as `raw`; `None` for 0. For
    /// a binding that keeps ids as numbers (a script wrapper's data word).
    /// Whether the node exists is for the document to say, as with any id.
    pub fn from_raw(raw: u32) -> Option<NodeId> {
        NonZeroU32::new(raw).map(NodeId)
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

/// Default minimum dead bytes before automatic compaction may trigger.
const DEFAULT_AUTO_COMPACT_THRESHOLD: usize = 64 * 1024;

/// Connected elements sharing a non-empty `id` attribute value.
enum IdEntry {
    /// Common case: a single connected element carries this id.
    One(NodeId),
    /// Rare case: two or more connected elements share this id.
    Many(Vec<NodeId>),
}

fn str_ref_in(buf: &str, r: StrRef) -> &str {
    let start = r.start as usize;
    buf.get(start..start + r.len as usize).unwrap_or("")
}

fn push_str_into(buf: &mut String, s: &str) -> StrRef {
    if s.is_empty() {
        return StrRef { start: 0, len: 0 };
    }
    let (Ok(start), Ok(len)) = (u32::try_from(buf.len()), u32::try_from(s.len())) else {
        return StrRef { start: 0, len: 0 };
    };
    if start.checked_add(len).is_none() || buf.try_reserve(s.len()).is_err() {
        return StrRef { start: 0, len: 0 };
    }
    buf.push_str(s);
    StrRef { start, len }
}

fn insert_id_entry(map: &mut HashMap<Box<str>, IdEntry>, id: &str, node: NodeId) {
    if id.is_empty() {
        return;
    }
    if let Some(entry) = map.get_mut(id) {
        match entry {
            IdEntry::One(existing) => {
                if *existing != node {
                    let prev = *existing;
                    *entry = IdEntry::Many(vec![prev, node]);
                }
            }
            IdEntry::Many(list) => {
                if !list.contains(&node) {
                    list.push(node);
                }
            }
        }
        return;
    }
    map.insert(id.into(), IdEntry::One(node));
}

fn remove_id_entry(map: &mut HashMap<Box<str>, IdEntry>, id: &str, node: NodeId) {
    if id.is_empty() {
        return;
    }
    let remove_key = match map.get_mut(id) {
        Some(IdEntry::One(existing)) => *existing == node,
        Some(entry @ IdEntry::Many(_)) => {
            if let IdEntry::Many(list) = entry {
                if let Some(pos) = list.iter().position(|&n| n == node) {
                    list.swap_remove(pos);
                }
                if list.len() == 1 {
                    let remaining = list[0];
                    *entry = IdEntry::One(remaining);
                    false
                } else {
                    list.is_empty()
                }
            } else {
                false
            }
        }
        None => false,
    };
    if remove_key {
        map.remove(id);
    }
}

fn is_ascii_whitespace(c: char) -> bool {
    matches!(c, '\t' | '\n' | '\x0C' | '\r' | ' ')
}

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
    /// Number of `NodeData::Free` slots currently in `nodes`.
    free_count: usize,
    /// Reclaimable dead bytes in `text`.
    dead_text_bytes: usize,
    /// Reclaimable dead entries in `attrs`.
    dead_attr_entries: usize,
    /// Reclaimable dead slots in `owned_text`.
    dead_owned_text_slots: usize,
    /// Reclaimable dead slots in `owned_attrs`.
    dead_owned_attr_slots: usize,
    /// Reclaimable dead slots in `doctypes`.
    dead_doctype_slots: usize,
    /// Reclaimable dead slots in `pis`.
    dead_pi_slots: usize,
    /// Minimum dead bytes before [`maybe_compact`](Self::maybe_compact) compacts.
    auto_compact_threshold: usize,
    /// Monotonic revision counter bumped on every structural, text, comment,
    /// or attribute mutation.
    mutation_epoch: u64,
    /// Whether mutations set bits in `dirty_bits`.
    dirty_tracking: bool,
    /// Out-of-line dirty bitset indexed by `NodeId::index()`.
    dirty_bits: Vec<u64>,
    dirty_count: usize,
    dirty_min_word: usize,
    dirty_max_word: usize,
    /// Out-of-line connectivity bitset: bit is 1 iff the node's shadow-including
    /// root is `root()` (template contents are not connected).
    connected_bits: Vec<u64>,
    /// Live index of connected document light-tree elements with a non-empty
    /// `id` attribute (never leaks shadow-tree IDs).
    id_map: HashMap<Box<str>, IdEntry>,
    /// Out-of-line Shadow DOM relationships and manual slot assignments.
    /// `None` (8 bytes total, 0 B/node) on documents with no shadow roots.
    shadows: Option<Box<shadow::ShadowStore>>,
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
            free_count: 0,
            dead_text_bytes: 0,
            dead_attr_entries: 0,
            dead_owned_text_slots: 0,
            dead_owned_attr_slots: 0,
            dead_doctype_slots: 0,
            dead_pi_slots: 0,
            auto_compact_threshold: DEFAULT_AUTO_COMPACT_THRESHOLD,
            mutation_epoch: 0,
            dirty_tracking: true,
            dirty_bits: Vec::new(),
            dirty_count: 0,
            dirty_min_word: usize::MAX,
            dirty_max_word: 0,
            connected_bits: Vec::new(),
            id_map: HashMap::new(),
            shadows: None,
        };
        let root = doc.alloc(NodeData::Document);
        doc.set_connected_bit(root, true);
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
        if self.quirks != mode {
            self.quirks = mode;
            let root = self.root();
            self.record_mutation(root);
        }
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

    // ----- mutation epoch & dirty tracking -----

    /// Monotonic revision counter that starts at `0` and increments on every
    /// structural, text, comment, or attribute mutation. Compaction does not
    /// change the epoch.
    pub fn mutation_epoch(&self) -> u64 {
        self.mutation_epoch
    }

    #[inline]
    fn bump_epoch(&mut self) {
        self.mutation_epoch = self.mutation_epoch.wrapping_add(1);
    }

    #[inline]
    fn record_mutation(&mut self, id: NodeId) {
        self.mark_dirty(id);
        self.bump_epoch();
    }

    /// Enables or disables per-node dirty tracking. Enabled by default.
    ///
    /// Disabling clears and frees the dirty bitset.
    pub fn enable_dirty_tracking(&mut self, enabled: bool) {
        self.dirty_tracking = enabled;
        if !enabled {
            self.dirty_bits.clear();
            self.dirty_bits.shrink_to_fit();
            self.dirty_count = 0;
            self.dirty_min_word = usize::MAX;
            self.dirty_max_word = 0;
        }
    }

    /// True if per-node dirty tracking is currently enabled.
    pub fn is_dirty_tracking_enabled(&self) -> bool {
        self.dirty_tracking
    }

    /// True if any live node has been marked dirty since the last
    /// [`take_dirty_nodes`](Self::take_dirty_nodes) or
    /// [`clear_dirty`](Self::clear_dirty).
    pub fn has_dirty_nodes(&self) -> bool {
        self.dirty_count > 0
    }

    /// True if `id` is currently marked dirty.
    pub fn is_dirty(&self, id: NodeId) -> bool {
        let idx = id.index();
        if idx >= self.nodes.len() || matches!(self.nodes[idx].data, NodeData::Free) {
            return false;
        }
        let word = idx >> 6;
        let bit = 1u64 << (idx & 63);
        self.dirty_bits.get(word).is_some_and(|w| (*w & bit) != 0)
    }

    /// Returns all currently dirty live nodes (deduplicated, in ascending
    /// [`NodeId`] order) and clears the dirty set.
    pub fn take_dirty_nodes(&mut self) -> Vec<NodeId> {
        if self.dirty_count == 0 || self.dirty_bits.is_empty() {
            self.dirty_count = 0;
            self.dirty_min_word = usize::MAX;
            self.dirty_max_word = 0;
            return Vec::new();
        }
        let mut out = Vec::new();
        let _ = out.try_reserve_exact(self.dirty_count);
        let end = self.dirty_max_word.min(self.dirty_bits.len() - 1);
        let start = self.dirty_min_word.min(end);
        for (offset, slot) in self.dirty_bits[start..=end].iter_mut().enumerate() {
            let mut w = *slot;
            if w == 0 {
                continue;
            }
            *slot = 0;
            let base = (start + offset) << 6;
            while w != 0 {
                let tz = w.trailing_zeros() as usize;
                let idx = base + tz;
                if idx < self.nodes.len() && !matches!(self.nodes[idx].data, NodeData::Free) {
                    out.push(NodeId::from_index(idx));
                }
                w &= w - 1;
            }
        }
        self.dirty_count = 0;
        self.dirty_min_word = usize::MAX;
        self.dirty_max_word = 0;
        out
    }

    /// Clears all dirty flags without allocating a node list.
    pub fn clear_dirty(&mut self) {
        if self.dirty_count == 0 {
            return;
        }
        if !self.dirty_bits.is_empty() {
            let end = self.dirty_max_word.min(self.dirty_bits.len() - 1);
            let start = self.dirty_min_word.min(end);
            self.dirty_bits[start..=end].fill(0);
        }
        self.dirty_count = 0;
        self.dirty_min_word = usize::MAX;
        self.dirty_max_word = 0;
    }

    fn mark_dirty(&mut self, id: NodeId) {
        if !self.dirty_tracking {
            return;
        }
        let idx = id.index();
        if idx >= self.nodes.len() || matches!(self.nodes[idx].data, NodeData::Free) {
            return;
        }
        let word = idx >> 6;
        let bit = 1u64 << (idx & 63);
        if word >= self.dirty_bits.len() {
            let grow = word + 1 - self.dirty_bits.len();
            if self.dirty_bits.try_reserve(grow).is_err() {
                return;
            }
            self.dirty_bits.resize(word + 1, 0);
        }
        if (self.dirty_bits[word] & bit) == 0 {
            self.dirty_bits[word] |= bit;
            self.dirty_count += 1;
            if word < self.dirty_min_word {
                self.dirty_min_word = word;
            }
            if word > self.dirty_max_word {
                self.dirty_max_word = word;
            }
        }
    }

    fn clear_dirty_bit(&mut self, id: NodeId) {
        let idx = id.index();
        let word = idx >> 6;
        let bit = 1u64 << (idx & 63);
        if let Some(slot) = self.dirty_bits.get_mut(word)
            && (*slot & bit) != 0
        {
            *slot &= !bit;
            self.dirty_count = self.dirty_count.saturating_sub(1);
            if self.dirty_count == 0 {
                self.dirty_min_word = usize::MAX;
                self.dirty_max_word = 0;
            }
        }
    }

    // ----- connectivity & lookups -----

    /// True if `id`'s shadow-including root is [`root`](Self::root) (WHATWG
    /// DOM §4.2.2: nodes inside a shadow tree whose host is connected are
    /// connected; nodes inside `<template>` contents are not connected).
    pub fn is_connected(&self, id: NodeId) -> bool {
        let idx = id.index();
        if idx >= self.nodes.len() {
            return false;
        }
        let word = idx >> 6;
        let bit = 1u64 << (idx & 63);
        self.connected_bits
            .get(word)
            .is_some_and(|w| (*w & bit) != 0)
    }

    fn set_connected_bit(&mut self, id: NodeId, connected: bool) {
        let idx = id.index();
        if idx >= self.nodes.len() {
            return;
        }
        let word = idx >> 6;
        let bit = 1u64 << (idx & 63);
        if connected {
            if word >= self.connected_bits.len() {
                let grow = word + 1 - self.connected_bits.len();
                if self.connected_bits.try_reserve(grow).is_err() {
                    return;
                }
                self.connected_bits.resize(word + 1, 0);
            }
            self.connected_bits[word] |= bit;
        } else if let Some(slot) = self.connected_bits.get_mut(word) {
            *slot &= !bit;
        }
    }

    fn element_id_str_ref(&self, id: NodeId) -> Option<StrRef> {
        let NodeData::Element { attr_len, .. } = self.node(id).data else {
            return None;
        };
        if attr_len == 0 {
            return None;
        }
        self.attributes(id)
            .iter()
            .find(|a| a.name == atom::ID && a.ns == AttrNamespace::None)
            .map(|a| a.value)
    }

    fn index_element_id(&mut self, id: NodeId) {
        let Some(val) = self.element_id_str_ref(id) else {
            return;
        };
        if val.len == 0 {
            return;
        }
        let s = str_ref_in(&self.text, val);
        insert_id_entry(&mut self.id_map, s, id);
    }

    fn unindex_element_id(&mut self, id: NodeId) {
        let Some(val) = self.element_id_str_ref(id) else {
            return;
        };
        if val.len == 0 {
            return;
        }
        let s = str_ref_in(&self.text, val);
        remove_id_entry(&mut self.id_map, s, id);
    }

    fn connect_subtree(&mut self, root: NodeId, in_light_tree: bool) {
        if root.index() >= self.nodes.len() || self.is_connected(root) {
            return;
        }
        self.set_connected_bit(root, true);
        if in_light_tree {
            self.index_element_id(root);
        }
        let first_child = self.node(root).first_child;
        let root_shadow = self.shadow_root(root);
        if first_child.is_none() && root_shadow.is_none() {
            return;
        }
        let mut stack: Vec<(NodeId, bool)> = Vec::new();
        if let Some(sr) = root_shadow {
            stack.push((sr, false));
        }
        if let Some(child) = first_child {
            stack.push((child, in_light_tree));
        }
        while let Some((id, light)) = stack.pop() {
            if let Some(sib) = self.node(id).next_sibling {
                stack.push((sib, light));
            }
            if id.index() >= self.nodes.len() || self.is_connected(id) {
                continue;
            }
            self.set_connected_bit(id, true);
            if light {
                self.index_element_id(id);
            }
            if let Some(sr) = self.shadow_root(id) {
                stack.push((sr, false));
            }
            if let Some(child) = self.node(id).first_child {
                stack.push((child, light));
            }
        }
    }

    fn disconnect_subtree(&mut self, root: NodeId, was_in_light_tree: bool) {
        if root.index() >= self.nodes.len() || !self.is_connected(root) {
            return;
        }
        self.set_connected_bit(root, false);
        if was_in_light_tree && !self.id_map.is_empty() {
            self.unindex_element_id(root);
        }
        let first_child = self.node(root).first_child;
        let root_shadow = self.shadow_root(root);
        if first_child.is_none() && root_shadow.is_none() {
            return;
        }
        let mut stack: Vec<(NodeId, bool)> = Vec::new();
        if let Some(sr) = root_shadow {
            stack.push((sr, false));
        }
        if let Some(child) = first_child {
            stack.push((child, was_in_light_tree));
        }
        while let Some((id, light)) = stack.pop() {
            if let Some(sib) = self.node(id).next_sibling {
                stack.push((sib, light));
            }
            if id.index() >= self.nodes.len() || !self.is_connected(id) {
                continue;
            }
            self.set_connected_bit(id, false);
            if light && !self.id_map.is_empty() {
                self.unindex_element_id(id);
            }
            if let Some(sr) = self.shadow_root(id) {
                stack.push((sr, false));
            }
            if let Some(child) = self.node(id).first_child {
                stack.push((child, light));
            }
        }
    }

    fn index_light_subtree_ids(&mut self, root: NodeId) {
        self.index_element_id(root);
        let Some(first_child) = self.node(root).first_child else {
            return;
        };
        let mut stack = vec![first_child];
        let limit = self.nodes.len();
        let mut visited = 0usize;
        while let Some(id) = stack.pop() {
            visited += 1;
            if visited > limit {
                break;
            }
            if let Some(sib) = self.node(id).next_sibling {
                stack.push(sib);
            }
            self.index_element_id(id);
            if let Some(child) = self.node(id).first_child {
                stack.push(child);
            }
        }
    }

    fn unindex_light_subtree_ids(&mut self, root: NodeId) {
        if self.id_map.is_empty() {
            return;
        }
        self.unindex_element_id(root);
        let Some(first_child) = self.node(root).first_child else {
            return;
        };
        let mut stack = vec![first_child];
        let limit = self.nodes.len();
        let mut visited = 0usize;
        while let Some(id) = stack.pop() {
            visited += 1;
            if visited > limit {
                break;
            }
            if let Some(sib) = self.node(id).next_sibling {
                stack.push(sib);
            }
            self.unindex_element_id(id);
            if let Some(child) = self.node(id).first_child {
                stack.push(child);
            }
        }
    }

    /// Returns the first connected element in document light-tree order whose
    /// `id` attribute (in no namespace) equals `id`.
    ///
    /// Per the DOM specification, an empty `id` never matches, and detached
    /// elements, `<template>` contents, and elements inside shadow trees are
    /// never returned. Use [`shadow_root_element_by_id`](Self::shadow_root_element_by_id)
    /// for lookups scoped to a shadow tree.
    pub fn element_by_id(&self, id: &str) -> Option<NodeId> {
        if id.is_empty() {
            return None;
        }
        match self.id_map.get(id)? {
            IdEntry::One(node) => Some(*node),
            IdEntry::Many(nodes) => self.first_in_tree_order(nodes, id),
        }
    }

    fn first_in_tree_order(&self, nodes: &[NodeId], id: &str) -> Option<NodeId> {
        match nodes.len() {
            0 => None,
            1 => Some(nodes[0]),
            2..=32 => {
                let mut best = nodes[0];
                for &candidate in &nodes[1..] {
                    if self.compare_tree_order(candidate, best) == Ordering::Less {
                        best = candidate;
                    }
                }
                Some(best)
            }
            // Fall back to a single bounded pre-order walk when many elements
            // share the same id, avoiding O(k * depth) worst-case scans.
            _ => {
                let mut stack = Vec::new();
                if let Some(first) = self.node(self.root()).first_child {
                    stack.push(first);
                }
                while let Some(curr) = stack.pop() {
                    if matches!(self.node(curr).data, NodeData::Element { .. })
                        && self.attribute(curr, atom::ID) == Some(id)
                    {
                        return Some(curr);
                    }
                    if let Some(sib) = self.node(curr).next_sibling {
                        stack.push(sib);
                    }
                    if let Some(child) = self.node(curr).first_child {
                        stack.push(child);
                    }
                }
                None
            }
        }
    }

    /// Compares two connected nodes in document pre-order without recursion.
    fn compare_tree_order(&self, a: NodeId, b: NodeId) -> Ordering {
        if a == b {
            return Ordering::Equal;
        }
        let limit = self.nodes.len();
        let mut path_a = Vec::new();
        let mut curr = Some(a);
        while let Some(id) = curr {
            path_a.push(id);
            if path_a.len() > limit {
                break;
            }
            curr = self.node(id).parent;
        }
        let mut path_b = Vec::new();
        let mut curr = Some(b);
        while let Some(id) = curr {
            path_b.push(id);
            if path_b.len() > limit {
                break;
            }
            curr = self.node(id).parent;
        }
        let mut ia = path_a.len();
        let mut ib = path_b.len();
        while ia > 0 && ib > 0 && path_a[ia - 1] == path_b[ib - 1] {
            ia -= 1;
            ib -= 1;
        }
        if ia == 0 {
            return Ordering::Less;
        }
        if ib == 0 {
            return Ordering::Greater;
        }
        let ca = path_a[ia - 1];
        let cb = path_b[ib - 1];
        let mut fwd = self.node(ca).next_sibling;
        let mut bwd = self.node(ca).prev_sibling;
        let mut steps = 0;
        while (fwd.is_some() || bwd.is_some()) && steps <= limit {
            if fwd == Some(cb) {
                return Ordering::Less;
            }
            if bwd == Some(cb) {
                return Ordering::Greater;
            }
            fwd = fwd.and_then(|n| self.node(n).next_sibling);
            bwd = bwd.and_then(|n| self.node(n).prev_sibling);
            steps += 1;
        }
        Ordering::Equal
    }

    fn matches_tag_name(&self, id: NodeId, ns: Namespace, local: Atom, query: &str) -> bool {
        if query == "*" {
            return true;
        }
        let local_str = self.atom_str(local);
        if ns == Namespace::Html && self.other_namespace(id).is_none() {
            match self.element_prefix(id) {
                None => local_str.eq_ignore_ascii_case(query),
                Some(prefix) => query.split_once(':').is_some_and(|(p, l)| {
                    p.eq_ignore_ascii_case(prefix) && l.eq_ignore_ascii_case(local_str)
                }),
            }
        } else {
            match self.element_prefix(id) {
                None => local_str == query,
                Some(prefix) => query
                    .split_once(':')
                    .is_some_and(|(p, l)| p == prefix && l == local_str),
            }
        }
    }

    /// Returns all descendant elements of `root` (in document tree order)
    /// matching `tag_name` (`"*"` matches every element; HTML elements match
    /// ASCII case-insensitively).
    pub fn elements_by_tag_name(&self, root: NodeId, tag_name: &str) -> Vec<NodeId> {
        let mut out = Vec::new();
        let mut stack = Vec::new();
        if let Some(first) = self.node(root).first_child {
            stack.push(first);
        }
        while let Some(curr) = stack.pop() {
            if let NodeData::Element { ns, name, .. } = self.node(curr).data
                && self.matches_tag_name(curr, ns, name, tag_name)
            {
                out.push(curr);
            }
            if let Some(sib) = self.node(curr).next_sibling {
                stack.push(sib);
            }
            if let Some(child) = self.node(curr).first_child {
                stack.push(child);
            }
        }
        out
    }

    /// Returns all descendant elements of `root` (in document tree order)
    /// whose `class` attribute contains every ASCII-whitespace-separated token
    /// in `class_names` (ASCII case-insensitive in [`QuirksMode::Quirks`]).
    pub fn elements_by_class_name(&self, root: NodeId, class_names: &str) -> Vec<NodeId> {
        let wanted: Vec<&str> = class_names
            .split(is_ascii_whitespace)
            .filter(|t| !t.is_empty())
            .collect();
        if wanted.is_empty() {
            return Vec::new();
        }
        let quirks = self.quirks == QuirksMode::Quirks;
        let mut out = Vec::new();
        let mut stack = Vec::new();
        if let Some(first) = self.node(root).first_child {
            stack.push(first);
        }
        while let Some(curr) = stack.pop() {
            if matches!(self.node(curr).data, NodeData::Element { .. })
                && let Some(class_attr) = self.attribute(curr, atom::CLASS)
            {
                let matched = wanted.iter().all(|needle| {
                    class_attr.split(is_ascii_whitespace).any(|token| {
                        if quirks {
                            token.eq_ignore_ascii_case(needle)
                        } else {
                            token == *needle
                        }
                    })
                });
                if matched {
                    out.push(curr);
                }
            }
            if let Some(sib) = self.node(curr).next_sibling {
                stack.push(sib);
            }
            if let Some(child) = self.node(curr).first_child {
                stack.push(child);
            }
        }
        out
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
            self.free_count = self.free_count.saturating_sub(1);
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
        if start.checked_add(len).is_none() || self.text.try_reserve(s.len()).is_err() {
            return empty;
        }
        self.text.push_str(s);
        StrRef { start, len }
    }

    fn str_ref(&self, r: StrRef) -> &str {
        str_ref_in(&self.text, r)
    }

    /// Number of node slots, including destroyed ones.
    pub fn node_count(&self) -> usize {
        self.nodes.len()
    }

    /// Number of live (non-destroyed) nodes in the document, including `root()`.
    pub fn live_node_count(&self) -> usize {
        self.nodes.len().saturating_sub(self.free_count)
    }

    /// Reclaimable dead bytes in the shared string, attribute, and side-table
    /// arenas that [`compact`](Self::compact) can free.
    pub fn dead_bytes(&self) -> usize {
        self.dead_text_bytes
            .saturating_add(self.dead_attr_entries.saturating_mul(size_of::<Attribute>()))
            .saturating_add(
                self.dead_owned_text_slots
                    .saturating_mul(size_of::<String>()),
            )
            .saturating_add(
                self.dead_owned_attr_slots
                    .saturating_mul(size_of::<Vec<Attribute>>()),
            )
            .saturating_add(
                self.dead_doctype_slots
                    .saturating_mul(size_of::<Doctype>()),
            )
            .saturating_add(
                self.dead_pi_slots
                    .saturating_mul(size_of::<ProcessingInstruction>()),
            )
    }

    fn arena_bytes(&self) -> usize {
        self.text
            .len()
            .saturating_add(self.attrs.len().saturating_mul(size_of::<Attribute>()))
            .saturating_add(self.owned_text.len().saturating_mul(size_of::<String>()))
            .saturating_add(
                self.owned_attrs
                    .len()
                    .saturating_mul(size_of::<Vec<Attribute>>()),
            )
            .saturating_add(self.doctypes.len().saturating_mul(size_of::<Doctype>()))
            .saturating_add(
                self.pis
                    .len()
                    .saturating_mul(size_of::<ProcessingInstruction>()),
            )
    }

    /// Minimum dead bytes before [`maybe_compact`](Self::maybe_compact) and
    /// automatic compaction run. Defaults to 64 KiB.
    pub fn auto_compact_threshold(&self) -> usize {
        self.auto_compact_threshold
    }

    /// Sets the minimum dead-byte threshold for automatic compaction and
    /// [`maybe_compact`](Self::maybe_compact). Pass `usize::MAX` to disable
    /// automatic compaction.
    pub fn set_auto_compact_threshold(&mut self, min_dead_bytes: usize) {
        self.auto_compact_threshold = min_dead_bytes;
    }

    fn should_compact(&self) -> bool {
        let dead = self.dead_bytes();
        if dead == 0 || dead < self.auto_compact_threshold {
            return false;
        }
        let total = self.arena_bytes();
        let live = total.saturating_sub(dead);
        // Require >= 50% dead arena bytes AND >= 8 dead bytes per node slot so
        // compaction stays strictly amortized O(1) across any mutation pattern.
        dead >= live && dead >= self.nodes.len().saturating_mul(8)
    }

    /// Compacts the arenas if dead bytes exceed the automatic compaction
    /// threshold, at least half of the arena is dead, and the work is
    /// amortized against the node table size. Returns `true` if compaction ran.
    pub fn maybe_compact(&mut self) -> bool {
        if !self.should_compact() {
            return false;
        }
        self.compact_inner(false);
        true
    }

    /// Compacts the shared string buffer, shared attribute vector, and side
    /// tables in place, reclaiming all dead bytes and shrinking oversized
    /// buffers.
    ///
    /// Preserves every live [`NodeId`], tree order, attributes, text, comments,
    /// and [`mutation_epoch`](Self::mutation_epoch).
    pub fn compact(&mut self) {
        self.compact_inner(true);
    }

    /// Gives back the unused capacity of every arena and side table: the
    /// call to make once a document has been parsed, when the arenas have
    /// grown by doubling and are about half slack. Dead bytes, if there are
    /// any, are reclaimed too (this is [`compact`](Self::compact)).
    ///
    /// Preserves every live [`NodeId`], tree order, attributes, text,
    /// comments, and [`mutation_epoch`](Self::mutation_epoch). Costs one
    /// reallocation per table; the next insertion grows a table again.
    pub fn shrink_to_fit(&mut self) {
        self.compact_inner(true);
    }

    fn trim_trailing_free_nodes(&mut self) {
        let mut new_len = self.nodes.len();
        while new_len > 1 && matches!(self.nodes[new_len - 1].data, NodeData::Free) {
            new_len -= 1;
        }
        if new_len < self.nodes.len() {
            self.nodes.truncate(new_len);
            let mut free = None;
            let mut free_count = 0;
            for idx in (1..self.nodes.len()).rev() {
                if matches!(self.nodes[idx].data, NodeData::Free) {
                    self.nodes[idx].next_sibling = free;
                    free = Some(NodeId::from_index(idx));
                    free_count += 1;
                }
            }
            self.free = free;
            self.free_count = free_count;
            let bit_words = self.nodes.len().div_ceil(64);
            if self.connected_bits.len() > bit_words {
                self.connected_bits.truncate(bit_words);
            }
            if self.dirty_bits.len() > bit_words {
                self.dirty_bits.truncate(bit_words);
                if self.dirty_count == 0 || self.dirty_bits.is_empty() {
                    self.dirty_count = 0;
                    self.dirty_min_word = usize::MAX;
                    self.dirty_max_word = 0;
                } else {
                    self.dirty_max_word = self.dirty_max_word.min(self.dirty_bits.len() - 1);
                    self.dirty_min_word = self.dirty_min_word.min(self.dirty_max_word);
                }
            }
        }
    }

    fn shrink_buffers(&mut self, shrink_all: bool) {
        if shrink_all {
            self.nodes.shrink_to_fit();
            self.text.shrink_to_fit();
            self.attrs.shrink_to_fit();
            self.owned_text.shrink_to_fit();
            self.owned_attrs.shrink_to_fit();
            self.doctypes.shrink_to_fit();
            self.pis.shrink_to_fit();
            self.templates.shrink_to_fit();
            self.xml_elements.shrink_to_fit();
            self.connected_bits.shrink_to_fit();
            self.dirty_bits.shrink_to_fit();
            self.id_map.shrink_to_fit();
            for entry in self.id_map.values_mut() {
                if let IdEntry::Many(nodes) = entry {
                    nodes.shrink_to_fit();
                }
            }
            for text in &mut self.owned_text {
                text.shrink_to_fit();
            }
            for list in &mut self.owned_attrs {
                list.shrink_to_fit();
            }
            self.xml_names.shrink_to_fit();
            self.xml_name_index.shrink_to_fit();
            self.atoms.shrink_to_fit();
            if let Some(store) = self.shadows.as_deref_mut() {
                if store.is_empty() {
                    self.shadows = None;
                } else {
                    store.shrink(true);
                }
            }
        } else {
            if self.nodes.capacity() > self.nodes.len().saturating_mul(2).max(64) {
                self.nodes.shrink_to_fit();
            }
            if self.connected_bits.capacity() > self.connected_bits.len().saturating_mul(2).max(8) {
                self.connected_bits.shrink_to_fit();
            }
            if self.dirty_bits.capacity() > self.dirty_bits.len().saturating_mul(2).max(8) {
                self.dirty_bits.shrink_to_fit();
            }
            if self.templates.capacity() > self.templates.len().saturating_mul(4).max(32) {
                self.templates.shrink_to_fit();
            }
            if self.xml_elements.capacity() > self.xml_elements.len().saturating_mul(4).max(32) {
                self.xml_elements.shrink_to_fit();
            }
            if self.id_map.capacity() > self.id_map.len().saturating_mul(4).max(32) {
                self.id_map.shrink_to_fit();
            }
            if let Some(store) = self.shadows.as_deref_mut() {
                if store.is_empty() {
                    self.shadows = None;
                } else {
                    store.shrink(false);
                }
            }
        }
    }

    fn compact_inner(&mut self, shrink_all: bool) {
        self.trim_trailing_free_nodes();
        if let Some(store) = self.shadows.as_deref_mut() {
            let nodes = &self.nodes;
            let is_live = |id: NodeId| {
                nodes
                    .get(id.index())
                    .is_some_and(|n| !matches!(n.data, NodeData::Free))
            };
            store
                .host_to_root
                .retain(|&host, &mut root| is_live(host) && is_live(root));
            store
                .root_to_data
                .retain(|&root, data| is_live(root) && is_live(data.host));
            store.manual_slots.retain(|&slot, list| {
                if !is_live(slot) {
                    return false;
                }
                list.retain(|&n| is_live(n));
                !list.is_empty()
            });
            if store.is_empty() {
                self.shadows = None;
            }
        }

        if self.dead_bytes() == 0
            && self.owned_text.is_empty()
            && self.owned_attrs.is_empty()
        {
            self.shrink_buffers(shrink_all);
            return;
        }

        // Pass 1: compute exact target capacities before mutating any node.
        let mut base_text_bytes: usize = 0;
        let mut owned_text_entries: usize = 0;
        let mut needed_attrs: usize = 0;
        let mut needed_owned_attrs: usize = 0;
        let mut needed_doctypes: usize = 0;
        let mut needed_pis: usize = 0;

        for node in &self.nodes {
            match node.data {
                NodeData::Text { start, len } | NodeData::Comment { start, len } => {
                    base_text_bytes =
                        base_text_bytes.saturating_add(self.str_ref(StrRef { start, len }).len());
                }
                NodeData::TextOwned(_) => {
                    owned_text_entries += 1;
                }
                NodeData::Element {
                    attr_len,
                    attr_start,
                    ..
                } => {
                    let slice: &[Attribute] = if attr_len == OWNED_ATTRS {
                        self.owned_attrs
                            .get(attr_start as usize)
                            .map_or(&[], Vec::as_slice)
                    } else {
                        let start = attr_start as usize;
                        self.attrs
                            .get(start..start + attr_len as usize)
                            .unwrap_or(&[])
                    };
                    for a in slice {
                        base_text_bytes =
                            base_text_bytes.saturating_add(self.str_ref(a.value).len());
                    }
                    if !slice.is_empty() {
                        if slice.len() < OWNED_ATTRS as usize
                            && needed_attrs
                                .checked_add(slice.len())
                                .is_some_and(|n| n <= u32::MAX as usize)
                        {
                            needed_attrs += slice.len();
                        } else {
                            needed_owned_attrs += 1;
                        }
                    }
                }
                NodeData::Doctype(idx) => {
                    if self.doctypes.get(idx as usize).is_some() {
                        needed_doctypes += 1;
                    }
                }
                NodeData::ProcessingInstruction(idx) => {
                    if self.pis.get(idx as usize).is_some() {
                        needed_pis += 1;
                    }
                }
                NodeData::Document | NodeData::DocumentFragment | NodeData::Free => {}
            }
        }

        let mut remaining_owned_budget = (u32::MAX as usize).saturating_sub(base_text_bytes);
        let mut needed_text = base_text_bytes;
        let mut needed_owned_text: usize = 0;
        if owned_text_entries > 0 {
            let mut budget = remaining_owned_budget;
            for node in &self.nodes {
                if let NodeData::TextOwned(idx) = node.data {
                    let s_len = self.owned_text.get(idx as usize).map_or(0, String::len);
                    if s_len <= budget {
                        budget -= s_len;
                        needed_text += s_len;
                    } else {
                        needed_owned_text += 1;
                    }
                }
            }
        }

        let mut new_text = String::new();
        let mut new_attrs: Vec<Attribute> = Vec::new();
        let mut new_owned_text: Vec<String> = Vec::new();
        let mut new_owned_attrs: Vec<Vec<Attribute>> = Vec::new();
        let mut new_doctypes: Vec<Doctype> = Vec::new();
        let mut new_pis: Vec<ProcessingInstruction> = Vec::new();

        if new_text.try_reserve_exact(needed_text).is_err()
            || new_attrs.try_reserve_exact(needed_attrs).is_err()
            || new_owned_text.try_reserve_exact(needed_owned_text).is_err()
            || new_owned_attrs
                .try_reserve_exact(needed_owned_attrs)
                .is_err()
            || new_doctypes.try_reserve_exact(needed_doctypes).is_err()
            || new_pis.try_reserve_exact(needed_pis).is_err()
        {
            return;
        }

        // Pass 2: rewrite every live node into the freshly compacted arenas.
        let nodes = &mut self.nodes;
        let old_text = &self.text;
        let old_attrs = &self.attrs;
        let old_owned_text = &mut self.owned_text;
        let old_owned_attrs = &mut self.owned_attrs;
        let old_doctypes = &mut self.doctypes;
        let old_pis = &mut self.pis;

        for node in nodes.iter_mut() {
            match node.data {
                NodeData::Text { start, len } => {
                    let s = str_ref_in(old_text, StrRef { start, len });
                    let r = push_str_into(&mut new_text, s);
                    node.data = NodeData::Text {
                        start: r.start,
                        len: r.len,
                    };
                }
                NodeData::TextOwned(idx) => {
                    let mut owned = old_owned_text
                        .get_mut(idx as usize)
                        .map(std::mem::take)
                        .unwrap_or_default();
                    if owned.len() <= remaining_owned_budget {
                        remaining_owned_budget -= owned.len();
                        let r = push_str_into(&mut new_text, &owned);
                        node.data = NodeData::Text {
                            start: r.start,
                            len: r.len,
                        };
                    } else {
                        owned.shrink_to_fit();
                        let new_idx = u32::try_from(new_owned_text.len()).unwrap_or(u32::MAX);
                        new_owned_text.push(owned);
                        node.data = NodeData::TextOwned(new_idx);
                    }
                }
                NodeData::Comment { start, len } => {
                    let s = str_ref_in(old_text, StrRef { start, len });
                    let r = push_str_into(&mut new_text, s);
                    node.data = NodeData::Comment {
                        start: r.start,
                        len: r.len,
                    };
                }
                NodeData::Element {
                    ns,
                    name,
                    attr_len,
                    attr_start,
                } => {
                    if attr_len == OWNED_ATTRS {
                        let mut list = old_owned_attrs
                            .get_mut(attr_start as usize)
                            .map(std::mem::take)
                            .unwrap_or_default();
                        if list.is_empty() {
                            node.data = NodeData::Element {
                                ns,
                                name,
                                attr_len: 0,
                                attr_start: 0,
                            };
                        } else if list.len() < OWNED_ATTRS as usize
                            && new_attrs
                                .len()
                                .checked_add(list.len())
                                .is_some_and(|n| n <= u32::MAX as usize)
                        {
                            let new_start = new_attrs.len() as u32;
                            let new_len = list.len() as u16;
                            for mut attr in list {
                                let s = str_ref_in(old_text, attr.value);
                                attr.value = push_str_into(&mut new_text, s);
                                new_attrs.push(attr);
                            }
                            node.data = NodeData::Element {
                                ns,
                                name,
                                attr_len: new_len,
                                attr_start: new_start,
                            };
                        } else {
                            for attr in &mut list {
                                let s = str_ref_in(old_text, attr.value);
                                attr.value = push_str_into(&mut new_text, s);
                            }
                            list.shrink_to_fit();
                            let new_idx = u32::try_from(new_owned_attrs.len()).unwrap_or(u32::MAX);
                            new_owned_attrs.push(list);
                            node.data = NodeData::Element {
                                ns,
                                name,
                                attr_len: OWNED_ATTRS,
                                attr_start: new_idx,
                            };
                        }
                    } else if attr_len > 0 {
                        let start = attr_start as usize;
                        let len = attr_len as usize;
                        let slice = old_attrs.get(start..start + len).unwrap_or(&[]);
                        if slice.is_empty() {
                            node.data = NodeData::Element {
                                ns,
                                name,
                                attr_len: 0,
                                attr_start: 0,
                            };
                        } else if slice.len() < OWNED_ATTRS as usize
                            && new_attrs
                                .len()
                                .checked_add(slice.len())
                                .is_some_and(|n| n <= u32::MAX as usize)
                        {
                            let new_start = new_attrs.len() as u32;
                            let new_len = slice.len() as u16;
                            for &(mut attr) in slice {
                                let s = str_ref_in(old_text, attr.value);
                                attr.value = push_str_into(&mut new_text, s);
                                new_attrs.push(attr);
                            }
                            node.data = NodeData::Element {
                                ns,
                                name,
                                attr_len: new_len,
                                attr_start: new_start,
                            };
                        } else {
                            let mut list = Vec::new();
                            if list.try_reserve_exact(slice.len()).is_ok() {
                                for &(mut attr) in slice {
                                    let s = str_ref_in(old_text, attr.value);
                                    attr.value = push_str_into(&mut new_text, s);
                                    list.push(attr);
                                }
                            }
                            let new_idx = u32::try_from(new_owned_attrs.len()).unwrap_or(u32::MAX);
                            new_owned_attrs.push(list);
                            node.data = NodeData::Element {
                                ns,
                                name,
                                attr_len: OWNED_ATTRS,
                                attr_start: new_idx,
                            };
                        }
                    } else {
                        node.data = NodeData::Element {
                            ns,
                            name,
                            attr_len: 0,
                            attr_start: 0,
                        };
                    }
                }
                NodeData::Doctype(idx) => {
                    if let Some(slot) = old_doctypes.get_mut(idx as usize) {
                        let dt = std::mem::take(slot);
                        let new_idx = u32::try_from(new_doctypes.len()).unwrap_or(u32::MAX);
                        new_doctypes.push(dt);
                        node.data = NodeData::Doctype(new_idx);
                    }
                }
                NodeData::ProcessingInstruction(idx) => {
                    if let Some(slot) = old_pis.get_mut(idx as usize) {
                        let pi = std::mem::take(slot);
                        let new_idx = u32::try_from(new_pis.len()).unwrap_or(u32::MAX);
                        new_pis.push(pi);
                        node.data = NodeData::ProcessingInstruction(new_idx);
                    }
                }
                NodeData::Document | NodeData::DocumentFragment | NodeData::Free => {}
            }
        }

        self.text = new_text;
        self.attrs = new_attrs;
        self.owned_text = new_owned_text;
        self.owned_attrs = new_owned_attrs;
        self.doctypes = new_doctypes;
        self.pis = new_pis;
        self.dead_text_bytes = 0;
        self.dead_attr_entries = 0;
        self.dead_owned_text_slots = 0;
        self.dead_owned_attr_slots = 0;
        self.dead_doctype_slots = 0;
        self.dead_pi_slots = 0;

        self.shrink_buffers(shrink_all);
    }

    /// Approximate heap bytes held by the document.
    pub fn heap_bytes(&self) -> usize {
        let id_map_bytes = self.id_map.capacity() * size_of::<(Box<str>, IdEntry)>()
            + self
                .id_map
                .iter()
                .map(|(k, v)| {
                    k.len()
                        + match v {
                            IdEntry::One(_) => 0,
                            IdEntry::Many(nodes) => nodes.capacity() * size_of::<NodeId>(),
                        }
                })
                .sum::<usize>();
        self.nodes.capacity() * size_of::<Node>()
            + self.text.capacity()
            + self.owned_text.capacity() * size_of::<String>()
            + self.owned_text.iter().map(String::capacity).sum::<usize>()
            + self.attrs.capacity() * size_of::<Attribute>()
            + self.owned_attrs.capacity() * size_of::<Vec<Attribute>>()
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
            + self.dirty_bits.capacity() * size_of::<u64>()
            + self.connected_bits.capacity() * size_of::<u64>()
            + id_map_bytes
            + self.shadows.as_deref().map_or(0, shadow::ShadowStore::heap_bytes)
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

    /// Creates a second document node in this arena, detached and empty.
    /// It is a [`NodeKind::Document`] that is not the [`root`](Self::root):
    /// nothing under it is connected, and the embedder that made it (the
    /// script runtime, for `createHTMLDocument`, `DOMParser` and frames)
    /// keeps what makes it a document of its own.
    pub fn create_document_node(&mut self) -> NodeId {
        self.alloc(NodeData::Document)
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
            && self.attrs.try_reserve(len).is_ok()
        {
            // The source list is a span of the shared vector: copy the span
            // and duplicate attribute values so every StrRef has a unique owner.
            self.attrs.extend_from_within(from..from + len);
            let new_start = start as usize;
            for i in 0..len {
                let val_ref = self.attrs[new_start + i].value;
                let copied = self.copy_str(val_ref);
                self.attrs[new_start + i].value = copied;
            }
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
            let mut list = self.attributes(element).to_vec();
            for attr in &mut list {
                attr.value = self.copy_str(attr.value);
            }
            self.set_owned_attrs(copy, list);
        }
        Some(copy)
    }

    /// Copies a span of the string buffer to its end.
    fn copy_str(&mut self, r: StrRef) -> StrRef {
        let empty = StrRef { start: 0, len: 0 };
        if r.len == 0 {
            return empty;
        }
        let from = r.start as usize;
        let to = from + r.len as usize;
        let Ok(start) = u32::try_from(self.text.len()) else {
            return empty;
        };
        if start.checked_add(r.len).is_none()
            || self.text.get(from..to).is_none()
            || self.text.try_reserve(r.len as usize).is_err()
        {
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
            NodeData::DocumentFragment => {
                if self.is_shadow_root(id) {
                    None
                } else {
                    Some(self.create_fragment())
                }
            }
            NodeData::Document | NodeData::Free => None,
        }
    }

    /// "Clone a node" with its subtree: a detached deep copy of `root`,
    /// template contents and `clonable` shadow roots included. `None` for the
    /// document node or a shadow root directly.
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
            if let Some(sr) = self.shadow_root(source)
                && let Some(data) = self.shadow_root_data(sr).cloned()
                && data.clonable
            {
                let init = ShadowRootInit {
                    mode: data.mode,
                    delegates_focus: data.delegates_focus,
                    slot_assignment: data.slot_assignment,
                    clonable: true,
                    serializable: data.serializable,
                };
                if let Ok(sr_copy) = self.attach_shadow(copy, init) {
                    work.push((sr, sr_copy));
                }
            }
            let mut child = self.node(source).first_child;
            while let Some(c) = child {
                child = self.node(c).next_sibling;
                let Some(child_copy) = self.clone_node_shallow(c) else {
                    continue;
                };
                self.append_child(copy, child_copy);
                if self.node(c).first_child.is_some()
                    || self.templates.contains_key(&c)
                    || self.shadow_root(c).is_some()
                {
                    work.push((c, child_copy));
                }
            }
        }
        Some(root_copy)
    }

    // ----- destroying nodes -----

    fn free_node_slot_unlinked(&mut self, id: NodeId) {
        let data = self.node(id).data;
        match data {
            NodeData::Text { len, .. } | NodeData::Comment { len, .. } => {
                self.dead_text_bytes += len as usize;
            }
            NodeData::TextOwned(index) => {
                if let Some(slot) = self.owned_text.get_mut(index as usize) {
                    *slot = String::new();
                    self.dead_owned_text_slots += 1;
                }
            }
            NodeData::Element {
                attr_len,
                attr_start,
                ..
            } => {
                if attr_len == OWNED_ATTRS {
                    if let Some(slot) = self.owned_attrs.get_mut(attr_start as usize) {
                        let list = std::mem::take(slot);
                        for attr in &list {
                            self.dead_text_bytes += attr.value.len as usize;
                        }
                        self.dead_owned_attr_slots += 1;
                    }
                } else if attr_len > 0 {
                    let start = attr_start as usize;
                    let len = attr_len as usize;
                    if let Some(slice) = self.attrs.get(start..start + len) {
                        for attr in slice {
                            self.dead_text_bytes += attr.value.len as usize;
                        }
                        self.dead_attr_entries += len;
                    }
                }
            }
            NodeData::Doctype(index) => {
                if let Some(slot) = self.doctypes.get_mut(index as usize) {
                    *slot = Doctype::default();
                    self.dead_doctype_slots += 1;
                }
            }
            NodeData::ProcessingInstruction(index) => {
                if let Some(slot) = self.pis.get_mut(index as usize) {
                    *slot = ProcessingInstruction::default();
                    self.dead_pi_slots += 1;
                }
            }
            NodeData::Document | NodeData::DocumentFragment | NodeData::Free => {}
        }
        self.templates.remove(&id);
        self.xml_elements.remove(&id);
        if let Some(store) = self.shadows.as_deref_mut() {
            store.cleanup_destroyed_node(id);
            if store.is_empty() {
                self.shadows = None;
            }
        }
        self.clear_dirty_bit(id);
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
        self.free_count += 1;
    }

    /// Returns a node's slot to the document for reuse. The node is detached
    /// first and its children are left parentless. The caller must not use
    /// `id` (or any copy of it) afterwards: the next node created may get
    /// the same id. The document node itself is never destroyed.
    pub fn destroy_node(&mut self, id: NodeId) {
        if id == self.root() || matches!(self.node(id).data, NodeData::Free) {
            return;
        }
        let parent = self.node(id).parent;
        if self.is_connected(id) {
            let was_in_light = self.is_in_document_light_tree(id);
            self.disconnect_subtree(id, was_in_light);
        }
        self.detach_links_only(id);
        let mut child = self.node(id).first_child;
        while let Some(c) = child {
            child = self.node(c).next_sibling;
            let n = self.node_mut(c);
            n.parent = None;
            n.prev_sibling = None;
            n.next_sibling = None;
        }
        self.free_node_slot_unlinked(id);
        if let Some(p) = parent {
            self.mark_dirty(p);
        }
        self.bump_epoch();
        self.maybe_compact();
    }

    /// Detaches `root` and destroys it together with everything below it
    /// (template contents and attached shadow trees included). The same
    /// caution as for [`destroy_node`](Self::destroy_node) applies to every
    /// id in the subtree.
    pub fn destroy_subtree(&mut self, root: NodeId) {
        if root == self.root() || matches!(self.node(root).data, NodeData::Free) {
            return;
        }
        let parent = self.node(root).parent;
        self.detach_links_only(root);
        let mut work = vec![root];
        while let Some(id) = work.pop() {
            if id == self.root() || matches!(self.node(id).data, NodeData::Free) {
                continue;
            }
            if let Some(contents) = self.template_contents(id) {
                work.push(contents);
            }
            if let Some(sr) = self.shadow_root(id) {
                work.push(sr);
            }
            let mut child = self.node(id).first_child;
            while let Some(c) = child {
                child = self.node(c).next_sibling;
                work.push(c);
            }
            if self.is_connected(id) {
                self.set_connected_bit(id, false);
                if !self.id_map.is_empty() {
                    self.unindex_element_id(id);
                }
            }
            self.free_node_slot_unlinked(id);
        }
        if let Some(p) = parent {
            self.mark_dirty(p);
        }
        self.bump_epoch();
        self.maybe_compact();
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

    fn set_owned_attrs(&mut self, id: NodeId, list: Vec<Attribute>) -> bool {
        let Ok(index) = u32::try_from(self.owned_attrs.len()) else {
            return false;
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
        true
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
        let track_id = ns == AttrNamespace::None
            && name == atom::ID
            && !value.is_empty()
            && self.is_in_document_light_tree(id)
            && !self.has_attribute(id, atom::ID);
        let value_ref = self.alloc_str(value);
        let attr = Attribute {
            name,
            ns,
            prefix,
            xml_name,
            value: value_ref,
        };
        if attr_len == OWNED_ATTRS {
            if let Some(list) = self.owned_attrs.get_mut(attr_start as usize) {
                list.push(attr);
            }
            if track_id && value_ref.len > 0 {
                insert_id_entry(&mut self.id_map, value, id);
            }
            self.record_mutation(id);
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
            if track_id && value_ref.len > 0 {
                insert_id_entry(&mut self.id_map, value, id);
            }
            self.record_mutation(id);
            return;
        }
        let mut list = Vec::new();
        if list.try_reserve(len.saturating_add(4)).is_err()
            && list.try_reserve(len.saturating_add(1)).is_err()
        {
            self.dead_text_bytes += value_ref.len as usize;
            return;
        }
        list.extend_from_slice(self.attributes(id));
        list.push(attr);
        if self.set_owned_attrs(id, list) {
            self.dead_attr_entries += len;
            if track_id && value_ref.len > 0 {
                insert_id_entry(&mut self.id_map, value, id);
            }
            self.record_mutation(id);
            self.maybe_compact();
        } else {
            self.dead_text_bytes += value_ref.len as usize;
        }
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
        let old_ref = if attr_len == OWNED_ATTRS {
            self.owned_attrs
                .get(attr_start as usize)
                .and_then(|list| list.get(position))
                .map(|a| a.value)
        } else {
            self.attrs
                .get(attr_start as usize + position)
                .map(|a| a.value)
        };
        let Some(old_ref) = old_ref else {
            return;
        };
        let same_value = self.str_ref(old_ref) == value;
        if !same_value {
            let track_id = name == atom::ID && self.is_in_document_light_tree(id);
            if track_id {
                let old_str = str_ref_in(&self.text, old_ref);
                remove_id_entry(&mut self.id_map, old_str, id);
            }
            self.dead_text_bytes += old_ref.len as usize;
            let new_ref = self.alloc_str(value);
            let slot = if attr_len == OWNED_ATTRS {
                self.owned_attrs
                    .get_mut(attr_start as usize)
                    .and_then(|list| list.get_mut(position))
            } else {
                self.attrs.get_mut(attr_start as usize + position)
            };
            if let Some(slot) = slot {
                slot.value = new_ref;
            }
            if track_id && new_ref.len > 0 {
                let new_str = str_ref_in(&self.text, new_ref);
                insert_id_entry(&mut self.id_map, new_str, id);
            }
        }
        self.record_mutation(id);
        if !same_value {
            self.maybe_compact();
        }
    }

    /// Removes the attribute without a namespace called `name` from `element`.
    /// Returns `true` if an attribute was removed, or `false` if `element` is
    /// not an element or had no such attribute.
    pub fn remove_attribute(&mut self, element: NodeId, name: Atom) -> bool {
        let NodeData::Element {
            attr_len,
            attr_start,
            ..
        } = self.node(element).data
        else {
            return false;
        };
        let position = self
            .attributes(element)
            .iter()
            .position(|a| a.name == name && a.ns == AttrNamespace::None);
        let Some(position) = position else {
            return false;
        };
        let removed = if attr_len == OWNED_ATTRS {
            let Some(list) = self.owned_attrs.get_mut(attr_start as usize) else {
                return false;
            };
            if position >= list.len() {
                return false;
            }
            let attr = list.remove(position);
            if list.is_empty() {
                *list = Vec::new();
                self.dead_owned_attr_slots += 1;
                if let NodeData::Element {
                    attr_len,
                    attr_start,
                    ..
                } = &mut self.node_mut(element).data
                {
                    *attr_len = 0;
                    *attr_start = 0;
                }
            }
            attr
        } else {
            let start = attr_start as usize;
            let len = attr_len as usize;
            let Some(&attr) = self.attrs.get(start + position) else {
                return false;
            };
            if start + len > self.attrs.len() {
                return false;
            }
            self.attrs
                .copy_within(start + position + 1..start + len, start + position);
            if start + len == self.attrs.len() {
                self.attrs.pop();
            } else {
                self.dead_attr_entries += 1;
            }
            if let NodeData::Element {
                attr_len,
                attr_start,
                ..
            } = &mut self.node_mut(element).data
            {
                *attr_len -= 1;
                if *attr_len == 0 {
                    *attr_start = 0;
                }
            }
            attr
        };
        if name == atom::ID && self.is_in_document_light_tree(element) {
            let old_str = str_ref_in(&self.text, removed.value);
            remove_id_entry(&mut self.id_map, old_str, element);
            if let Some(new_ref) = self.element_id_str_ref(element)
                && new_ref.len > 0
            {
                let new_str = str_ref_in(&self.text, new_ref);
                insert_id_entry(&mut self.id_map, new_str, element);
            }
        }
        self.dead_text_bytes += removed.value.len as usize;
        self.record_mutation(element);
        self.maybe_compact();
        true
    }

    // ----- template contents -----

    /// The template contents fragment of a `template` element.
    pub fn template_contents(&self, id: NodeId) -> Option<NodeId> {
        self.templates.get(&id).copied()
    }

    /// Associates a fragment with a `template` element as its contents.
    pub fn set_template_contents(&mut self, template: NodeId, contents: NodeId) {
        self.templates.insert(template, contents);
        self.record_mutation(template);
    }

    // ----- changing the tree -----

    fn detach_links_only(&mut self, id: NodeId) {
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

    /// Removes a node from its parent. The node keeps its children.
    pub fn detach(&mut self, id: NodeId) {
        let Some(parent) = self.node(id).parent else {
            return;
        };
        if self.is_connected(id) {
            let was_in_light = self.is_in_document_light_tree(id);
            self.disconnect_subtree(id, was_in_light);
        }
        self.detach_links_only(id);
        self.record_mutation(parent);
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
        let old_parent = self.node(child).parent;
        let was_connected = self.is_connected(child);
        let was_in_light = was_connected && self.is_in_document_light_tree(child);
        self.detach_links_only(child);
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
        let now_connected = self.is_connected(parent);
        let now_in_light = now_connected && self.is_in_document_light_tree(parent);
        match (was_connected, now_connected) {
            (false, true) => self.connect_subtree(child, now_in_light),
            (true, false) => self.disconnect_subtree(child, was_in_light),
            (true, true) if was_in_light != now_in_light => {
                if now_in_light {
                    self.index_light_subtree_ids(child);
                } else {
                    self.unindex_light_subtree_ids(child);
                }
            }
            _ => {}
        }
        if let Some(op) = old_parent {
            self.mark_dirty(op);
        }
        self.mark_dirty(parent);
        self.mark_dirty(child);
        self.bump_epoch();
    }

    /// Moves every child of `from` to the end of `to`'s children, in order.
    pub fn reparent_children(&mut self, from: NodeId, to: NodeId) {
        if from == to {
            return;
        }
        let Some(first) = self.node(from).first_child else {
            return;
        };
        let from_connected = self.is_connected(from);
        let from_in_light = from_connected && self.is_in_document_light_tree(from);
        let to_connected = self.is_connected(to);
        let to_in_light = to_connected && self.is_in_document_light_tree(to);
        let last = self.node(from).last_child;
        let mut child = Some(first);
        while let Some(c) = child {
            let next = self.node(c).next_sibling;
            self.node_mut(c).parent = Some(to);
            match (from_connected, to_connected) {
                (false, true) => self.connect_subtree(c, to_in_light),
                (true, false) => self.disconnect_subtree(c, from_in_light),
                (true, true) if from_in_light != to_in_light => {
                    if to_in_light {
                        self.index_light_subtree_ids(c);
                    } else {
                        self.unindex_light_subtree_ids(c);
                    }
                }
                _ => {}
            }
            self.mark_dirty(c);
            child = next;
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
        self.mark_dirty(from);
        self.mark_dirty(to);
        self.bump_epoch();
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
                if data.is_empty() {
                    return true;
                }
                let end = start as usize + len as usize;
                let grown = u32::try_from(data.len())
                    .ok()
                    .and_then(|add| len.checked_add(add))
                    .filter(|new_len| start.checked_add(*new_len).is_some());
                let moved_to_owned = if end == self.text.len()
                    && let Some(new_len) = grown
                    && self.text.try_reserve(data.len()).is_ok()
                {
                    // Still the last thing in the buffer: grow in place.
                    self.text.push_str(data);
                    self.node_mut(id).data = NodeData::Text {
                        start,
                        len: new_len,
                    };
                    false
                } else {
                    // Something was written behind it. Give the node its own
                    // string so repeated appends stay linear.
                    let old = self.str_ref(StrRef { start, len });
                    let total = old.len().saturating_add(data.len());
                    let cap = total.saturating_mul(2);
                    let mut owned = String::new();
                    if owned.try_reserve(cap).is_err() && owned.try_reserve(total).is_err() {
                        return true;
                    }
                    owned.push_str(old);
                    owned.push_str(data);
                    if let Ok(index) = u32::try_from(self.owned_text.len()) {
                        self.owned_text.push(owned);
                        self.node_mut(id).data = NodeData::TextOwned(index);
                        self.dead_text_bytes += len as usize;
                        true
                    } else {
                        false
                    }
                };
                self.record_mutation(id);
                if moved_to_owned {
                    self.maybe_compact();
                }
                true
            }
            NodeData::TextOwned(index) => {
                if data.is_empty() {
                    return true;
                }
                if let Some(owned) = self.owned_text.get_mut(index as usize)
                    && owned.try_reserve(data.len()).is_ok()
                {
                    owned.push_str(data);
                }
                self.record_mutation(id);
                true
            }
            _ => false,
        }
    }

    /// Replaces a text node's data. Returns `false` if `node` is not a text
    /// node.
    pub fn set_text(&mut self, node: NodeId, data: &str) -> bool {
        match self.node(node).data {
            NodeData::Text { start, len } => {
                let same = self.str_ref(StrRef { start, len }) == data;
                if !same {
                    self.dead_text_bytes += len as usize;
                    let r = self.alloc_str(data);
                    self.node_mut(node).data = NodeData::Text {
                        start: r.start,
                        len: r.len,
                    };
                }
                self.record_mutation(node);
                if !same {
                    self.maybe_compact();
                }
                true
            }
            NodeData::TextOwned(index) => {
                if let Some(owned) = self.owned_text.get_mut(index as usize) {
                    owned.clear();
                    if owned.try_reserve(data.len()).is_ok() {
                        owned.push_str(data);
                    }
                    if owned.capacity() > data.len().saturating_mul(4).max(4096) {
                        owned.shrink_to_fit();
                    }
                }
                self.record_mutation(node);
                true
            }
            _ => false,
        }
    }

    /// Replaces a comment node's data. Returns `false` if `node` is not a
    /// comment node.
    pub fn set_comment(&mut self, node: NodeId, data: &str) -> bool {
        match self.node(node).data {
            NodeData::Comment { start, len } => {
                let same = self.str_ref(StrRef { start, len }) == data;
                if !same {
                    self.dead_text_bytes += len as usize;
                    let r = self.alloc_str(data);
                    self.node_mut(node).data = NodeData::Comment {
                        start: r.start,
                        len: r.len,
                    };
                }
                self.record_mutation(node);
                if !same {
                    self.maybe_compact();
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
        assert_eq!(size_of::<NodeId>(), 4);
        assert_eq!(size_of::<Option<NodeId>>(), 4);
        assert_eq!(size_of::<Attribute>(), 16);
        assert_eq!(size_of::<Atom>(), 4);
    }

    #[test]
    fn document_is_send_sync() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<Document>();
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
        assert!(!doc.remove_attribute(last, atom::ID));
        assert!(!doc.set_text(last, "x"));
        assert!(!doc.set_comment(last, "x"));
        assert!(!doc.is_connected(last));
        assert!(!doc.is_dirty(last));
        assert!(doc.elements_by_tag_name(last, "*").is_empty());
        assert!(doc.elements_by_class_name(last, "a").is_empty());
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

    #[test]
    fn remove_attribute_shared_and_owned() {
        let mut doc = Document::new();
        let a = doc.create_element(Namespace::Html, atom::A);
        let b = doc.create_element(Namespace::Html, atom::B);
        let txt = doc.create_text("hello");
        doc.append_child(doc.root(), a);
        doc.append_child(doc.root(), b);

        // Non-element / missing attribute return false and do not bump epoch.
        let e0 = doc.mutation_epoch();
        assert!(!doc.remove_attribute(txt, atom::ID));
        assert!(!doc.remove_attribute(a, atom::ID));
        assert_eq!(doc.mutation_epoch(), e0);

        // Shared attrs at the tail of `self.attrs`: pop reclaims immediately.
        doc.push_attribute(a, AttrNamespace::None, AttrPrefix::None, atom::HREF, "/1");
        doc.push_attribute(a, AttrNamespace::None, AttrPrefix::None, atom::TITLE, "mid");
        doc.push_attribute(a, AttrNamespace::None, AttrPrefix::None, atom::CLASS, "c");
        assert!(doc.remove_attribute(a, atom::TITLE));
        assert_eq!(doc.attributes(a).len(), 2);
        assert_eq!(doc.attribute(a, atom::HREF), Some("/1"));
        assert_eq!(doc.attribute(a, atom::TITLE), None);
        assert_eq!(doc.attribute(a, atom::CLASS), Some("c"));
        assert_eq!(doc.dead_bytes(), 3); // only "mid" in text; tail attr popped

        // Non-tail shared attrs (after `b` writes into `self.attrs`).
        doc.push_attribute(b, AttrNamespace::None, AttrPrefix::None, atom::ID, "bee");
        assert!(doc.remove_attribute(a, atom::HREF));
        assert_eq!(doc.attributes(a).len(), 1);
        assert_eq!(doc.attribute(a, atom::CLASS), Some("c"));
        assert_eq!(doc.attribute(b, atom::ID), Some("bee"));
        assert_eq!(doc.dead_bytes(), 3 + 2 + size_of::<Attribute>());

        // Move `a` to owned_attrs by pushing behind `b`, plus a namespaced attr
        // sharing the same local name (`xlink:href`).
        doc.push_attribute(a, AttrNamespace::XLink, AttrPrefix::XLink, atom::HREF, "xl");
        doc.push_attribute(a, AttrNamespace::None, AttrPrefix::None, atom::HREF, "bare");
        assert_eq!(doc.attributes(a).len(), 3);
        assert!(doc.remove_attribute(a, atom::HREF));
        // Namespaced `xlink:href` must remain untouched, bare `href` gone.
        assert_eq!(doc.attributes(a).len(), 2);
        assert_eq!(doc.attribute(a, atom::HREF), None);
        assert_eq!(doc.attributes(a)[1].ns, AttrNamespace::XLink);
        assert_eq!(doc.attr_value(&doc.attributes(a)[1]), "xl");
        assert!(!doc.remove_attribute(a, atom::HREF));

        // Removing all bare attrs leaves `xlink:href`; remove `class` too.
        assert!(doc.remove_attribute(a, atom::CLASS));
        assert_eq!(doc.attributes(a).len(), 1);
        assert_eq!(doc.attr_value(&doc.attributes(a)[0]), "xl");

        // Removing the sole attribute of an owned-attrs element resets it cleanly.
        let c = doc.create_element(Namespace::Html, atom::DIV);
        doc.push_attribute(c, AttrNamespace::None, AttrPrefix::None, atom::ID, "c1");
        let d = doc.create_element(Namespace::Html, atom::DIV);
        doc.push_attribute(d, AttrNamespace::None, AttrPrefix::None, atom::ID, "d1");
        doc.push_attribute(c, AttrNamespace::None, AttrPrefix::None, atom::CLASS, "c2");
        assert!(doc.remove_attribute(c, atom::ID));
        assert!(doc.remove_attribute(c, atom::CLASS));
        assert!(doc.attributes(c).is_empty());
        assert_eq!(doc.attribute(d, atom::ID), Some("d1"));
    }

    #[test]
    fn set_text_and_set_comment() {
        let mut doc = Document::new();
        let div = doc.create_element(Namespace::Html, atom::DIV);
        let text = doc.create_text("initial");
        let comment = doc.create_comment("first");
        doc.append_child(doc.root(), div);
        doc.append_child(div, text);
        doc.append_child(div, comment);

        // Wrong node kinds return false and do not bump epoch.
        let e0 = doc.mutation_epoch();
        assert!(!doc.set_text(div, "nope"));
        assert!(!doc.set_text(comment, "nope"));
        assert!(!doc.set_text(doc.root(), "nope"));
        assert!(!doc.set_comment(div, "nope"));
        assert!(!doc.set_comment(text, "nope"));
        assert!(!doc.set_comment(doc.root(), "nope"));
        assert_eq!(doc.mutation_epoch(), e0);

        // Mutating shared text accounts old bytes as dead.
        assert!(doc.set_text(text, "updated text"));
        assert_eq!(doc.text(text), Some("updated text"));
        assert_eq!(doc.dead_bytes(), "initial".len());
        assert_eq!(doc.mutation_epoch(), e0 + 1);

        // Setting same text does not create dead bytes, still bumps epoch.
        let dead_before = doc.dead_bytes();
        assert!(doc.set_text(text, "updated text"));
        assert_eq!(doc.dead_bytes(), dead_before);
        assert_eq!(doc.mutation_epoch(), e0 + 2);

        // Force `text` into TextOwned by writing behind it and appending.
        let _other = doc.create_text("behind");
        assert!(doc.append_to_text(text, " + more"));
        assert_eq!(doc.text(text), Some("updated text + more"));
        assert!(doc.set_text(text, "owned replaced"));
        assert_eq!(doc.text(text), Some("owned replaced"));

        // Large TextOwned shrunk when overwritten with a short string.
        let big = "a".repeat(32_768);
        assert!(doc.set_text(text, &big));
        let heap_big = doc.heap_bytes();
        assert!(doc.set_text(text, "tiny"));
        assert_eq!(doc.text(text), Some("tiny"));
        assert!(doc.heap_bytes() < heap_big);

        // Comment replacement.
        assert!(doc.set_comment(comment, "second comment"));
        assert_eq!(doc.comment(comment), Some("second comment"));
        assert!(doc.set_comment(comment, ""));
        assert_eq!(doc.comment(comment), Some(""));
    }

    #[test]
    fn mutation_epoch_and_dirty_tracking() {
        let mut doc = Document::new();
        assert_eq!(doc.mutation_epoch(), 0);
        assert!(doc.is_dirty_tracking_enabled());
        assert!(!doc.has_dirty_nodes());
        assert!(doc.take_dirty_nodes().is_empty());

        let div = doc.create_element(Namespace::Html, atom::DIV);
        let p = doc.create_element(Namespace::Html, atom::P);
        let text = doc.create_text("hi");
        let comment = doc.create_comment("c");
        // Creating detached nodes does not mutate the tree.
        assert_eq!(doc.mutation_epoch(), 0);
        assert!(!doc.has_dirty_nodes());

        // Structural mutations.
        doc.append_child(doc.root(), div);
        assert_eq!(doc.mutation_epoch(), 1);
        assert!(doc.has_dirty_nodes());
        assert!(doc.is_dirty(doc.root()));
        assert!(doc.is_dirty(div));
        assert_eq!(doc.take_dirty_nodes(), vec![doc.root(), div]);
        assert!(!doc.has_dirty_nodes());
        assert!(doc.take_dirty_nodes().is_empty());

        doc.append_child(div, p);
        doc.append_child(p, text);
        doc.append_child(div, comment);
        assert_eq!(doc.mutation_epoch(), 4);
        doc.clear_dirty();
        assert!(!doc.has_dirty_nodes());

        // Attribute mutation.
        doc.set_attribute(p, atom::CLASS, "hero");
        assert_eq!(doc.mutation_epoch(), 5);
        assert_eq!(doc.take_dirty_nodes(), vec![p]);

        doc.remove_attribute(p, atom::CLASS);
        assert_eq!(doc.mutation_epoch(), 6);
        assert_eq!(doc.take_dirty_nodes(), vec![p]);

        // Text and comment mutations.
        doc.set_text(text, "hello");
        assert_eq!(doc.mutation_epoch(), 7);
        assert_eq!(doc.take_dirty_nodes(), vec![text]);

        doc.append_to_text(text, "!");
        assert_eq!(doc.mutation_epoch(), 8);
        assert_eq!(doc.take_dirty_nodes(), vec![text]);

        doc.set_comment(comment, "updated");
        assert_eq!(doc.mutation_epoch(), 9);
        assert_eq!(doc.take_dirty_nodes(), vec![comment]);

        // Quirks mode mutation (no-op when unchanged).
        doc.set_quirks_mode(QuirksMode::NoQuirks);
        assert_eq!(doc.mutation_epoch(), 9);
        doc.set_quirks_mode(QuirksMode::Quirks);
        assert_eq!(doc.mutation_epoch(), 10);
        assert_eq!(doc.take_dirty_nodes(), vec![doc.root()]);

        // Destroying a dirty node clears it from the dirty set and marks its parent.
        doc.set_text(text, "soon gone");
        assert!(doc.is_dirty(text));
        doc.destroy_node(text);
        assert!(!doc.is_dirty(text));
        assert_eq!(doc.take_dirty_nodes(), vec![p]);

        // Detach of already-detached node is a no-op.
        let detached = doc.create_element(Namespace::Html, atom::SPAN);
        let e = doc.mutation_epoch();
        doc.detach(detached);
        assert_eq!(doc.mutation_epoch(), e);

        // Reparent marks source, target, and moved children.
        doc.clear_dirty();
        let target = doc.create_element(Namespace::Html, atom::SECTION);
        doc.append_child(doc.root(), target);
        doc.clear_dirty();
        doc.reparent_children(div, target);
        let dirty = doc.take_dirty_nodes();
        assert!(dirty.contains(&div));
        assert!(dirty.contains(&target));
        assert!(dirty.contains(&p));
        assert!(dirty.contains(&comment));

        // Compaction must NOT change `mutation_epoch`.
        let epoch_before_compact = doc.mutation_epoch();
        doc.compact();
        assert_eq!(doc.mutation_epoch(), epoch_before_compact);

        // Disabling dirty tracking stops recording and frees bitset storage.
        doc.enable_dirty_tracking(false);
        assert!(!doc.is_dirty_tracking_enabled());
        doc.set_attribute(p, atom::TITLE, "quiet");
        assert_eq!(doc.mutation_epoch(), epoch_before_compact + 1);
        assert!(!doc.has_dirty_nodes());
        assert!(doc.take_dirty_nodes().is_empty());

        // Re-enabling dirty tracking works cleanly.
        doc.enable_dirty_tracking(true);
        doc.set_attribute(p, atom::TITLE, "loud");
        assert_eq!(doc.take_dirty_nodes(), vec![p]);
    }

    #[test]
    fn shrink_to_fit_gives_back_slack_and_keeps_the_tree() {
        let mut doc = Document::new();
        let html = doc.create_element(Namespace::Html, atom::HTML);
        doc.append_child(doc.root(), html);
        let mut ids = Vec::new();
        for i in 0..1000 {
            let name = doc.intern(&format!("x-custom-{i}"));
            let el = doc.create_element(Namespace::Html, name);
            doc.push_attribute(
                el,
                AttrNamespace::None,
                AttrPrefix::None,
                atom::ID,
                &format!("id{i}"),
            );
            doc.append_child(html, el);
            doc.insert_text(el, None, &format!("text number {i}"));
            ids.push(el);
        }
        let before_html = doc.outer_html(doc.root());
        let before_epoch = doc.mutation_epoch();
        let before_heap = doc.heap_bytes();

        doc.shrink_to_fit();

        assert!(doc.heap_bytes() < before_heap);
        assert_eq!(doc.nodes.capacity(), doc.nodes.len());
        assert_eq!(doc.text.capacity(), doc.text.len());
        assert_eq!(doc.attrs.capacity(), doc.attrs.len());
        assert_eq!(doc.mutation_epoch(), before_epoch);
        assert_eq!(doc.outer_html(doc.root()), before_html);
        assert_eq!(doc.element_by_id("id999"), Some(ids[999]));
        assert_eq!(doc.lookup_atom("x-custom-5"), doc.element_name(ids[5]).map(|n| n.local));

        // The document stays fully usable: it grows again.
        let p = doc.create_element(Namespace::Html, atom::P);
        doc.append_child(html, p);
        doc.insert_text(p, None, "after");
        assert_eq!(doc.text(doc.first_child(p).unwrap()), Some("after"));
        doc.shrink_to_fit();
        assert_eq!(doc.text(doc.first_child(p).unwrap()), Some("after"));
    }

    #[test]
    fn compact_preserves_all_node_kinds_and_ids() {
        let mut doc = Document::new();
        doc.set_auto_compact_threshold(usize::MAX); // control compaction manually

        let dt_dead = doc.create_doctype("old", "pub", "sys");
        let dt_live = doc.create_doctype("html", "", "about:legacy-compat");
        let pi_dead = doc.create_processing_instruction("dead", "payload");
        let pi_live = doc.create_processing_instruction("xml-stylesheet", "href=\"a.css\"");

        let html = doc.create_element(Namespace::Html, atom::HTML);
        let body = doc.create_element(Namespace::Html, atom::BODY);
        let ex = doc.create_element_ns("urn:example", "ex", atom::DIV);
        let tpl = doc.create_element(Namespace::Html, atom::TEMPLATE);
        let tpl_frag = doc.create_fragment();
        let tpl_inner = doc.create_element(Namespace::Svg, atom::SVG);
        let dead_elem = doc.create_element(Namespace::Html, atom::P);
        let kept_text = doc.create_text("alpha");
        let kept_comment = doc.create_comment("kept comment");

        doc.append_child(doc.root(), dt_live);
        doc.append_child(doc.root(), pi_live);
        doc.append_child(doc.root(), html);
        doc.append_child(html, body);
        doc.append_child(body, ex);
        doc.append_child(body, kept_text);
        doc.append_child(body, kept_comment);
        doc.append_child(body, tpl);
        doc.set_template_contents(tpl, tpl_frag);
        doc.append_child(tpl_frag, tpl_inner);

        // Force `kept_text` into `owned_text` and `ex` into `owned_attrs`.
        doc.push_attribute(dead_elem, AttrNamespace::None, AttrPrefix::None, atom::ID, "dead");
        doc.push_attribute_ns(ex, "", "", atom::ID, "live-ex");
        doc.push_attribute_ns(ex, "urn:example", "ex", atom::CLASS, "cls");
        doc.push_attribute(
            dead_elem,
            AttrNamespace::None,
            AttrPrefix::None,
            atom::TITLE,
            &"x".repeat(4096),
        );
        doc.push_attribute(ex, AttrNamespace::None, AttrPrefix::None, atom::LANG, "en");
        doc.append_to_text(kept_text, " beta");

        // Destroy dead nodes leaving non-trailing free holes and dead side tables.
        doc.destroy_node(dt_dead);
        doc.destroy_node(pi_dead);
        doc.destroy_node(dead_elem);
        assert!(doc.dead_bytes() > 4096);

        let before_html = doc.outer_html(doc.root());
        let before_dump = doc.to_test_format(doc.root());
        let before_epoch = doc.mutation_epoch();
        let before_heap = doc.heap_bytes();

        doc.compact();

        assert_eq!(doc.dead_bytes(), 0);
        assert_eq!(doc.mutation_epoch(), before_epoch);
        assert!(doc.heap_bytes() < before_heap);
        assert_eq!(doc.outer_html(doc.root()), before_html);
        assert_eq!(doc.to_test_format(doc.root()), before_dump);

        // Every live NodeId and side table still resolves identically.
        assert_eq!(doc.doctype(dt_live).map(|d| &*d.name), Some("html"));
        assert_eq!(
            doc.processing_instruction(pi_live).map(|p| &*p.target),
            Some("xml-stylesheet")
        );
        assert_eq!(doc.text(kept_text), Some("alpha beta"));
        assert_eq!(doc.comment(kept_comment), Some("kept comment"));
        assert_eq!(doc.attribute(ex, atom::ID), Some("live-ex"));
        assert_eq!(doc.attribute(ex, atom::LANG), Some("en"));
        assert_eq!(doc.namespace_uri(ex), Some("urn:example"));
        assert_eq!(doc.element_prefix(ex), Some("ex"));
        assert_eq!(doc.template_contents(tpl), Some(tpl_frag));
        assert_eq!(doc.first_child(tpl_frag), Some(tpl_inner));
        assert_eq!(doc.element_by_id("live-ex"), Some(ex));

        // TextOwned and small owned_attrs were folded back into shared storage.
        assert!(doc.owned_text.is_empty());
        assert!(doc.owned_attrs.is_empty());

        // Reusing a non-trailing freed slot still works after compaction.
        let reused = doc.create_text("reused");
        assert!(reused == dt_dead || reused == pi_dead || reused == dead_elem);
        assert_eq!(doc.text(reused), Some("reused"));
    }

    #[test]
    fn maybe_compact_threshold_control() {
        let mut doc = Document::new();
        assert_eq!(doc.auto_compact_threshold(), 64 * 1024);
        doc.set_auto_compact_threshold(usize::MAX);
        assert_eq!(doc.auto_compact_threshold(), usize::MAX);

        let payload = "z".repeat(1024);
        for _ in 0..80 {
            let t = doc.create_text(&payload);
            doc.destroy_node(t);
        }
        assert_eq!(doc.dead_bytes(), 80 * 1024);
        assert!(!doc.maybe_compact());

        doc.set_auto_compact_threshold(64 * 1024);
        assert!(doc.maybe_compact());
        assert_eq!(doc.dead_bytes(), 0);
        // Second call has nothing left to compact.
        assert!(!doc.maybe_compact());
    }

    #[test]
    fn churn_auto_compaction_bounds_memory() {
        let mut doc = Document::new();

        // Build a rich live anchor subtree that must survive 50,000 churn cycles bit-for-bit.
        let dt = doc.create_doctype("html", "", "");
        doc.append_child(doc.root(), dt);
        let html = doc.create_element(Namespace::Html, atom::HTML);
        doc.append_child(doc.root(), html);
        let body = doc.create_element(Namespace::Html, atom::BODY);
        doc.append_child(html, body);
        let anchor = doc.create_element(Namespace::Html, atom::DIV);
        doc.push_attribute(anchor, AttrNamespace::None, AttrPrefix::None, atom::ID, "anchor");
        doc.push_attribute(
            anchor,
            AttrNamespace::None,
            AttrPrefix::None,
            atom::CLASS,
            "keep-me",
        );
        doc.append_child(body, anchor);
        let anchor_text = doc.create_text("Anchor text");
        doc.append_child(anchor, anchor_text);
        let anchor_comment = doc.create_comment("anchor comment");
        doc.append_child(anchor, anchor_comment);
        let tpl = doc.create_element(Namespace::Html, atom::TEMPLATE);
        let frag = doc.create_fragment();
        let tpl_span = doc.create_element(Namespace::Html, atom::SPAN);
        doc.append_child(frag, tpl_span);
        doc.set_template_contents(tpl, frag);
        doc.append_child(anchor, tpl);

        let scratch_host = doc.create_element(Namespace::Html, atom::SECTION);
        doc.append_child(body, scratch_host);

        let expected_html = doc.outer_html(doc.root());
        let expected_dump = doc.to_test_format(doc.root());

        // 50,000 create + mutate + destroy cycles (~13 MB of raw text & attr churn).
        let text_payload = "0123456789abcdef".repeat(5); // 80 bytes
        let comment_payload = "comment-payload-0123456789abcdef01234567"; // 40 bytes
        let mut peak_heap = 0usize;
        for i in 0..50_000u32 {
            let el = doc.create_element(Namespace::Html, atom::ARTICLE);
            let id_val = format!("temp-{i}");
            doc.push_attribute(el, AttrNamespace::None, AttrPrefix::None, atom::ID, &id_val);
            doc.push_attribute(
                el,
                AttrNamespace::None,
                AttrPrefix::None,
                atom::CLASS,
                "ephemeral item",
            );
            doc.append_child(scratch_host, el);
            let t = doc.create_text(&text_payload);
            let c = doc.create_comment(comment_payload);
            doc.append_child(el, t);
            doc.append_child(el, c);
            doc.set_text(t, "mutated-text-payload-0123456789abcdef");
            doc.set_attribute(el, atom::CLASS, "ephemeral updated");
            doc.destroy_subtree(el);
            peak_heap = peak_heap.max(doc.heap_bytes());
        }

        // Without reclamation this churn allocates >12 MB; auto-compaction must
        // keep peak memory tightly bounded under 512 KiB.
        assert!(
            peak_heap < 512 * 1024,
            "peak heap during 50k churn was {peak_heap} bytes"
        );

        doc.compact();
        assert_eq!(doc.dead_bytes(), 0);
        let final_heap = doc.heap_bytes();
        println!(
            "churn_50k: peak_heap={} B, final_heap={} B (11 live nodes)",
            peak_heap, final_heap
        );
        assert!(
            final_heap < 64 * 1024,
            "final heap after compact was {final_heap} bytes"
        );

        // Live nodes, IDs, attributes, text, comments, and serialization are preserved bit-for-bit.
        assert_eq!(doc.outer_html(doc.root()), expected_html);
        assert_eq!(doc.to_test_format(doc.root()), expected_dump);
        assert_eq!(doc.text(anchor_text), Some("Anchor text"));
        assert_eq!(doc.comment(anchor_comment), Some("anchor comment"));
        assert_eq!(doc.element_by_id("anchor"), Some(anchor));
        assert_eq!(doc.element_by_id("temp-0"), None);
        assert_eq!(doc.element_by_id("temp-49999"), None);
        assert_eq!(doc.live_node_count(), 11);
    }

    #[test]
    fn in_place_mutation_churn_bounds_memory() {
        let mut doc = Document::new();
        let el = doc.create_element(Namespace::Html, atom::DIV);
        let t = doc.create_text("init");
        let c = doc.create_comment("init");
        doc.append_child(doc.root(), el);
        doc.append_child(el, t);
        doc.append_child(el, c);
        doc.set_attribute(el, atom::STYLE, "color: red");

        let mut peak_heap = 0usize;
        for i in 0..50_000u32 {
            let v = format!("iteration-{i:06}-abcdefghijklmnopqrstuvwxyz");
            doc.set_text(t, &v);
            doc.set_comment(c, &v);
            doc.set_attribute(el, atom::STYLE, &v);
            peak_heap = peak_heap.max(doc.heap_bytes());
        }

        assert!(
            peak_heap < 512 * 1024,
            "peak heap during 50k in-place mutations was {peak_heap} bytes"
        );
        doc.compact();
        assert_eq!(doc.dead_bytes(), 0);
        println!(
            "in_place_50k: peak_heap={} B, final_heap={} B",
            peak_heap,
            doc.heap_bytes()
        );
        assert!(doc.heap_bytes() < 32 * 1024);
        assert_eq!(
            doc.text(t),
            Some("iteration-049999-abcdefghijklmnopqrstuvwxyz")
        );
        assert_eq!(
            doc.comment(c),
            Some("iteration-049999-abcdefghijklmnopqrstuvwxyz")
        );
        assert_eq!(
            doc.attribute(el, atom::STYLE),
            Some("iteration-049999-abcdefghijklmnopqrstuvwxyz")
        );
    }

    #[test]
    fn batch_destroy_100k_nodes_is_amortized_linear() {
        let mut doc = Document::new();
        let container = doc.create_element(Namespace::Html, atom::DIV);
        doc.append_child(doc.root(), container);

        let mut ids = Vec::with_capacity(100_000);
        for _ in 0..50_000 {
            let el = doc.create_element(Namespace::Html, atom::P);
            doc.push_attribute(el, AttrNamespace::None, AttrPrefix::None, atom::CLASS, "row");
            let txt = doc.create_text("some paragraph content for batch test");
            doc.append_child(el, txt);
            doc.append_child(container, el);
            ids.push(el);
            ids.push(txt);
        }
        assert_eq!(doc.live_node_count(), 100_002);
        let peak_heap = doc.heap_bytes();

        // Destroy all 100,000 nodes one by one in a loop.
        for id in ids {
            doc.destroy_node(id);
        }
        doc.compact();
        assert_eq!(doc.dead_bytes(), 0);
        assert_eq!(doc.live_node_count(), 2); // root + container
        assert_eq!(doc.node_count(), 2); // trailing Free slots trimmed
        println!(
            "batch_100k: peak_heap={} B, after_compact={} B",
            peak_heap,
            doc.heap_bytes()
        );
        assert!(
            doc.heap_bytes() * 20 < peak_heap,
            "expected compact to reclaim >95% of heap: peak={peak_heap}, after={}",
            doc.heap_bytes()
        );
    }

    #[test]
    fn element_by_id_edge_cases() {
        let mut doc = Document::new();

        // Empty id is always ignored per DOM spec.
        let empty_el = doc.create_element(Namespace::Html, atom::DIV);
        doc.set_attribute(empty_el, atom::ID, "");
        doc.append_child(doc.root(), empty_el);
        assert_eq!(doc.element_by_id(""), None);

        // Detached elements are never returned.
        let detached = doc.create_element(Namespace::Html, atom::DIV);
        doc.set_attribute(detached, atom::ID, "ghost");
        assert!(!doc.is_connected(detached));
        assert_eq!(doc.element_by_id("ghost"), None);

        // Template contents are not connected and never returned.
        let tpl = doc.create_element(Namespace::Html, atom::TEMPLATE);
        let frag = doc.create_fragment();
        let in_tpl = doc.create_element(Namespace::Html, atom::DIV);
        doc.set_attribute(in_tpl, atom::ID, "tpl-id");
        doc.append_child(frag, in_tpl);
        doc.set_template_contents(tpl, frag);
        doc.append_child(doc.root(), tpl);
        assert!(doc.is_connected(tpl));
        assert!(!doc.is_connected(frag));
        assert!(!doc.is_connected(in_tpl));
        assert_eq!(doc.element_by_id("tpl-id"), None);

        // Namespaced xml:id does not register in element_by_id.
        let xml_el = doc.create_element(Namespace::Html, atom::DIV);
        doc.push_attribute(xml_el, AttrNamespace::Xml, AttrPrefix::Xml, atom::ID, "xid");
        doc.append_child(doc.root(), xml_el);
        assert_eq!(doc.element_by_id("xid"), None);

        // Duplicate IDs: document tree order (ancestor before descendant,
        // deep earlier branch before shallow later branch).
        let branch1 = doc.create_element(Namespace::Html, atom::DIV);
        let deep1 = doc.create_element(Namespace::Html, atom::SPAN);
        let branch2 = doc.create_element(Namespace::Html, atom::DIV);
        doc.set_attribute(deep1, atom::ID, "dup");
        doc.set_attribute(branch2, atom::ID, "dup");
        doc.append_child(branch1, deep1);
        // Attach whole pre-built subtree `branch1` -> `deep1`.
        doc.append_child(doc.root(), branch1);
        doc.append_child(doc.root(), branch2);
        assert!(doc.is_connected(deep1));
        assert_eq!(doc.element_by_id("dup"), Some(deep1));

        // Ancestor with same ID comes before descendant.
        doc.set_attribute(branch1, atom::ID, "dup");
        assert_eq!(doc.element_by_id("dup"), Some(branch1));

        // Moving `branch2` before `branch1` makes `branch2` first in tree order.
        doc.insert_before(doc.root(), branch2, Some(branch1));
        assert_eq!(doc.element_by_id("dup"), Some(branch2));

        // Detaching `branch2` falls back to `branch1`.
        doc.detach(branch2);
        assert!(!doc.is_connected(branch2));
        assert_eq!(doc.element_by_id("dup"), Some(branch1));

        // Changing `branch1`'s id to "unique" falls back to `deep1` for "dup".
        doc.set_attribute(branch1, atom::ID, "unique");
        assert_eq!(doc.element_by_id("unique"), Some(branch1));
        assert_eq!(doc.element_by_id("dup"), Some(deep1));

        // Changing `branch1`'s id to "" removes it from the index.
        doc.set_attribute(branch1, atom::ID, "");
        assert_eq!(doc.element_by_id("unique"), None);

        // Destroying `branch1` (single node) orphans `deep1` -> `deep1` disconnects!
        doc.destroy_node(branch1);
        assert!(!doc.is_connected(deep1));
        assert_eq!(doc.element_by_id("dup"), None);

        // Re-attaching `deep1` re-indexes it.
        doc.append_child(doc.root(), deep1);
        assert!(doc.is_connected(deep1));
        assert_eq!(doc.element_by_id("dup"), Some(deep1));

        // Removing `id` attribute removes it; duplicate `id` attr fallback works.
        doc.push_attribute(deep1, AttrNamespace::None, AttrPrefix::None, atom::ID, "dup2");
        assert_eq!(doc.element_by_id("dup"), Some(deep1));
        assert_eq!(doc.element_by_id("dup2"), None);
        assert!(doc.remove_attribute(deep1, atom::ID));
        assert_eq!(doc.element_by_id("dup"), None);
        assert_eq!(doc.element_by_id("dup2"), Some(deep1));
        assert!(doc.remove_attribute(deep1, atom::ID));
        assert_eq!(doc.element_by_id("dup2"), None);

        // Reparenting between detached fragment and connected tree.
        let f = doc.create_fragment();
        let m1 = doc.create_element(Namespace::Html, atom::P);
        let m2 = doc.create_element(Namespace::Html, atom::P);
        doc.set_attribute(m1, atom::ID, "moved");
        doc.set_attribute(m2, atom::ID, "moved");
        doc.append_child(f, m1);
        doc.append_child(f, m2);
        assert_eq!(doc.element_by_id("moved"), None);
        doc.reparent_children(f, doc.root());
        assert_eq!(doc.element_by_id("moved"), Some(m1));
        doc.destroy_subtree(m1);
        assert_eq!(doc.element_by_id("moved"), Some(m2));
        doc.reparent_children(doc.root(), f);
        assert_eq!(doc.element_by_id("moved"), None);

        // Many (>32) duplicates exercise the pre-order walk fallback cleanly.
        let host = doc.create_element(Namespace::Html, atom::UL);
        doc.append_child(doc.root(), host);
        let mut dups = Vec::new();
        for _ in 0..60 {
            let li = doc.create_element(Namespace::Html, atom::LI);
            doc.set_attribute(li, atom::ID, "crowd");
            doc.append_child(host, li);
            dups.push(li);
        }
        assert_eq!(doc.element_by_id("crowd"), Some(dups[0]));
        doc.insert_before(host, dups[59], Some(dups[0]));
        assert_eq!(doc.element_by_id("crowd"), Some(dups[59]));
        doc.destroy_subtree(host);
        assert_eq!(doc.element_by_id("crowd"), None);
    }

    #[test]
    fn elements_by_tag_and_class_name() {
        let mut doc = Document::new();
        let body = doc.create_element(Namespace::Html, atom::BODY);
        let div1 = doc.create_element(Namespace::Html, atom::DIV);
        let span = doc.create_element(Namespace::Html, atom::SPAN);
        let svg = doc.create_element(Namespace::Svg, atom::FOREIGN_OBJECT);
        let xml_el = doc.create_element_ns("urn:example", "ex", atom::DIV);

        doc.set_attribute(div1, atom::CLASS, "card  primary\tActive");
        doc.set_attribute(span, atom::CLASS, "primary");
        doc.set_attribute(svg, atom::CLASS, "card active");

        doc.append_child(doc.root(), body);
        doc.append_child(body, div1);
        doc.append_child(div1, span);
        doc.append_child(body, svg);
        doc.append_child(body, xml_el);

        assert_eq!(
            doc.elements_by_tag_name(body, "*"),
            vec![div1, span, svg, xml_el]
        );
        // HTML elements match ASCII case-insensitively; SVG/XML case-sensitively.
        assert_eq!(doc.elements_by_tag_name(body, "DIV"), vec![div1]);
        assert_eq!(doc.elements_by_tag_name(body, "foreignObject"), vec![svg]);
        assert!(doc.elements_by_tag_name(body, "foreignobject").is_empty());
        assert_eq!(doc.elements_by_tag_name(body, "ex:div"), vec![xml_el]);

        // Class lookup: case-sensitive in no-quirks mode.
        assert!(doc.elements_by_class_name(body, "   ").is_empty());
        assert_eq!(
            doc.elements_by_class_name(body, "primary"),
            vec![div1, span]
        );
        assert_eq!(
            doc.elements_by_class_name(body, "card primary"),
            vec![div1]
        );
        assert_eq!(doc.elements_by_class_name(body, "card active"), vec![svg]);

        // ASCII case-insensitive in quirks mode.
        doc.set_quirks_mode(QuirksMode::Quirks);
        assert_eq!(
            doc.elements_by_class_name(body, "CARD active"),
            vec![div1, svg]
        );
    }

    #[test]
    fn adversarial_many_empty_nodes_plus_text_churn() {
        let mut doc = Document::new();
        let host = doc.create_element(Namespace::Html, atom::DIV);
        doc.append_child(doc.root(), host);
        for _ in 0..50_000 {
            let empty = doc.create_element(Namespace::Html, atom::SPAN);
            doc.append_child(host, empty);
        }
        let text = doc.create_text("init");
        doc.append_child(host, text);

        // 500 x 100 KiB = 50 MB of text churn on 1 node in a 50k-node doc.
        let chunk_a = "A".repeat(100 * 1024);
        let chunk_b = "B".repeat(100 * 1024);
        let mut peak_heap = 0usize;
        for i in 0..500 {
            doc.set_text(text, if i % 2 == 0 { &chunk_a } else { &chunk_b });
            peak_heap = peak_heap.max(doc.heap_bytes());
        }
        // 50k nodes ~ 1.6 MB + amortized dead budget (< 1 MB) << 50 MB raw churn.
        assert!(
            peak_heap < 6 * 1024 * 1024,
            "peak heap was {peak_heap} bytes"
        );
        doc.compact();
        assert_eq!(doc.dead_bytes(), 0);
        println!(
            "adversarial_50k_plus_50mb: peak_heap={} B, final_heap={} B",
            peak_heap,
            doc.heap_bytes()
        );
        assert_eq!(doc.text(text), Some(chunk_b.as_str()));
    }

    #[test]
    fn dirty_tracking_overhead_is_minimal() {
        let mut doc_on = Document::new();
        let mut doc_off = Document::new();
        doc_off.enable_dirty_tracking(false);

        for doc in [&mut doc_on, &mut doc_off] {
            let container = doc.create_element(Namespace::Html, atom::DIV);
            doc.append_child(doc.root(), container);
            for _ in 0..20_000 {
                let p = doc.create_element(Namespace::Html, atom::P);
                doc.append_child(container, p);
            }
        }
        let overhead = doc_on.heap_bytes().saturating_sub(doc_off.heap_bytes());
        println!(
            "dirty_20k: on={} B, off={} B, overhead={} B",
            doc_on.heap_bytes(),
            doc_off.heap_bytes(),
            overhead
        );
        // 20k bits = 2.5 KiB (<= 8 KiB with Vec growth slack) vs > 640 KiB of nodes.
        assert!(
            overhead <= 8 * 1024,
            "dirty tracking overhead was {overhead} bytes for 20k nodes"
        );
        assert_eq!(doc_on.take_dirty_nodes().len(), 20_002);
        assert!(doc_off.take_dirty_nodes().is_empty());
    }

    #[test]
    fn compact_preserves_huge_owned_attrs() {
        let mut doc = Document::new();
        let a = doc.create_element(Namespace::Html, atom::A);
        doc.append_child(doc.root(), a);
        for i in 0..66_000 {
            let name = doc.intern(&format!("x-{i}"));
            doc.push_attribute(a, AttrNamespace::None, AttrPrefix::None, name, "val");
        }
        // Create dead text/attrs alongside the 66,000-attr element.
        let trash = doc.create_text(&"t".repeat(100_000));
        doc.destroy_node(trash);

        doc.compact();
        assert_eq!(doc.dead_bytes(), 0);
        assert_eq!(doc.attributes(a).len(), 66_000);
        let first = doc.intern("x-0");
        let last = doc.intern("x-65999");
        assert_eq!(doc.attribute(a, first), Some("val"));
        assert_eq!(doc.attribute(a, last), Some("val"));
        assert_eq!(doc.owned_attrs.len(), 1);
    }
}
