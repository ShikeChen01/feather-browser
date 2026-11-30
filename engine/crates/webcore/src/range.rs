//! WHATWG DOM §5 `Range` (static boundary-point ranges) over a
//! [`feather_dom::Document`].
//!
//! Offsets into character data are UTF-16 code units, as in the DOM. An
//! offset that falls inside a supplementary character (between the two
//! surrogates) is rounded down to the character start, because Rust strings
//! cannot hold a lone surrogate.
//!
//! Every algorithm is iterative with capped walks: no native recursion over
//! DOM depth.
//!
//! A [`Range`] is a plain value (two boundary points). It stays *live* (DOM
//! §5.3: boundary points follow insertions, removals and text changes) when
//! it is kept in a [`LiveRanges`] set and the tree is changed through the
//! [`MutationObservers`] wrappers with that set as their [`TreeHooks`].
//! `feather-dom` itself does not notify anyone, so a change made directly
//! on the `Document` leaves ranges where they were.

use std::cmp::Ordering;
use std::collections::HashSet;
use std::fmt;

use feather_dom::{Document, NodeId, NodeKind};

use crate::mutation::{CharacterDataError, MutationObservers, TreeHooks, TreeMutationError, ensure_pre_insert_validity};

/// `Range.START_TO_START`.
pub const START_TO_START: u16 = 0;
/// `Range.START_TO_END`.
pub const START_TO_END: u16 = 1;
/// `Range.END_TO_END`.
pub const END_TO_END: u16 = 2;
/// `Range.END_TO_START`.
pub const END_TO_START: u16 = 3;

/// Cap on ancestor/sibling walks for a corrupted tree.
const MAX_WALK: usize = 1 << 22;

/// `Range` failures (DOMException names).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum RangeError {
    InvalidNodeType,
    IndexSize,
    NotSupported,
    WrongDocument,
    HierarchyRequest,
    InvalidState,
    NotFound,
    OutOfMemory,
}

impl fmt::Display for RangeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::InvalidNodeType => "InvalidNodeTypeError",
            Self::IndexSize => "IndexSizeError",
            Self::NotSupported => "NotSupportedError",
            Self::WrongDocument => "WrongDocumentError",
            Self::HierarchyRequest => "HierarchyRequestError",
            Self::InvalidState => "InvalidStateError",
            Self::NotFound => "NotFoundError",
            Self::OutOfMemory => "out of memory",
        })
    }
}

impl std::error::Error for RangeError {}

/// A (node, offset) boundary point.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct BoundaryPoint {
    pub node: NodeId,
    pub offset: u32,
}

impl BoundaryPoint {
    pub const fn new(node: NodeId, offset: u32) -> Self {
        Self { node, offset }
    }
}

// ----- tree helpers -----

fn walk_cap(doc: &Document) -> usize {
    doc.node_count().saturating_add(1).min(MAX_WALK)
}

/// The data of a character-data node (Text, Comment, ProcessingInstruction).
pub(crate) fn char_data(doc: &Document, node: NodeId) -> Option<&str> {
    match doc.kind(node) {
        NodeKind::Text => doc.text(node),
        NodeKind::Comment => doc.comment(node),
        NodeKind::ProcessingInstruction => doc.processing_instruction(node).map(|pi| &*pi.data),
        _ => None,
    }
}

fn is_char_data(doc: &Document, node: NodeId) -> bool {
    matches!(
        doc.kind(node),
        NodeKind::Text | NodeKind::Comment | NodeKind::ProcessingInstruction
    )
}

pub(crate) fn utf16_len(s: &str) -> usize {
    s.chars().map(char::len_utf16).sum()
}

/// Byte index for a UTF-16 offset (rounded down inside a surrogate pair,
/// clamped to the end).
pub(crate) fn utf16_to_byte(s: &str, offset: usize) -> usize {
    let mut units = 0usize;
    for (i, c) in s.char_indices() {
        let next = units + c.len_utf16();
        if next > offset {
            return i;
        }
        units = next;
    }
    s.len()
}

/// UTF-16 substring `[offset, offset + count)`.
pub(crate) fn substring_utf16(s: &str, offset: usize, count: usize) -> &str {
    let start = utf16_to_byte(s, offset);
    let end = utf16_to_byte(s, offset.saturating_add(count));
    s.get(start..end.max(start)).unwrap_or("")
}

fn to_u32(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

/// DOM node length: 0 for doctypes, UTF-16 length for character data,
/// otherwise the number of children.
pub fn node_length(doc: &Document, node: NodeId) -> u32 {
    match doc.kind(node) {
        NodeKind::Doctype => 0,
        NodeKind::Text | NodeKind::Comment | NodeKind::ProcessingInstruction => {
            to_u32(char_data(doc, node).map_or(0, utf16_len))
        }
        _ => to_u32(doc.children(node).take(MAX_WALK).count()),
    }
}

/// The index of `node` among its siblings.
pub fn node_index(doc: &Document, node: NodeId) -> u32 {
    let mut n = doc.prev_sibling(node);
    let mut i = 0usize;
    while let Some(p) = n {
        i += 1;
        if i >= MAX_WALK {
            break;
        }
        n = doc.prev_sibling(p);
    }
    to_u32(i)
}

fn child_at(doc: &Document, parent: NodeId, index: u32) -> Option<NodeId> {
    doc.children(parent).nth(index as usize)
}

/// Inclusive ancestors from `node` up to its root.
fn ancestors(doc: &Document, node: NodeId) -> Vec<NodeId> {
    let cap = walk_cap(doc);
    let mut out = Vec::new();
    let mut n = Some(node);
    while let Some(x) = n {
        if out.len() >= cap || out.try_reserve(1).is_err() {
            break;
        }
        out.push(x);
        n = doc.parent(x);
    }
    out
}

/// The root of `node`'s tree.
pub fn root_of(doc: &Document, node: NodeId) -> NodeId {
    let cap = walk_cap(doc);
    let mut n = node;
    let mut steps = 0usize;
    while let Some(p) = doc.parent(n) {
        n = p;
        steps += 1;
        if steps >= cap {
            break;
        }
    }
    n
}

fn is_inclusive_ancestor(doc: &Document, a: NodeId, b: NodeId) -> bool {
    crate::mutation::is_inclusive_ancestor(doc, a, b)
}

/// The next node in tree order after `node`'s subtree, staying inside
/// `root`.
pub(crate) fn next_after_subtree(doc: &Document, node: NodeId, root: NodeId) -> Option<NodeId> {
    let cap = walk_cap(doc);
    let mut n = node;
    for _ in 0..cap {
        if n == root {
            return None;
        }
        if let Some(s) = doc.next_sibling(n) {
            return Some(s);
        }
        n = doc.parent(n)?;
    }
    None
}

/// The next node in tree order (preorder), staying inside `root`.
pub(crate) fn next_preorder(doc: &Document, node: NodeId, root: NodeId) -> Option<NodeId> {
    doc.first_child(node)
        .or_else(|| next_after_subtree(doc, node, root))
}

/// The last inclusive descendant of `node` in tree order.
pub(crate) fn last_inclusive_descendant(doc: &Document, node: NodeId) -> NodeId {
    let cap = walk_cap(doc);
    let mut n = node;
    for _ in 0..cap {
        match doc.last_child(n) {
            Some(c) => n = c,
            None => break,
        }
    }
    n
}

/// The previous node in tree order, staying inside `root`.
pub(crate) fn prev_preorder(doc: &Document, node: NodeId, root: NodeId) -> Option<NodeId> {
    if node == root {
        return None;
    }
    match doc.prev_sibling(node) {
        Some(p) => Some(last_inclusive_descendant(doc, p)),
        None => doc.parent(node),
    }
}

/// Root-first inclusive ancestor chains of `a` and `b` and the length of
/// their common prefix (0 = different trees).
fn spines(doc: &Document, a: NodeId, b: NodeId) -> (Vec<NodeId>, Vec<NodeId>, usize) {
    let mut ca = ancestors(doc, a);
    let mut cb = ancestors(doc, b);
    ca.reverse();
    cb.reverse();
    let mut k = 0usize;
    while k < ca.len() && k < cb.len() && ca[k] == cb[k] {
        k += 1;
    }
    (ca, cb, k)
}

/// DOM §5.2 position of boundary point `a` relative to `b` (both must share
/// a root): `Less` = before, `Equal`, `Greater` = after.
pub fn compare_points(doc: &Document, a: BoundaryPoint, b: BoundaryPoint) -> Ordering {
    if a.node == b.node {
        return a.offset.cmp(&b.offset);
    }
    let (ca, cb, k) = spines(doc, a.node, b.node);
    if k == ca.len() {
        // a.node is an ancestor of b.node.
        return match cb.get(k) {
            Some(&child) if node_index(doc, child) < a.offset => Ordering::Greater,
            _ => Ordering::Less,
        };
    }
    if k == cb.len() {
        // b.node is an ancestor of a.node.
        return match ca.get(k) {
            Some(&child) if node_index(doc, child) < b.offset => Ordering::Less,
            _ => Ordering::Greater,
        };
    }
    if k == 0 {
        // Different roots: unordered; callers check roots first.
        return Ordering::Less;
    }
    node_index(doc, ca[k]).cmp(&node_index(doc, cb[k]))
}

/// A `Range`.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Range {
    start: BoundaryPoint,
    end: BoundaryPoint,
}

impl Range {
    /// `document.createRange()`: collapsed at (document, 0).
    pub fn new(doc: &Document) -> Self {
        let bp = BoundaryPoint::new(doc.root(), 0);
        Self { start: bp, end: bp }
    }

    /// A range collapsed at (`node`, `offset`).
    pub fn collapsed_at(doc: &Document, node: NodeId, offset: u32) -> Result<Self, RangeError> {
        let mut r = Self::new(doc);
        r.set_start(doc, node, offset)?;
        r.collapse(true);
        Ok(r)
    }

    pub fn start(&self) -> BoundaryPoint {
        self.start
    }

    pub fn end(&self) -> BoundaryPoint {
        self.end
    }

    pub fn start_container(&self) -> NodeId {
        self.start.node
    }

    pub fn start_offset(&self) -> u32 {
        self.start.offset
    }

    pub fn end_container(&self) -> NodeId {
        self.end.node
    }

    pub fn end_offset(&self) -> u32 {
        self.end.offset
    }

    /// `collapsed`.
    pub fn collapsed(&self) -> bool {
        self.start == self.end
    }

    /// The range's root.
    pub fn root(&self, doc: &Document) -> NodeId {
        root_of(doc, self.start.node)
    }

    fn check_point(doc: &Document, node: NodeId, offset: u32) -> Result<BoundaryPoint, RangeError> {
        if doc.kind(node) == NodeKind::Doctype {
            return Err(RangeError::InvalidNodeType);
        }
        if offset > node_length(doc, node) {
            return Err(RangeError::IndexSize);
        }
        Ok(BoundaryPoint::new(node, offset))
    }

    /// `setStart(node, offset)`.
    pub fn set_start(&mut self, doc: &Document, node: NodeId, offset: u32) -> Result<(), RangeError> {
        let bp = Self::check_point(doc, node, offset)?;
        if root_of(doc, node) != self.root(doc) || compare_points(doc, bp, self.end) == Ordering::Greater {
            self.end = bp;
        }
        self.start = bp;
        Ok(())
    }

    /// `setEnd(node, offset)`.
    pub fn set_end(&mut self, doc: &Document, node: NodeId, offset: u32) -> Result<(), RangeError> {
        let bp = Self::check_point(doc, node, offset)?;
        if root_of(doc, node) != self.root(doc) || compare_points(doc, bp, self.start) == Ordering::Less {
            self.start = bp;
        }
        self.end = bp;
        Ok(())
    }

    fn parent_and_index(doc: &Document, node: NodeId) -> Result<(NodeId, u32), RangeError> {
        let parent = doc.parent(node).ok_or(RangeError::InvalidNodeType)?;
        Ok((parent, node_index(doc, node)))
    }

    /// `setStartBefore(node)`.
    pub fn set_start_before(&mut self, doc: &Document, node: NodeId) -> Result<(), RangeError> {
        let (p, i) = Self::parent_and_index(doc, node)?;
        self.set_start(doc, p, i)
    }

    /// `setStartAfter(node)`.
    pub fn set_start_after(&mut self, doc: &Document, node: NodeId) -> Result<(), RangeError> {
        let (p, i) = Self::parent_and_index(doc, node)?;
        self.set_start(doc, p, i.saturating_add(1))
    }

    /// `setEndBefore(node)`.
    pub fn set_end_before(&mut self, doc: &Document, node: NodeId) -> Result<(), RangeError> {
        let (p, i) = Self::parent_and_index(doc, node)?;
        self.set_end(doc, p, i)
    }

    /// `setEndAfter(node)`.
    pub fn set_end_after(&mut self, doc: &Document, node: NodeId) -> Result<(), RangeError> {
        let (p, i) = Self::parent_and_index(doc, node)?;
        self.set_end(doc, p, i.saturating_add(1))
    }

    /// `collapse(toStart)`.
    pub fn collapse(&mut self, to_start: bool) {
        if to_start {
            self.end = self.start;
        } else {
            self.start = self.end;
        }
    }

    /// `selectNode(node)`.
    pub fn select_node(&mut self, doc: &Document, node: NodeId) -> Result<(), RangeError> {
        let (p, i) = Self::parent_and_index(doc, node)?;
        self.start = BoundaryPoint::new(p, i);
        self.end = BoundaryPoint::new(p, i.saturating_add(1));
        Ok(())
    }

    /// `selectNodeContents(node)`.
    pub fn select_node_contents(&mut self, doc: &Document, node: NodeId) -> Result<(), RangeError> {
        if doc.kind(node) == NodeKind::Doctype {
            return Err(RangeError::InvalidNodeType);
        }
        self.start = BoundaryPoint::new(node, 0);
        self.end = BoundaryPoint::new(node, node_length(doc, node));
        Ok(())
    }

    /// `commonAncestorContainer`.
    pub fn common_ancestor_container(&self, doc: &Document) -> NodeId {
        let (ca, cb, k) = spines(doc, self.start.node, self.end.node);
        match k.checked_sub(1) {
            Some(i) => ca.get(i).or(cb.get(i)).copied().unwrap_or(self.start.node),
            None => self.start.node,
        }
    }

    /// `compareBoundaryPoints(how, sourceRange)`: -1, 0 or 1.
    pub fn compare_boundary_points(
        &self,
        doc: &Document,
        how: u16,
        source: &Range,
    ) -> Result<i8, RangeError> {
        let (this_point, other_point) = match how {
            START_TO_START => (self.start, source.start),
            START_TO_END => (self.end, source.start),
            END_TO_END => (self.end, source.end),
            END_TO_START => (self.start, source.end),
            _ => return Err(RangeError::NotSupported),
        };
        if self.root(doc) != source.root(doc) {
            return Err(RangeError::WrongDocument);
        }
        Ok(match compare_points(doc, this_point, other_point) {
            Ordering::Less => -1,
            Ordering::Equal => 0,
            Ordering::Greater => 1,
        })
    }

    /// `isPointInRange(node, offset)`.
    pub fn is_point_in_range(&self, doc: &Document, node: NodeId, offset: u32) -> Result<bool, RangeError> {
        if root_of(doc, node) != self.root(doc) {
            return Ok(false);
        }
        let bp = Self::check_point(doc, node, offset)?;
        Ok(compare_points(doc, bp, self.start) != Ordering::Less
            && compare_points(doc, bp, self.end) != Ordering::Greater)
    }

    /// `comparePoint(node, offset)`: -1 before, 0 inside, 1 after.
    pub fn compare_point(&self, doc: &Document, node: NodeId, offset: u32) -> Result<i8, RangeError> {
        if root_of(doc, node) != self.root(doc) {
            return Err(RangeError::WrongDocument);
        }
        let bp = Self::check_point(doc, node, offset)?;
        if compare_points(doc, bp, self.start) == Ordering::Less {
            return Ok(-1);
        }
        if compare_points(doc, bp, self.end) == Ordering::Greater {
            return Ok(1);
        }
        Ok(0)
    }

    /// `intersectsNode(node)`.
    pub fn intersects_node(&self, doc: &Document, node: NodeId) -> bool {
        if root_of(doc, node) != self.root(doc) {
            return false;
        }
        let Some(parent) = doc.parent(node) else {
            return true;
        };
        let offset = node_index(doc, node);
        compare_points(doc, BoundaryPoint::new(parent, offset), self.end) == Ordering::Less
            && compare_points(doc, BoundaryPoint::new(parent, offset.saturating_add(1)), self.start)
                == Ordering::Greater
    }

    /// First node (in tree order) that may be contained in the range.
    fn first_candidate(&self, doc: &Document, root: NodeId) -> Option<NodeId> {
        let s = self.start;
        if is_char_data(doc, s.node) {
            return next_after_subtree(doc, s.node, root);
        }
        child_at(doc, s.node, s.offset).or_else(|| next_after_subtree(doc, s.node, root))
    }

    /// Exclusive tree-order stop node for containment scans.
    fn stop_node(&self, doc: &Document, root: NodeId) -> Option<NodeId> {
        let e = self.end;
        if is_char_data(doc, e.node) {
            return Some(e.node);
        }
        child_at(doc, e.node, e.offset).or_else(|| next_after_subtree(doc, e.node, root))
    }

    /// Nodes contained in the range whose parent is not contained, in tree
    /// order (DOM §5.5 "contained").
    pub fn contained_top_level_nodes(&self, doc: &Document) -> Result<Vec<NodeId>, RangeError> {
        let mut out = Vec::new();
        if self.collapsed() {
            return Ok(out);
        }
        let root = self.root(doc);
        let stop = self.stop_node(doc, root);
        let partial: HashSet<NodeId> = ancestors(doc, self.end.node).into_iter().collect();
        let mut cur = self.first_candidate(doc, root);
        let cap = walk_cap(doc);
        let mut steps = 0usize;
        while let Some(x) = cur {
            if Some(x) == stop || steps >= cap {
                break;
            }
            steps += 1;
            if partial.contains(&x) {
                cur = next_preorder(doc, x, root);
            } else {
                out.try_reserve(1).map_err(|_| RangeError::OutOfMemory)?;
                out.push(x);
                cur = next_after_subtree(doc, x, root);
            }
        }
        Ok(out)
    }

    /// `toString()` (stringifier).
    pub fn to_string(&self, doc: &Document) -> Result<String, RangeError> {
        let mut out = String::new();
        let mut push = |s: &str| -> Result<(), RangeError> {
            out.try_reserve(s.len()).map_err(|_| RangeError::OutOfMemory)?;
            out.push_str(s);
            Ok(())
        };
        let (s, e) = (self.start, self.end);
        if s.node == e.node && doc.kind(s.node) == NodeKind::Text {
            let data = doc.text(s.node).unwrap_or("");
            let count = e.offset.saturating_sub(s.offset) as usize;
            push(substring_utf16(data, s.offset as usize, count))?;
            return Ok(out);
        }
        if doc.kind(s.node) == NodeKind::Text {
            push(substring_utf16(doc.text(s.node).unwrap_or(""), s.offset as usize, usize::MAX))?;
        }
        if !self.collapsed() {
            let root = self.root(doc);
            let stop = self.stop_node(doc, root);
            let mut cur = self.first_candidate(doc, root);
            let cap = walk_cap(doc);
            let mut steps = 0usize;
            while let Some(x) = cur {
                if Some(x) == stop || steps >= cap {
                    break;
                }
                steps += 1;
                if doc.kind(x) == NodeKind::Text {
                    push(doc.text(x).unwrap_or(""))?;
                }
                cur = next_preorder(doc, x, root);
            }
        }
        if doc.kind(e.node) == NodeKind::Text {
            push(substring_utf16(doc.text(e.node).unwrap_or(""), 0, e.offset as usize))?;
        }
        Ok(out)
    }

    // ----- mutating the tree -----
    //
    // Each operation exists as `op(doc)` (no observers, no other live
    // objects), `op_observed(doc, observers)` and `op_with(doc, observers,
    // hooks)`. While an operation runs, the range itself is updated by the
    // live-range rules like every range in `hooks`, as the standard's
    // algorithms assume.

    /// `deleteContents()`. Returns the removed (detached, still allocated)
    /// top-level nodes so the host can destroy or keep them.
    pub fn delete_contents(&mut self, doc: &mut Document) -> Result<Vec<NodeId>, RangeError> {
        self.delete_contents_with(doc, &mut MutationObservers::new(), &mut ())
    }

    /// [`delete_contents`](Self::delete_contents) that queues mutation
    /// records.
    pub fn delete_contents_observed(
        &mut self,
        doc: &mut Document,
        observers: &mut MutationObservers,
    ) -> Result<Vec<NodeId>, RangeError> {
        self.delete_contents_with(doc, observers, &mut ())
    }

    /// [`delete_contents`](Self::delete_contents) with mutation records and
    /// live-object updates.
    pub fn delete_contents_with(
        &mut self,
        doc: &mut Document,
        observers: &mut MutationObservers,
        hooks: &mut dyn TreeHooks,
    ) -> Result<Vec<NodeId>, RangeError> {
        if self.collapsed() {
            return Ok(Vec::new());
        }
        let (os, oe) = (self.start, self.end);
        let mut hooks = SelfAndHooks { range: self, others: hooks };
        if os.node == oe.node && is_char_data(doc, os.node) {
            delete_data(doc, observers, &mut hooks, os.node, os.offset, oe.offset.saturating_sub(os.offset));
            return Ok(Vec::new());
        }
        let to_remove = hooks.range.contained_top_level_nodes(doc)?;
        let (new_node, new_offset) = collapse_point_after_removal(doc, os, oe);
        if is_char_data(doc, os.node) {
            delete_data(doc, observers, &mut hooks, os.node, os.offset, u32::MAX);
        }
        for &n in &to_remove {
            if let Some(p) = doc.parent(n) {
                let _ = observers.remove_child_hooked(doc, p, n, &mut hooks);
            }
        }
        if is_char_data(doc, oe.node) {
            delete_data(doc, observers, &mut hooks, oe.node, 0, oe.offset);
        }
        let bp = BoundaryPoint::new(new_node, new_offset);
        self.start = bp;
        self.end = bp;
        Ok(to_remove)
    }

    /// `cloneContents()`: returns a new detached `DocumentFragment`.
    ///
    /// DOM §5.5 "clone the contents" recurses once per partially contained
    /// ancestor; here the two partially contained spines (start side and end
    /// side) are walked iteratively from precomputed ancestor chains, so the
    /// cost is O(depth + cloned nodes) and the native stack stays flat.
    pub fn clone_contents(&self, doc: &mut Document) -> Result<NodeId, RangeError> {
        let mut copy = *self;
        copy.copy_or_extract(doc, &mut MutationObservers::new(), &mut (), false)
    }

    /// `extractContents()`: moves the range's contents into a new
    /// `DocumentFragment` (partially contained nodes are split: clones keep
    /// the part inside the range) and collapses the range.
    pub fn extract_contents(&mut self, doc: &mut Document) -> Result<NodeId, RangeError> {
        self.extract_contents_with(doc, &mut MutationObservers::new(), &mut ())
    }

    /// [`extract_contents`](Self::extract_contents) that queues mutation
    /// records.
    pub fn extract_contents_observed(
        &mut self,
        doc: &mut Document,
        observers: &mut MutationObservers,
    ) -> Result<NodeId, RangeError> {
        self.extract_contents_with(doc, observers, &mut ())
    }

    /// [`extract_contents`](Self::extract_contents) with mutation records and
    /// live-object updates.
    pub fn extract_contents_with(
        &mut self,
        doc: &mut Document,
        observers: &mut MutationObservers,
        hooks: &mut dyn TreeHooks,
    ) -> Result<NodeId, RangeError> {
        self.copy_or_extract(doc, observers, hooks, true)
    }

    /// DOM §5.5 "extract" (`extract = true`) and "clone the contents".
    fn copy_or_extract(
        &mut self,
        doc: &mut Document,
        observers: &mut MutationObservers,
        hooks: &mut dyn TreeHooks,
        extract: bool,
    ) -> Result<NodeId, RangeError> {
        let fragment = doc.create_fragment();
        if self.collapsed() {
            return Ok(fragment);
        }
        let (s, e) = (self.start, self.end);
        let mut hooks = SelfAndHooks { range: self, others: hooks };
        let mut cx = Contents {
            doc,
            observers,
            hooks: &mut hooks,
            extract,
        };
        if s.node == e.node && is_char_data(cx.doc, s.node) {
            let count = e.offset.saturating_sub(s.offset);
            let clone = clone_char_data(cx.doc, s.node, s.offset, count)?;
            cx.doc.append_child(fragment, clone);
            if extract {
                cx.delete(s.node, s.offset, count);
            }
            return Ok(fragment);
        }
        let (ca, cb, k) = spines(cx.doc, s.node, e.node);
        let common = k
            .checked_sub(1)
            .and_then(|i| ca.get(i).copied())
            .ok_or(RangeError::WrongDocument)?;
        let first_pcc = ca.get(k).copied();
        let last_pcc = cb.get(k).copied();
        let lo = match first_pcc {
            Some(f) => cx.doc.next_sibling(f),
            None => child_at(cx.doc, common, s.offset),
        };
        let hi = match last_pcc {
            Some(l) => Some(l),
            None => child_at(cx.doc, common, e.offset),
        };
        let contained = siblings_between(cx.doc, lo, hi)?;
        if contained.iter().any(|&c| cx.doc.kind(c) == NodeKind::Doctype) {
            return Err(RangeError::HierarchyRequest);
        }
        let new_point = extract.then(|| collapse_point_after_removal(cx.doc, s, e));
        if first_pcc.is_some() {
            cx.start_spine(ca.get(k..).unwrap_or(&[]), s, fragment)?;
        }
        for x in contained {
            cx.take(x, fragment)?;
        }
        if last_pcc.is_some() {
            cx.end_spine(cb.get(k..).unwrap_or(&[]), e, fragment)?;
        }
        if let Some((node, offset)) = new_point {
            let bp = BoundaryPoint::new(node, offset);
            self.start = bp;
            self.end = bp;
        }
        Ok(fragment)
    }

    /// `insertNode(node)` (DOM §5.5 "insert").
    pub fn insert_node(&mut self, doc: &mut Document, node: NodeId) -> Result<(), RangeError> {
        self.insert_node_with(doc, &mut MutationObservers::new(), &mut (), node)
    }

    /// [`insert_node`](Self::insert_node) with mutation records and
    /// live-object updates.
    pub fn insert_node_with(
        &mut self,
        doc: &mut Document,
        observers: &mut MutationObservers,
        hooks: &mut dyn TreeHooks,
        node: NodeId,
    ) -> Result<(), RangeError> {
        let start = self.start;
        let start_kind = doc.kind(start.node);
        // Step 1.
        if matches!(start_kind, NodeKind::ProcessingInstruction | NodeKind::Comment)
            || (start_kind == NodeKind::Text && doc.parent(start.node).is_none())
            || start.node == node
        {
            return Err(RangeError::HierarchyRequest);
        }
        // Steps 2-5.
        let mut reference = if start_kind == NodeKind::Text {
            Some(start.node)
        } else {
            child_at(doc, start.node, start.offset)
        };
        let parent = match reference {
            Some(r) => doc.parent(r).ok_or(RangeError::HierarchyRequest)?,
            None => start.node,
        };
        // Step 6.
        ensure_pre_insert_validity(doc, parent, node, reference).map_err(tree_error)?;
        let mut hooks = SelfAndHooks {
            range: self,
            others: &mut *hooks,
        };
        // Step 7.
        if start_kind == NodeKind::Text {
            let split = observers
                .split_text(doc, start.node, start.offset, &mut hooks)
                .map_err(|e| match e {
                    CharacterDataError::IndexSize => RangeError::IndexSize,
                    _ => RangeError::OutOfMemory,
                })?;
            reference = Some(split);
        }
        // Step 8.
        if reference == Some(node) {
            reference = doc.next_sibling(node);
        }
        // Step 9.
        if let Some(old_parent) = doc.parent(node) {
            observers
                .remove_child_hooked(doc, old_parent, node, &mut hooks)
                .map_err(tree_error)?;
        }
        // Steps 10-11.
        let mut new_offset = match reference {
            Some(r) => node_index(doc, r),
            None => node_length(doc, parent),
        };
        new_offset = new_offset.saturating_add(if doc.kind(node) == NodeKind::DocumentFragment {
            node_length(doc, node)
        } else {
            1
        });
        // Step 12.
        observers
            .insert_before_hooked(doc, parent, node, reference, &mut hooks)
            .map_err(tree_error)?;
        // Step 13.
        if self.collapsed() {
            self.end = BoundaryPoint::new(parent, new_offset);
        }
        Ok(())
    }

    /// `surroundContents(newParent)` (DOM §5.5).
    pub fn surround_contents(&mut self, doc: &mut Document, new_parent: NodeId) -> Result<(), RangeError> {
        self.surround_contents_with(doc, &mut MutationObservers::new(), &mut (), new_parent)
    }

    /// [`surround_contents`](Self::surround_contents) with mutation records
    /// and live-object updates.
    pub fn surround_contents_with(
        &mut self,
        doc: &mut Document,
        observers: &mut MutationObservers,
        hooks: &mut dyn TreeHooks,
        new_parent: NodeId,
    ) -> Result<(), RangeError> {
        // Step 1: a non-Text node is partially contained.
        let (ca, cb, k) = spines(doc, self.start.node, self.end.node);
        let partial_non_text = ca
            .get(k..)
            .into_iter()
            .chain(cb.get(k..))
            .flatten()
            .any(|&n| doc.kind(n) != NodeKind::Text);
        if partial_non_text {
            return Err(RangeError::InvalidState);
        }
        // Step 2.
        if matches!(
            doc.kind(new_parent),
            NodeKind::Document | NodeKind::Doctype | NodeKind::DocumentFragment
        ) {
            return Err(RangeError::InvalidNodeType);
        }
        // Step 3.
        let fragment = self.extract_contents_with(doc, observers, hooks)?;
        // Step 4.
        if doc.first_child(new_parent).is_some() {
            let mut both = SelfAndHooks {
                range: self,
                others: &mut *hooks,
            };
            observers
                .replace_all_hooked(doc, new_parent, None, &mut both)
                .map_err(tree_error)?;
        }
        // Step 5.
        self.insert_node_with(doc, observers, hooks, new_parent)?;
        // Step 6.
        {
            let mut both = SelfAndHooks {
                range: self,
                others: &mut *hooks,
            };
            observers
                .append_child_hooked(doc, new_parent, fragment, &mut both)
                .map_err(tree_error)?;
        }
        // Step 7.
        self.select_node(doc, new_parent)
    }

    // ----- live-range rules (DOM §4.2.3, §4.10, §4.11) -----

    fn update_points(&mut self, mut f: impl FnMut(&mut BoundaryPoint)) {
        f(&mut self.start);
        f(&mut self.end);
    }

    /// "Remove" steps 4-7: `node`, the child of `parent` at `index`, is
    /// about to be removed.
    pub fn on_remove(&mut self, doc: &Document, parent: NodeId, index: u32, node: NodeId) {
        self.update_points(|bp| {
            if is_inclusive_ancestor(doc, node, bp.node) {
                *bp = BoundaryPoint::new(parent, index);
            }
            if bp.node == parent && bp.offset > index {
                bp.offset -= 1;
            }
        });
    }

    /// "Insert" step 5: `count` nodes are about to be inserted into `parent`
    /// before the child at `index`.
    pub fn on_insert(&mut self, parent: NodeId, index: u32, count: u32) {
        self.update_points(|bp| {
            if bp.node == parent && bp.offset > index {
                bp.offset = bp.offset.saturating_add(count);
            }
        });
    }

    /// "Replace data" steps 8-11.
    pub fn on_replace_data(&mut self, node: NodeId, offset: u32, count: u32, added: u32) {
        let end = offset.saturating_add(count);
        self.update_points(|bp| {
            if bp.node != node {
                return;
            }
            if bp.offset > offset && bp.offset <= end {
                bp.offset = offset;
            } else if bp.offset > end {
                bp.offset = bp.offset.saturating_add(added).saturating_sub(count);
            }
        });
    }

    /// "Split a Text node" steps 7.2-7.5.
    pub fn on_split_text(&mut self, node: NodeId, offset: u32, new_node: NodeId, parent: NodeId, index: u32) {
        self.update_points(|bp| {
            if bp.node == node && bp.offset > offset {
                *bp = BoundaryPoint::new(new_node, bp.offset - offset);
            }
        });
        self.update_points(|bp| {
            if bp.node == parent && bp.offset == index.saturating_add(1) {
                bp.offset = bp.offset.saturating_add(1);
            }
        });
    }
}

impl TreeHooks for Range {
    fn before_remove(&mut self, doc: &Document, parent: NodeId, index: u32, node: NodeId) {
        self.on_remove(doc, parent, index, node);
    }

    fn before_insert(&mut self, _doc: &Document, parent: NodeId, index: u32, count: u32) {
        self.on_insert(parent, index, count);
    }

    fn replaced_data(&mut self, _doc: &Document, node: NodeId, offset: u32, count: u32, added: u32) {
        self.on_replace_data(node, offset, count, added);
    }

    fn split_text(&mut self, _doc: &Document, node: NodeId, offset: u32, new_node: NodeId, parent: NodeId, index: u32) {
        self.on_split_text(node, offset, new_node, parent, index);
    }
}

/// A range being operated on plus the other live objects: both follow the
/// live-range rules during the operation.
struct SelfAndHooks<'a, 'b> {
    range: &'a mut Range,
    others: &'b mut dyn TreeHooks,
}

impl TreeHooks for SelfAndHooks<'_, '_> {
    fn before_remove(&mut self, doc: &Document, parent: NodeId, index: u32, node: NodeId) {
        self.range.on_remove(doc, parent, index, node);
        self.others.before_remove(doc, parent, index, node);
    }

    fn before_insert(&mut self, doc: &Document, parent: NodeId, index: u32, count: u32) {
        self.range.on_insert(parent, index, count);
        self.others.before_insert(doc, parent, index, count);
    }

    fn replaced_data(&mut self, doc: &Document, node: NodeId, offset: u32, count: u32, added: u32) {
        self.range.on_replace_data(node, offset, count, added);
        self.others.replaced_data(doc, node, offset, count, added);
    }

    fn split_text(&mut self, doc: &Document, node: NodeId, offset: u32, new_node: NodeId, parent: NodeId, index: u32) {
        self.range.on_split_text(node, offset, new_node, parent, index);
        self.others.split_text(doc, node, offset, new_node, parent, index);
    }
}

fn tree_error(e: TreeMutationError) -> RangeError {
    match e {
        TreeMutationError::HierarchyRequest => RangeError::HierarchyRequest,
        TreeMutationError::NotFound => RangeError::NotFound,
        TreeMutationError::OutOfMemory => RangeError::OutOfMemory,
    }
}

/// `deleteContents` / `extract` steps computing where the range collapses:
/// the start, if the start node is an inclusive ancestor of the end node;
/// otherwise just after the start node's highest ancestor that is not an
/// inclusive ancestor of the end node.
fn collapse_point_after_removal(doc: &Document, os: BoundaryPoint, oe: BoundaryPoint) -> (NodeId, u32) {
    let end_ancestors: HashSet<NodeId> = ancestors(doc, oe.node).into_iter().collect();
    if end_ancestors.contains(&os.node) {
        return (os.node, os.offset);
    }
    let cap = walk_cap(doc);
    let mut reference = os.node;
    for _ in 0..cap {
        match doc.parent(reference) {
            Some(p) if !end_ancestors.contains(&p) => reference = p,
            _ => break,
        }
    }
    let parent = doc.parent(reference).unwrap_or(reference);
    (parent, node_index(doc, reference).saturating_add(1))
}

/// "Replace data" with the empty string. Processing-instruction data is
/// immutable in `feather-dom` and is left unchanged.
fn delete_data(
    doc: &mut Document,
    observers: &mut MutationObservers,
    hooks: &mut dyn TreeHooks,
    node: NodeId,
    offset: u32,
    count: u32,
) {
    let _ = observers.replace_data_hooked(doc, node, offset, count, "", hooks);
}

/// The state of one clone-the-contents / extract run.
struct Contents<'d, 'o, 'h> {
    doc: &'d mut Document,
    observers: &'o mut MutationObservers,
    hooks: &'h mut dyn TreeHooks,
    extract: bool,
}

impl Contents<'_, '_, '_> {
    /// Deep-clones `x` into `dest`, or moves it there when extracting.
    fn take(&mut self, x: NodeId, dest: NodeId) -> Result<(), RangeError> {
        if self.extract {
            if let Some(p) = self.doc.parent(x) {
                self.observers
                    .remove_child_hooked(self.doc, p, x, self.hooks)
                    .map_err(tree_error)?;
            }
            self.doc.append_child(dest, x);
        } else {
            let c = self.doc.clone_subtree(x).ok_or(RangeError::HierarchyRequest)?;
            self.doc.append_child(dest, c);
        }
        Ok(())
    }

    fn delete(&mut self, node: NodeId, offset: u32, count: u32) {
        delete_data(self.doc, self.observers, self.hooks, node, offset, count);
    }

    /// The start-side spine `spine[0]` (child of the common ancestor) ..
    /// `spine[last]` (= start node): each level gets a shallow clone holding
    /// the next level's clone followed by the following siblings. Mutations
    /// run deepest level first, the order of the standard's recursion.
    fn start_spine(&mut self, spine: &[NodeId], s: BoundaryPoint, dest: NodeId) -> Result<(), RangeError> {
        let mut pending: Vec<(NodeId, Option<NodeId>)> = Vec::new();
        let mut parent_clone = dest;
        for (j, &f) in spine.iter().enumerate() {
            let is_last = j + 1 == spine.len();
            if is_last && is_char_data(self.doc, f) {
                let clone = clone_char_data(self.doc, f, s.offset, u32::MAX)?;
                self.doc.append_child(parent_clone, clone);
                if self.extract {
                    self.delete(f, s.offset, u32::MAX);
                }
                break;
            }
            let clone = shallow_clone(self.doc, f)?;
            self.doc.append_child(parent_clone, clone);
            let lo = if is_last {
                child_at(self.doc, f, s.offset)
            } else {
                spine.get(j + 1).and_then(|&n| self.doc.next_sibling(n))
            };
            pending.try_reserve(1).map_err(|_| RangeError::OutOfMemory)?;
            pending.push((clone, lo));
            parent_clone = clone;
        }
        for (clone, lo) in pending.into_iter().rev() {
            for x in siblings_between(self.doc, lo, None)? {
                self.take(x, clone)?;
            }
        }
        Ok(())
    }

    /// The end-side spine: each level gets the children before the next
    /// spine node, then the next level's clone.
    fn end_spine(&mut self, spine: &[NodeId], e: BoundaryPoint, dest: NodeId) -> Result<(), RangeError> {
        let mut parent_clone = dest;
        for (j, &g) in spine.iter().enumerate() {
            let is_last = j + 1 == spine.len();
            if is_last && is_char_data(self.doc, g) {
                let clone = clone_char_data(self.doc, g, 0, e.offset)?;
                self.doc.append_child(parent_clone, clone);
                if self.extract {
                    self.delete(g, 0, e.offset);
                }
                break;
            }
            let clone = shallow_clone(self.doc, g)?;
            self.doc.append_child(parent_clone, clone);
            let hi = if is_last {
                child_at(self.doc, g, e.offset)
            } else {
                spine.get(j + 1).copied()
            };
            for x in siblings_between(self.doc, self.doc.first_child(g), hi)? {
                self.take(x, clone)?;
            }
            parent_clone = clone;
        }
        Ok(())
    }
}

/// Handle for a range in [`LiveRanges`].
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
pub struct RangeId(u64);

impl RangeId {
    pub const fn get(self) -> u64 {
        self.0
    }
}

/// The live ranges of a document (DOM §5.3): every tree mutation done
/// through the [`MutationObservers`] wrappers with this set as its
/// [`TreeHooks`] keeps them in place. A binding stores one `RangeId` per
/// JavaScript `Range` and [`remove`](Self::remove)s it when the wrapper is
/// collected.
#[derive(Clone, Debug, Default)]
pub struct LiveRanges {
    next: u64,
    ranges: std::collections::BTreeMap<RangeId, Range>,
}

impl LiveRanges {
    pub fn new() -> Self {
        Self::default()
    }

    /// `document.createRange()`.
    pub fn create(&mut self, doc: &Document) -> RangeId {
        self.insert(Range::new(doc))
    }

    /// Adds an existing range (e.g. `range.cloneRange()`).
    pub fn insert(&mut self, range: Range) -> RangeId {
        self.next = self.next.saturating_add(1);
        let id = RangeId(self.next);
        self.ranges.insert(id, range);
        id
    }

    pub fn get(&self, id: RangeId) -> Option<&Range> {
        self.ranges.get(&id)
    }

    /// For the boundary setters (`setStart`, `selectNode`, ...), which do not
    /// mutate the tree.
    pub fn get_mut(&mut self, id: RangeId) -> Option<&mut Range> {
        self.ranges.get_mut(&id)
    }

    pub fn remove(&mut self, id: RangeId) -> Option<Range> {
        self.ranges.remove(&id)
    }

    pub fn len(&self) -> usize {
        self.ranges.len()
    }

    pub fn is_empty(&self) -> bool {
        self.ranges.is_empty()
    }

    /// Runs a tree-mutating range operation on range `id`, with every other
    /// live range (and `extra`, e.g. the node iterators) updated as the tree
    /// changes. Returns `None` for an unknown id.
    ///
    /// ```text
    /// ranges.with_range(id, &mut iterators, |r, hooks| {
    ///     r.delete_contents_with(doc, observers, hooks)
    /// });
    /// ```
    pub fn with_range<R>(
        &mut self,
        id: RangeId,
        extra: &mut dyn TreeHooks,
        op: impl FnOnce(&mut Range, &mut dyn TreeHooks) -> R,
    ) -> Option<R> {
        let mut range = self.ranges.remove(&id)?;
        let result = {
            let mut hooks = (&mut *self, extra);
            op(&mut range, &mut hooks)
        };
        self.ranges.insert(id, range);
        Some(result)
    }
}

impl TreeHooks for LiveRanges {
    fn wants_tree_updates(&self) -> bool {
        !self.ranges.is_empty()
    }

    fn before_remove(&mut self, doc: &Document, parent: NodeId, index: u32, node: NodeId) {
        for r in self.ranges.values_mut() {
            r.on_remove(doc, parent, index, node);
        }
    }

    fn before_insert(&mut self, _doc: &Document, parent: NodeId, index: u32, count: u32) {
        for r in self.ranges.values_mut() {
            r.on_insert(parent, index, count);
        }
    }

    fn replaced_data(&mut self, _doc: &Document, node: NodeId, offset: u32, count: u32, added: u32) {
        for r in self.ranges.values_mut() {
            r.on_replace_data(node, offset, count, added);
        }
    }

    fn split_text(&mut self, _doc: &Document, node: NodeId, offset: u32, new_node: NodeId, parent: NodeId, index: u32) {
        for r in self.ranges.values_mut() {
            r.on_split_text(node, offset, new_node, parent, index);
        }
    }
}

/// Siblings from `lo` (inclusive) up to `hi` (exclusive).
fn siblings_between(doc: &Document, lo: Option<NodeId>, hi: Option<NodeId>) -> Result<Vec<NodeId>, RangeError> {
    let mut out = Vec::new();
    let mut c = lo;
    let cap = walk_cap(doc);
    while let Some(x) = c {
        if Some(x) == hi || out.len() >= cap {
            break;
        }
        out.try_reserve(1).map_err(|_| RangeError::OutOfMemory)?;
        out.push(x);
        c = doc.next_sibling(x);
    }
    Ok(out)
}

fn shallow_clone(doc: &mut Document, node: NodeId) -> Result<NodeId, RangeError> {
    match doc.kind(node) {
        NodeKind::Element => doc.clone_element_shallow(node).ok_or(RangeError::HierarchyRequest),
        NodeKind::DocumentFragment => Ok(doc.create_fragment()),
        NodeKind::Text | NodeKind::Comment | NodeKind::ProcessingInstruction => {
            clone_char_data(doc, node, 0, u32::MAX)
        }
        NodeKind::Doctype | NodeKind::Document => Err(RangeError::HierarchyRequest),
    }
}

fn clone_char_data(doc: &mut Document, node: NodeId, offset: u32, count: u32) -> Result<NodeId, RangeError> {
    let data = substring_utf16(char_data(doc, node).unwrap_or(""), offset as usize, count as usize);
    let mut owned = String::new();
    owned
        .try_reserve_exact(data.len())
        .map_err(|_| RangeError::OutOfMemory)?;
    owned.push_str(data);
    match doc.kind(node) {
        NodeKind::Text => Ok(doc.create_text(&owned)),
        NodeKind::Comment => Ok(doc.create_comment(&owned)),
        NodeKind::ProcessingInstruction => {
            let target = doc
                .processing_instruction(node)
                .map(|pi| pi.target.to_string())
                .unwrap_or_default();
            Ok(doc.create_processing_instruction(&target, &owned))
        }
        _ => Err(RangeError::HierarchyRequest),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::serialize::serialize_children;
    use feather_dom::{Namespace, atom};

    /// `<div><p>Hello <b>big</b> world</p><p>Second</p></div>`
    struct Fixture {
        doc: Document,
        div: NodeId,
        p1: NodeId,
        hello: NodeId,
        b: NodeId,
        big: NodeId,
        world: NodeId,
        p2: NodeId,
        second: NodeId,
    }

    fn fixture() -> Fixture {
        let mut doc = Document::new();
        let div = doc.create_element(Namespace::Html, atom::DIV);
        doc.append_child(doc.root(), div);
        let p1 = doc.create_element(Namespace::Html, atom::P);
        let p2 = doc.create_element(Namespace::Html, atom::P);
        let b_atom = doc.intern("b");
        let b = doc.create_element(Namespace::Html, b_atom);
        let hello = doc.create_text("Hello ");
        let big = doc.create_text("big");
        let world = doc.create_text(" world");
        let second = doc.create_text("Second");
        doc.append_child(div, p1);
        doc.append_child(div, p2);
        doc.append_child(p1, hello);
        doc.append_child(p1, b);
        doc.append_child(b, big);
        doc.append_child(p1, world);
        doc.append_child(p2, second);
        Fixture {
            doc,
            div,
            p1,
            hello,
            b,
            big,
            world,
            p2,
            second,
        }
    }

    #[test]
    fn boundary_point_comparison() {
        let f = fixture();
        let d = &f.doc;
        let bp = BoundaryPoint::new;
        assert_eq!(compare_points(d, bp(f.hello, 1), bp(f.hello, 3)), Ordering::Less);
        assert_eq!(compare_points(d, bp(f.p1, 0), bp(f.hello, 0)), Ordering::Less);
        assert_eq!(compare_points(d, bp(f.p1, 1), bp(f.hello, 6)), Ordering::Greater);
        assert_eq!(compare_points(d, bp(f.hello, 6), bp(f.p1, 1)), Ordering::Less);
        assert_eq!(compare_points(d, bp(f.big, 0), bp(f.world, 0)), Ordering::Less);
        assert_eq!(compare_points(d, bp(f.second, 0), bp(f.big, 3)), Ordering::Greater);
        assert_eq!(compare_points(d, bp(f.div, 2), bp(f.second, 6)), Ordering::Greater);
    }

    #[test]
    fn set_start_end_and_errors() {
        let f = fixture();
        let d = &f.doc;
        let mut r = Range::new(d);
        assert!(r.collapsed());
        assert_eq!(r.set_start(d, f.hello, 7), Err(RangeError::IndexSize));
        assert!(r.set_start(d, f.hello, 2).is_ok());
        // start moved after end (document,0) -> end collapses to start.
        assert_eq!(r.end(), BoundaryPoint::new(f.hello, 2));
        assert!(r.set_end(d, f.second, 3).is_ok());
        assert!(!r.collapsed());
        assert_eq!(r.common_ancestor_container(d), f.div);
        assert!(r.set_end(d, f.hello, 1).is_ok());
        assert_eq!(r.start(), BoundaryPoint::new(f.hello, 1), "end before start moves start");
        let mut doc2 = Document::new();
        let dt = doc2.create_doctype("html", "", "");
        doc2.append_child(doc2.root(), dt);
        let mut r2 = Range::new(&doc2);
        assert_eq!(r2.set_start(&doc2, dt, 0), Err(RangeError::InvalidNodeType));
        assert_eq!(r2.select_node(&doc2, doc2.root()), Err(RangeError::InvalidNodeType));
        assert!(r2.select_node(&doc2, dt).is_ok());
        assert_eq!(r2.end_offset(), 1);
    }

    #[test]
    fn before_after_select_and_compare() {
        let f = fixture();
        let d = &f.doc;
        let mut r = Range::new(d);
        assert!(r.set_start_before(d, f.b).is_ok());
        assert!(r.set_end_after(d, f.b).is_ok());
        assert_eq!((r.start_container(), r.start_offset()), (f.p1, 1));
        assert_eq!((r.end_container(), r.end_offset()), (f.p1, 2));
        assert_eq!(r.to_string(d).ok().as_deref(), Some("big"));
        let mut s = Range::new(d);
        assert!(s.select_node(d, f.b).is_ok());
        assert_eq!(r, s);
        assert!(s.select_node_contents(d, f.p1).is_ok());
        assert_eq!(s.compare_boundary_points(d, START_TO_START, &r), Ok(-1));
        assert_eq!(s.compare_boundary_points(d, END_TO_END, &r), Ok(1));
        assert_eq!(s.compare_boundary_points(d, START_TO_END, &r), Ok(1));
        assert_eq!(s.compare_boundary_points(d, END_TO_START, &r), Ok(-1));
        assert_eq!(s.compare_boundary_points(d, 4, &r), Err(RangeError::NotSupported));
        assert!(r.intersects_node(d, f.b));
        assert!(!r.intersects_node(d, f.p2));
        assert_eq!(r.is_point_in_range(d, f.big, 1), Ok(true));
        assert_eq!(r.compare_point(d, f.second, 0), Ok(1));
        assert_eq!(r.compare_point(d, f.hello, 0), Ok(-1));
        let mut doc = f.doc;
        let detached = doc.create_element(Namespace::Html, atom::SPAN);
        let mut t = Range::new(&doc);
        assert!(t.select_node_contents(&doc, detached).is_ok());
        assert_eq!(t.compare_boundary_points(&doc, START_TO_START, &r), Err(RangeError::WrongDocument));
    }

    #[test]
    fn to_string_across_nodes() {
        let f = fixture();
        let d = &f.doc;
        let mut r = Range::new(d);
        assert!(r.set_start(d, f.hello, 2).is_ok());
        assert!(r.set_end(d, f.second, 3).is_ok());
        assert_eq!(r.to_string(d).ok().as_deref(), Some("llo big worldSec"));
        assert!(r.select_node_contents(d, f.div).is_ok());
        assert_eq!(r.to_string(d).ok().as_deref(), Some("Hello big worldSecond"));
        assert!(r.set_start(d, f.big, 1).is_ok());
        assert!(r.set_end(d, f.big, 2).is_ok());
        assert_eq!(r.to_string(d).ok().as_deref(), Some("i"));
    }

    #[test]
    fn utf16_offsets() {
        let mut doc = Document::new();
        let t = doc.create_text("a\u{1F600}b");
        doc.append_child(doc.root(), t);
        assert_eq!(node_length(&doc, t), 4);
        let mut r = Range::new(&doc);
        assert!(r.set_start(&doc, t, 1).is_ok());
        assert!(r.set_end(&doc, t, 3).is_ok());
        assert_eq!(r.to_string(&doc).ok().as_deref(), Some("\u{1F600}"));
        assert!(r.set_end(&doc, t, 2).is_ok());
        assert_eq!(r.to_string(&doc).ok().as_deref(), Some(""), "mid-surrogate rounds down");
    }

    #[test]
    fn delete_contents_partial() {
        let mut f = fixture();
        let mut r = Range::new(&f.doc);
        assert!(r.set_start(&f.doc, f.hello, 2).is_ok());
        assert!(r.set_end(&f.doc, f.second, 3).is_ok());
        let removed = r.delete_contents(&mut f.doc).unwrap_or_default();
        assert_eq!(removed, vec![f.b, f.world], "p1/p2 are only partially contained");
        assert_eq!(
            serialize_children(&f.doc, f.div).ok().as_deref(),
            Some("<p>He</p><p>ond</p>")
        );
        assert!(r.collapsed());
        assert_eq!(r.start(), BoundaryPoint::new(f.div, 1));
    }

    #[test]
    fn delete_contents_whole_nodes_and_same_text() {
        let mut f = fixture();
        let mut r = Range::new(&f.doc);
        assert!(r.set_start(&f.doc, f.p1, 1).is_ok());
        assert!(r.set_end(&f.doc, f.div, 2).is_ok());
        let removed = r.delete_contents(&mut f.doc).unwrap_or_default();
        assert_eq!(removed, vec![f.b, f.world, f.p2]);
        assert_eq!(
            serialize_children(&f.doc, f.div).ok().as_deref(),
            Some("<p>Hello </p>")
        );
        assert_eq!(r.start(), BoundaryPoint::new(f.div, 1), "p1 is not an ancestor of div");
        let mut r = Range::new(&f.doc);
        assert!(r.set_start(&f.doc, f.hello, 1).is_ok());
        assert!(r.set_end(&f.doc, f.hello, 4).is_ok());
        assert!(r.delete_contents(&mut f.doc).is_ok());
        assert_eq!(f.doc.text(f.hello), Some("Ho "));
    }

    #[test]
    fn delete_contents_records_mutations() {
        use crate::mutation::{MutationObserverInit, MutationRecordType};
        let mut f = fixture();
        let mut mo = MutationObservers::new();
        let id = mo.create_observer().unwrap();
        let init = MutationObserverInit {
            child_list: true,
            character_data: Some(true),
            subtree: true,
            ..Default::default()
        };
        assert!(mo.observe(id, f.div, init).is_ok());
        let mut r = Range::new(&f.doc);
        assert!(r.set_start(&f.doc, f.hello, 2).is_ok());
        assert!(r.set_end(&f.doc, f.world, 1).is_ok());
        assert!(r.delete_contents_observed(&mut f.doc, &mut mo).is_ok());
        let kinds: Vec<MutationRecordType> = mo.take_records(id).iter().map(|r| r.kind).collect();
        assert_eq!(
            kinds,
            vec![
                MutationRecordType::CharacterData,
                MutationRecordType::ChildList,
                MutationRecordType::CharacterData
            ]
        );
        assert_eq!(
            serialize_children(&f.doc, f.p1).ok().as_deref(),
            Some("Heworld")
        );
    }

    #[test]
    fn clone_contents_partial_tree() {
        let mut f = fixture();
        let mut r = Range::new(&f.doc);
        assert!(r.set_start(&f.doc, f.big, 1).is_ok());
        assert!(r.set_end(&f.doc, f.second, 2).is_ok());
        let frag = r.clone_contents(&mut f.doc).unwrap_or(f.div);
        assert_eq!(
            serialize_children(&f.doc, frag).ok().as_deref(),
            Some("<p><b>ig</b> world</p><p>Se</p>")
        );
        // Original untouched.
        assert_eq!(
            serialize_children(&f.doc, f.div).ok().as_deref(),
            Some("<p>Hello <b>big</b> world</p><p>Second</p>")
        );
        let _ = (f.p1, f.p2);
    }

    #[test]
    fn deep_range_ops_iterative() {
        let mut doc = Document::new();
        let top = doc.create_element(Namespace::Html, atom::DIV);
        doc.append_child(doc.root(), top);
        let mut cur = top;
        for _ in 0..10_000 {
            let d = doc.create_element(Namespace::Html, atom::DIV);
            doc.append_child(cur, d);
            cur = d;
        }
        let leaf = doc.create_text("deep");
        doc.append_child(cur, leaf);
        let after = doc.create_text("after");
        doc.append_child(top, after);
        let mut r = Range::new(&doc);
        assert!(r.set_start(&doc, leaf, 1).is_ok());
        assert!(r.set_end(&doc, after, 2).is_ok());
        assert_eq!(r.to_string(&doc).ok().as_deref(), Some("eepaf"));
        let frag = r.clone_contents(&mut doc);
        assert!(frag.is_ok());
        let mut r2 = r;
        assert!(r.delete_contents(&mut doc).is_ok());
        assert_eq!(doc.text(leaf), Some("d"));
        assert_eq!(doc.text(after), Some("ter"));
        // Extract across the same 10,000-level spine.
        assert!(r2.set_start(&doc, leaf, 0).is_ok());
        assert!(r2.set_end(&doc, after, 1).is_ok());
        let frag = r2.extract_contents(&mut doc).unwrap_or(top);
        assert_ne!(frag, top);
        assert_eq!(doc.text(leaf), Some(""));
        assert_eq!(doc.text(after), Some("er"));
    }

    #[test]
    fn extract_contents_moves_and_splits() {
        let mut f = fixture();
        let mut r = Range::new(&f.doc);
        assert!(r.set_start(&f.doc, f.big, 1).is_ok());
        assert!(r.set_end(&f.doc, f.second, 2).is_ok());
        let frag = r.extract_contents(&mut f.doc).unwrap_or(f.div);
        assert_eq!(
            serialize_children(&f.doc, frag).ok().as_deref(),
            Some("<p><b>ig</b> world</p><p>Se</p>")
        );
        assert_eq!(
            serialize_children(&f.doc, f.div).ok().as_deref(),
            Some("<p>Hello <b>b</b></p><p>cond</p>")
        );
        assert_eq!((r.start(), r.collapsed()), (BoundaryPoint::new(f.div, 1), true));
        // The fully contained text node moved (same id), it was not cloned.
        assert_eq!(f.doc.parent(f.world).and_then(|p| f.doc.parent(p)), Some(frag));
        // Same-node text extraction.
        let mut r = Range::new(&f.doc);
        assert!(r.set_start(&f.doc, f.hello, 1).is_ok());
        assert!(r.set_end(&f.doc, f.hello, 4).is_ok());
        let frag = r.extract_contents(&mut f.doc).unwrap_or(f.div);
        assert_eq!(serialize_children(&f.doc, frag).ok().as_deref(), Some("ell"));
        assert_eq!(f.doc.text(f.hello), Some("Ho "));
        assert_eq!(r.start(), BoundaryPoint::new(f.hello, 1));
        assert!(r.collapsed());
    }

    #[test]
    fn extract_records_in_standard_order() {
        use crate::mutation::{MutationObserverInit, MutationRecordType};
        let mut f = fixture();
        let mut mo = MutationObservers::new();
        let Ok(id) = mo.create_observer() else {
            return;
        };
        let init = MutationObserverInit {
            child_list: true,
            character_data: Some(true),
            subtree: true,
            ..Default::default()
        };
        assert!(mo.observe(id, f.div, init).is_ok());
        let mut r = Range::new(&f.doc);
        assert!(r.set_start(&f.doc, f.big, 1).is_ok());
        assert!(r.set_end(&f.doc, f.second, 2).is_ok());
        assert!(r.extract_contents_observed(&mut f.doc, &mut mo).is_ok());
        let recs = mo.take_records(id);
        let summary: Vec<(MutationRecordType, NodeId)> = recs.iter().map(|r| (r.kind, r.target)).collect();
        assert_eq!(
            summary,
            vec![
                (MutationRecordType::CharacterData, f.big),
                (MutationRecordType::ChildList, f.p1),
                (MutationRecordType::CharacterData, f.second),
            ]
        );
        assert_eq!(recs[1].removed_nodes, vec![f.world]);
    }

    #[test]
    fn insert_node_splits_text_and_extends_range() {
        let mut f = fixture();
        let span = f.doc.create_element(Namespace::Html, atom::SPAN);
        let mut r = Range::collapsed_at(&f.doc, f.hello, 2).unwrap_or_else(|_| Range::new(&f.doc));
        assert!(r.insert_node(&mut f.doc, span).is_ok());
        assert_eq!(
            serialize_children(&f.doc, f.p1).ok().as_deref(),
            Some("He<span></span>llo <b>big</b> world")
        );
        assert_eq!(r.start(), BoundaryPoint::new(f.hello, 2));
        assert_eq!(r.end(), BoundaryPoint::new(f.p1, 2));
        // A non-collapsed range selecting <b> grows to include the new node.
        let mut r = Range::new(&f.doc);
        assert!(r.select_node(&f.doc, f.b).is_ok());
        let (start, end) = (r.start_offset(), r.end_offset());
        let i_atom = f.doc.intern("i");
        let i = f.doc.create_element(Namespace::Html, i_atom);
        assert!(r.insert_node(&mut f.doc, i).is_ok());
        assert_eq!((r.start_offset(), r.end_offset()), (start, end + 1));
        assert_eq!(r.to_string(&f.doc).ok().as_deref(), Some("big"));
        // Errors.
        let c = f.doc.create_comment("c");
        f.doc.append_child(f.div, c);
        let mut r = Range::collapsed_at(&f.doc, c, 0).unwrap_or_else(|_| Range::new(&f.doc));
        assert_eq!(r.insert_node(&mut f.doc, span), Err(RangeError::HierarchyRequest));
        let mut r = Range::collapsed_at(&f.doc, f.b, 0).unwrap_or_else(|_| Range::new(&f.doc));
        assert_eq!(r.insert_node(&mut f.doc, f.p1), Err(RangeError::HierarchyRequest), "ancestor");
    }

    #[test]
    fn surround_contents() {
        let mut f = fixture();
        let mut r = Range::new(&f.doc);
        assert!(r.select_node(&f.doc, f.b).is_ok());
        let i_atom = f.doc.intern("i");
        let i = f.doc.create_element(Namespace::Html, i_atom);
        let old = f.doc.create_text("old");
        f.doc.append_child(i, old);
        assert!(r.surround_contents(&mut f.doc, i).is_ok());
        assert_eq!(
            serialize_children(&f.doc, f.p1).ok().as_deref(),
            Some("Hello <i><b>big</b></i> world")
        );
        assert_eq!((r.start_container(), r.start_offset(), r.end_offset()), (f.p1, 1, 2));
        let mut r = Range::new(&f.doc);
        assert!(r.set_start(&f.doc, f.big, 1).is_ok());
        assert!(r.set_end(&f.doc, f.second, 2).is_ok());
        let em_atom = f.doc.intern("em");
        let em = f.doc.create_element(Namespace::Html, em_atom);
        assert_eq!(r.surround_contents(&mut f.doc, em), Err(RangeError::InvalidState));
        let frag = f.doc.create_fragment();
        let mut r = Range::new(&f.doc);
        assert!(r.select_node_contents(&f.doc, f.big).is_ok());
        assert_eq!(r.surround_contents(&mut f.doc, frag), Err(RangeError::InvalidNodeType));
        // Partial containment of Text nodes only is fine.
        assert!(r.set_start(&f.doc, f.big, 1).is_ok());
        assert!(r.set_end(&f.doc, f.big, 2).is_ok());
        assert!(r.surround_contents(&mut f.doc, em).is_ok());
        assert_eq!(serialize_children(&f.doc, f.b).ok().as_deref(), Some("b<em>i</em>g"));
    }

    #[test]
    fn live_ranges_follow_mutations() {
        let mut f = fixture();
        let mut ranges = LiveRanges::new();
        let mut mo = MutationObservers::new();
        let at = |doc: &Document, n: NodeId, o: u32| Range::collapsed_at(doc, n, o).unwrap_or_else(|_| Range::new(doc));
        let after_b = ranges.insert(at(&f.doc, f.p1, 2));
        let in_world = ranges.insert(at(&f.doc, f.world, 3));
        let in_big = ranges.insert(at(&f.doc, f.big, 2));
        assert_eq!(ranges.len(), 3);
        let pt = |ranges: &LiveRanges, id| ranges.get(id).map(Range::start);
        // Removal: points inside move to (parent, index); later offsets shift.
        assert!(mo.remove_child_hooked(&mut f.doc, f.p1, f.b, &mut ranges).is_ok());
        assert_eq!(pt(&ranges, after_b), Some(BoundaryPoint::new(f.p1, 1)));
        assert_eq!(pt(&ranges, in_big), Some(BoundaryPoint::new(f.p1, 1)));
        // Replace data: " world" -> "XXworld" (1 unit replaced by 2).
        assert!(mo.replace_data_hooked(&mut f.doc, f.world, 0, 1, "XX", &mut ranges).is_ok());
        assert_eq!(pt(&ranges, in_world), Some(BoundaryPoint::new(f.world, 4)));
        // Insertion before the point shifts it.
        let span = f.doc.create_element(Namespace::Html, atom::SPAN);
        assert!(mo.insert_before_hooked(&mut f.doc, f.p1, span, Some(f.hello), &mut ranges).is_ok());
        assert_eq!(pt(&ranges, after_b), Some(BoundaryPoint::new(f.p1, 2)));
        // splitText moves points after the split offset into the new node.
        let new_node = mo.split_text(&mut f.doc, f.world, 2, &mut ranges).unwrap_or(f.world);
        assert_ne!(new_node, f.world);
        assert_eq!(pt(&ranges, in_world), Some(BoundaryPoint::new(new_node, 2)));
        assert_eq!(f.doc.text(f.world), Some("XX"));
        assert_eq!(f.doc.text(new_node), Some("world"));
        // An operation on one live range updates the others.
        let whole = ranges.create(&f.doc);
        if let Some(r) = ranges.get_mut(whole) {
            assert!(r.select_node_contents(&f.doc, f.p1).is_ok());
        }
        let removed = ranges.with_range(whole, &mut (), |r, hooks| r.delete_contents_with(&mut f.doc, &mut mo, hooks));
        assert!(removed.is_some_and(|r| r.is_ok()));
        assert_eq!(f.doc.first_child(f.p1), None);
        for id in [after_b, in_world, in_big, whole] {
            assert_eq!(pt(&ranges, id), Some(BoundaryPoint::new(f.p1, 0)), "{id:?}");
        }
        assert!(ranges.remove(whole).is_some());
        assert!(ranges.with_range(whole, &mut (), |_, _| ()).is_none());
        let _ = (f.p2, f.second, f.div);
    }
}
