//! WHATWG DOM §6 traversal: `NodeFilter`, `NodeIterator` and `TreeWalker`.
//!
//! All algorithms follow the spec's iterative formulations; every call is
//! additionally bounded by a step budget derived from the document size, so
//! a corrupted tree or a `currentNode` outside `root` cannot loop forever.
//!
//! Filters are supplied per call (`&mut impl NodeFilter`), so a JS binding
//! can wrap its callback and turn a thrown exception into [`FilterAbort`]
//! (stash the exception, return `Err(FilterAbort)`, rethrow afterwards).

use feather_dom::{Document, NodeId, NodeKind};

use crate::range::{last_inclusive_descendant, next_preorder, prev_preorder};

/// `NodeFilter.SHOW_*` masks.
pub mod show {
    pub const ALL: u32 = 0xFFFF_FFFF;
    pub const ELEMENT: u32 = 0x1;
    pub const ATTRIBUTE: u32 = 0x2;
    pub const TEXT: u32 = 0x4;
    pub const CDATA_SECTION: u32 = 0x8;
    pub const ENTITY_REFERENCE: u32 = 0x10;
    pub const ENTITY: u32 = 0x20;
    pub const PROCESSING_INSTRUCTION: u32 = 0x40;
    pub const COMMENT: u32 = 0x80;
    pub const DOCUMENT: u32 = 0x100;
    pub const DOCUMENT_TYPE: u32 = 0x200;
    pub const DOCUMENT_FRAGMENT: u32 = 0x400;
    pub const NOTATION: u32 = 0x800;
}

/// `NodeFilter.FILTER_*` results.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
#[repr(u16)]
pub enum FilterResult {
    Accept = 1,
    Reject = 2,
    Skip = 3,
}

/// The filter callback threw; traversal stops and state is left as the spec
/// leaves it at that point.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct FilterAbort;

/// A `NodeFilter` callback.
pub trait NodeFilter {
    fn accept_node(&mut self, doc: &Document, node: NodeId) -> Result<FilterResult, FilterAbort>;
}

impl<F> NodeFilter for F
where
    F: FnMut(&Document, NodeId) -> Result<FilterResult, FilterAbort>,
{
    fn accept_node(&mut self, doc: &Document, node: NodeId) -> Result<FilterResult, FilterAbort> {
        self(doc, node)
    }
}

/// The null filter: accepts everything `whatToShow` lets through.
#[derive(Clone, Copy, Debug, Default)]
pub struct AcceptAll;

impl NodeFilter for AcceptAll {
    fn accept_node(&mut self, _doc: &Document, _node: NodeId) -> Result<FilterResult, FilterAbort> {
        Ok(FilterResult::Accept)
    }
}

/// DOM `nodeType` of a node.
pub fn node_type(doc: &Document, node: NodeId) -> u16 {
    match doc.kind(node) {
        NodeKind::Element => 1,
        NodeKind::Text => 3,
        NodeKind::ProcessingInstruction => 7,
        NodeKind::Comment => 8,
        NodeKind::Document => 9,
        NodeKind::Doctype => 10,
        NodeKind::DocumentFragment => 11,
    }
}

/// DOM §6 "filter" a node.
fn filter_node<F: NodeFilter + ?Sized>(
    doc: &Document,
    what_to_show: u32,
    filter: &mut F,
    node: NodeId,
) -> Result<FilterResult, FilterAbort> {
    let n = u32::from(node_type(doc, node)).saturating_sub(1);
    if what_to_show & (1u32 << n) == 0 {
        return Ok(FilterResult::Skip);
    }
    filter.accept_node(doc, node)
}

fn budget(doc: &Document) -> usize {
    doc.node_count().saturating_mul(4).saturating_add(16)
}

/// `NodeIterator` (DOM §6.1).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct NodeIterator {
    root: NodeId,
    reference: NodeId,
    pointer_before_reference: bool,
    what_to_show: u32,
}

impl NodeIterator {
    /// `document.createNodeIterator(root, whatToShow)`.
    pub fn new(root: NodeId, what_to_show: u32) -> Self {
        Self {
            root,
            reference: root,
            pointer_before_reference: true,
            what_to_show,
        }
    }

    pub fn root(&self) -> NodeId {
        self.root
    }

    pub fn reference_node(&self) -> NodeId {
        self.reference
    }

    pub fn pointer_before_reference_node(&self) -> bool {
        self.pointer_before_reference
    }

    pub fn what_to_show(&self) -> u32 {
        self.what_to_show
    }

    fn traverse<F: NodeFilter + ?Sized>(
        &mut self,
        doc: &Document,
        filter: &mut F,
        next: bool,
    ) -> Result<Option<NodeId>, FilterAbort> {
        let mut node = self.reference;
        let mut before = self.pointer_before_reference;
        for _ in 0..budget(doc) {
            if next {
                if !before {
                    match next_preorder(doc, node, self.root) {
                        Some(n) => node = n,
                        None => return Ok(None),
                    }
                } else {
                    before = false;
                }
            } else if before {
                match prev_preorder(doc, node, self.root) {
                    Some(n) => node = n,
                    None => return Ok(None),
                }
            } else {
                before = true;
            }
            if filter_node(doc, self.what_to_show, filter, node)? == FilterResult::Accept {
                self.reference = node;
                self.pointer_before_reference = before;
                return Ok(Some(node));
            }
        }
        Ok(None)
    }

    /// `nextNode()`.
    pub fn next_node<F: NodeFilter + ?Sized>(
        &mut self,
        doc: &Document,
        filter: &mut F,
    ) -> Result<Option<NodeId>, FilterAbort> {
        self.traverse(doc, filter, true)
    }

    /// `previousNode()`.
    pub fn previous_node<F: NodeFilter + ?Sized>(
        &mut self,
        doc: &Document,
        filter: &mut F,
    ) -> Result<Option<NodeId>, FilterAbort> {
        self.traverse(doc, filter, false)
    }

    /// DOM §6.1 "NodeIterator pre-remove steps": call *before* detaching
    /// `to_be_removed` from the tree.
    pub fn pre_remove(&mut self, doc: &Document, to_be_removed: NodeId) {
        if to_be_removed == self.root
            || !crate::mutation::is_inclusive_ancestor(doc, to_be_removed, self.reference)
        {
            return;
        }
        if self.pointer_before_reference {
            // First following node of to_be_removed (outside its subtree)
            // that is an inclusive descendant of root.
            let next = crate::range::next_after_subtree(doc, to_be_removed, self.root);
            if let Some(n) = next {
                self.reference = n;
                return;
            }
            self.pointer_before_reference = false;
        }
        self.reference = match doc.prev_sibling(to_be_removed) {
            Some(p) => last_inclusive_descendant(doc, p),
            None => doc.parent(to_be_removed).unwrap_or(self.root),
        };
    }
}

/// Handle for an iterator in [`NodeIterators`].
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
pub struct NodeIteratorId(u64);

impl NodeIteratorId {
    pub const fn get(self) -> u64 {
        self.0
    }
}

/// A document's live `NodeIterator`s (DOM §6.1): as the
/// [`TreeHooks`](crate::mutation::TreeHooks) of the
/// [`MutationObservers`](crate::mutation::MutationObservers) wrappers, it
/// runs the "NodeIterator pre-remove steps" for every iterator before each
/// removal.
///
/// The binding must also implement the traverser's *active flag*: a filter
/// callback that re-enters the same iterator or walker gets an
/// `InvalidStateError`. Iterators here are plain values the binding copies
/// out, steps and stores back, so it keeps that flag itself.
#[derive(Clone, Debug, Default)]
pub struct NodeIterators {
    next: u64,
    iterators: std::collections::BTreeMap<NodeIteratorId, NodeIterator>,
}

impl NodeIterators {
    pub fn new() -> Self {
        Self::default()
    }

    /// `document.createNodeIterator(root, whatToShow)`.
    pub fn create(&mut self, root: NodeId, what_to_show: u32) -> NodeIteratorId {
        self.next = self.next.saturating_add(1);
        let id = NodeIteratorId(self.next);
        self.iterators.insert(id, NodeIterator::new(root, what_to_show));
        id
    }

    pub fn get(&self, id: NodeIteratorId) -> Option<&NodeIterator> {
        self.iterators.get(&id)
    }

    pub fn get_mut(&mut self, id: NodeIteratorId) -> Option<&mut NodeIterator> {
        self.iterators.get_mut(&id)
    }

    /// Forgets an iterator (its JavaScript object was collected; `detach()`
    /// itself does nothing).
    pub fn remove(&mut self, id: NodeIteratorId) -> Option<NodeIterator> {
        self.iterators.remove(&id)
    }

    pub fn len(&self) -> usize {
        self.iterators.len()
    }

    pub fn is_empty(&self) -> bool {
        self.iterators.is_empty()
    }
}

impl crate::mutation::TreeHooks for NodeIterators {
    fn wants_tree_updates(&self) -> bool {
        !self.iterators.is_empty()
    }

    fn before_remove(&mut self, doc: &Document, _parent: NodeId, _index: u32, node: NodeId) {
        for it in self.iterators.values_mut() {
            it.pre_remove(doc, node);
        }
    }
}

/// `TreeWalker` (DOM §6.2).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct TreeWalker {
    root: NodeId,
    current: NodeId,
    what_to_show: u32,
}

impl TreeWalker {
    /// `document.createTreeWalker(root, whatToShow)`.
    pub fn new(root: NodeId, what_to_show: u32) -> Self {
        Self {
            root,
            current: root,
            what_to_show,
        }
    }

    pub fn root(&self) -> NodeId {
        self.root
    }

    pub fn what_to_show(&self) -> u32 {
        self.what_to_show
    }

    /// `currentNode` getter.
    pub fn current_node(&self) -> NodeId {
        self.current
    }

    /// `currentNode` setter (any node, even outside `root`).
    pub fn set_current_node(&mut self, node: NodeId) {
        self.current = node;
    }

    fn filter<F: NodeFilter + ?Sized>(
        &self,
        doc: &Document,
        filter: &mut F,
        node: NodeId,
    ) -> Result<FilterResult, FilterAbort> {
        filter_node(doc, self.what_to_show, filter, node)
    }

    /// `parentNode()`.
    pub fn parent_node<F: NodeFilter + ?Sized>(
        &mut self,
        doc: &Document,
        filter: &mut F,
    ) -> Result<Option<NodeId>, FilterAbort> {
        let mut node = Some(self.current);
        for _ in 0..budget(doc) {
            let Some(n) = node else {
                break;
            };
            if n == self.root {
                break;
            }
            node = doc.parent(n);
            if let Some(p) = node
                && self.filter(doc, filter, p)? == FilterResult::Accept
            {
                self.current = p;
                return Ok(Some(p));
            }
        }
        Ok(None)
    }

    fn traverse_children<F: NodeFilter + ?Sized>(
        &mut self,
        doc: &Document,
        filter: &mut F,
        first: bool,
    ) -> Result<Option<NodeId>, FilterAbort> {
        let start = if first {
            doc.first_child(self.current)
        } else {
            doc.last_child(self.current)
        };
        let mut node = start;
        let mut steps = budget(doc);
        'outer: while let Some(mut n) = node {
            steps = steps.saturating_sub(1);
            if steps == 0 {
                return Ok(None);
            }
            match self.filter(doc, filter, n)? {
                FilterResult::Accept => {
                    self.current = n;
                    return Ok(Some(n));
                }
                FilterResult::Skip => {
                    let child = if first {
                        doc.first_child(n)
                    } else {
                        doc.last_child(n)
                    };
                    if child.is_some() {
                        node = child;
                        continue;
                    }
                }
                FilterResult::Reject => {}
            }
            loop {
                steps = steps.saturating_sub(1);
                if steps == 0 {
                    return Ok(None);
                }
                let sibling = if first {
                    doc.next_sibling(n)
                } else {
                    doc.prev_sibling(n)
                };
                if sibling.is_some() {
                    node = sibling;
                    continue 'outer;
                }
                match doc.parent(n) {
                    None => return Ok(None),
                    Some(p) if p == self.root || p == self.current => return Ok(None),
                    Some(p) => n = p,
                }
            }
        }
        Ok(None)
    }

    /// `firstChild()`.
    pub fn first_child<F: NodeFilter + ?Sized>(
        &mut self,
        doc: &Document,
        filter: &mut F,
    ) -> Result<Option<NodeId>, FilterAbort> {
        self.traverse_children(doc, filter, true)
    }

    /// `lastChild()`.
    pub fn last_child<F: NodeFilter + ?Sized>(
        &mut self,
        doc: &Document,
        filter: &mut F,
    ) -> Result<Option<NodeId>, FilterAbort> {
        self.traverse_children(doc, filter, false)
    }

    fn traverse_siblings<F: NodeFilter + ?Sized>(
        &mut self,
        doc: &Document,
        filter: &mut F,
        next: bool,
    ) -> Result<Option<NodeId>, FilterAbort> {
        let mut node = self.current;
        if node == self.root {
            return Ok(None);
        }
        let mut steps = budget(doc);
        loop {
            let mut sibling = if next {
                doc.next_sibling(node)
            } else {
                doc.prev_sibling(node)
            };
            while let Some(s) = sibling {
                steps = steps.saturating_sub(1);
                if steps == 0 {
                    return Ok(None);
                }
                node = s;
                let result = self.filter(doc, filter, node)?;
                if result == FilterResult::Accept {
                    self.current = node;
                    return Ok(Some(node));
                }
                sibling = if next {
                    doc.first_child(node)
                } else {
                    doc.last_child(node)
                };
                if result == FilterResult::Reject || sibling.is_none() {
                    sibling = if next {
                        doc.next_sibling(node)
                    } else {
                        doc.prev_sibling(node)
                    };
                }
            }
            steps = steps.saturating_sub(1);
            if steps == 0 {
                return Ok(None);
            }
            match doc.parent(node) {
                None => return Ok(None),
                Some(p) if p == self.root => return Ok(None),
                Some(p) => node = p,
            }
            if self.filter(doc, filter, node)? == FilterResult::Accept {
                return Ok(None);
            }
        }
    }

    /// `nextSibling()`.
    pub fn next_sibling<F: NodeFilter + ?Sized>(
        &mut self,
        doc: &Document,
        filter: &mut F,
    ) -> Result<Option<NodeId>, FilterAbort> {
        self.traverse_siblings(doc, filter, true)
    }

    /// `previousSibling()`.
    pub fn previous_sibling<F: NodeFilter + ?Sized>(
        &mut self,
        doc: &Document,
        filter: &mut F,
    ) -> Result<Option<NodeId>, FilterAbort> {
        self.traverse_siblings(doc, filter, false)
    }

    /// `previousNode()`.
    pub fn previous_node<F: NodeFilter + ?Sized>(
        &mut self,
        doc: &Document,
        filter: &mut F,
    ) -> Result<Option<NodeId>, FilterAbort> {
        let mut node = self.current;
        let mut steps = budget(doc);
        while node != self.root {
            let mut sibling = doc.prev_sibling(node);
            while let Some(s) = sibling {
                node = s;
                let mut result = self.filter(doc, filter, node)?;
                while result != FilterResult::Reject {
                    let Some(last) = doc.last_child(node) else {
                        break;
                    };
                    steps = steps.saturating_sub(1);
                    if steps == 0 {
                        return Ok(None);
                    }
                    node = last;
                    result = self.filter(doc, filter, node)?;
                }
                if result == FilterResult::Accept {
                    self.current = node;
                    return Ok(Some(node));
                }
                steps = steps.saturating_sub(1);
                if steps == 0 {
                    return Ok(None);
                }
                sibling = doc.prev_sibling(node);
            }
            let Some(parent) = doc.parent(node) else {
                return Ok(None);
            };
            if node == self.root {
                return Ok(None);
            }
            node = parent;
            if self.filter(doc, filter, node)? == FilterResult::Accept {
                self.current = node;
                return Ok(Some(node));
            }
            steps = steps.saturating_sub(1);
            if steps == 0 {
                return Ok(None);
            }
        }
        Ok(None)
    }

    /// `nextNode()`.
    pub fn next_node<F: NodeFilter + ?Sized>(
        &mut self,
        doc: &Document,
        filter: &mut F,
    ) -> Result<Option<NodeId>, FilterAbort> {
        let mut node = self.current;
        let mut result = FilterResult::Accept;
        let mut steps = budget(doc);
        loop {
            while result != FilterResult::Reject {
                let Some(child) = doc.first_child(node) else {
                    break;
                };
                steps = steps.saturating_sub(1);
                if steps == 0 {
                    return Ok(None);
                }
                node = child;
                result = self.filter(doc, filter, node)?;
                if result == FilterResult::Accept {
                    self.current = node;
                    return Ok(Some(node));
                }
            }
            let mut temporary = Some(node);
            let mut found = false;
            while let Some(t) = temporary {
                steps = steps.saturating_sub(1);
                if steps == 0 || t == self.root {
                    return Ok(None);
                }
                if let Some(s) = doc.next_sibling(t) {
                    node = s;
                    found = true;
                    break;
                }
                temporary = doc.parent(t);
            }
            if !found {
                // Walked off the top of a tree that does not contain root
                // (currentNode was set outside root): nothing follows.
                return Ok(None);
            }
            result = self.filter(doc, filter, node)?;
            if result == FilterResult::Accept {
                self.current = node;
                return Ok(Some(node));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use feather_dom::{Namespace, atom};

    /// root: <div id=r> A <p> B <b> C </b> </p> <!--c--> <span> D </span> </div>
    struct T {
        doc: Document,
        r: NodeId,
        a: NodeId,
        p: NodeId,
        bt: NodeId,
        b: NodeId,
        c: NodeId,
        comment: NodeId,
        span: NodeId,
        d: NodeId,
    }

    fn tree() -> T {
        let mut doc = Document::new();
        let r = doc.create_element(Namespace::Html, atom::DIV);
        doc.append_child(doc.root(), r);
        let a = doc.create_text("A");
        let p = doc.create_element(Namespace::Html, atom::P);
        let bt = doc.create_text("B");
        let b_atom = doc.intern("b");
        let b = doc.create_element(Namespace::Html, b_atom);
        let c = doc.create_text("C");
        let comment = doc.create_comment("c");
        let span = doc.create_element(Namespace::Html, atom::SPAN);
        let d = doc.create_text("D");
        doc.append_child(r, a);
        doc.append_child(r, p);
        doc.append_child(p, bt);
        doc.append_child(p, b);
        doc.append_child(b, c);
        doc.append_child(r, comment);
        doc.append_child(r, span);
        doc.append_child(span, d);
        T {
            doc,
            r,
            a,
            p,
            bt,
            b,
            c,
            comment,
            span,
            d,
        }
    }

    fn collect_iter(t: &T, what: u32, filter: &mut impl NodeFilter) -> Vec<NodeId> {
        let mut it = NodeIterator::new(t.r, what);
        let mut out = Vec::new();
        while let Ok(Some(n)) = it.next_node(&t.doc, filter) {
            out.push(n);
        }
        out
    }

    #[test]
    fn node_iterator_order_and_masks() {
        let t = tree();
        assert_eq!(
            collect_iter(&t, show::ALL, &mut AcceptAll),
            vec![t.r, t.a, t.p, t.bt, t.b, t.c, t.comment, t.span, t.d]
        );
        assert_eq!(
            collect_iter(&t, show::TEXT, &mut AcceptAll),
            vec![t.a, t.bt, t.c, t.d]
        );
        assert_eq!(
            collect_iter(&t, show::ELEMENT | show::COMMENT, &mut AcceptAll),
            vec![t.r, t.p, t.b, t.comment, t.span]
        );
        // Reject in a NodeIterator does not skip descendants.
        let p = t.p;
        let mut reject_p = |_: &Document, n: NodeId| {
            Ok(if n == p { FilterResult::Reject } else { FilterResult::Accept })
        };
        assert_eq!(
            collect_iter(&t, show::ELEMENT, &mut reject_p),
            vec![t.r, t.b, t.span]
        );
    }

    #[test]
    fn node_iterator_backwards_and_pre_remove() {
        let mut t = tree();
        let mut it = NodeIterator::new(t.r, show::ALL);
        for _ in 0..5 {
            let _ = it.next_node(&t.doc, &mut AcceptAll);
        }
        assert_eq!(it.reference_node(), t.b);
        assert!(!it.pointer_before_reference_node());
        assert_eq!(it.previous_node(&t.doc, &mut AcceptAll), Ok(Some(t.b)));
        assert!(it.pointer_before_reference_node());
        assert_eq!(it.previous_node(&t.doc, &mut AcceptAll), Ok(Some(t.bt)));
        // Remove p (an ancestor of the reference, pointer before): reference
        // moves to the first node following p's subtree.
        it.pre_remove(&t.doc, t.p);
        t.doc.detach(t.p);
        assert_eq!(it.reference_node(), t.comment);
        assert_eq!(it.next_node(&t.doc, &mut AcceptAll), Ok(Some(t.comment)));
        // Pointer after reference, remove the span subtree's text.
        assert_eq!(it.next_node(&t.doc, &mut AcceptAll), Ok(Some(t.span)));
        assert_eq!(it.next_node(&t.doc, &mut AcceptAll), Ok(Some(t.d)));
        it.pre_remove(&t.doc, t.span);
        t.doc.detach(t.span);
        assert_eq!(it.reference_node(), t.comment);
        assert_eq!(it.previous_node(&t.doc, &mut AcceptAll), Ok(Some(t.comment)));
        assert_eq!(it.previous_node(&t.doc, &mut AcceptAll), Ok(Some(t.a)));
        assert_eq!(it.previous_node(&t.doc, &mut AcceptAll), Ok(Some(t.r)));
        assert_eq!(it.previous_node(&t.doc, &mut AcceptAll), Ok(None));
    }

    #[test]
    fn tree_walker_navigation() {
        let t = tree();
        let d = &t.doc;
        let mut w = TreeWalker::new(t.r, show::ALL);
        let f = &mut AcceptAll;
        assert_eq!(w.first_child(d, f), Ok(Some(t.a)));
        assert_eq!(w.next_sibling(d, f), Ok(Some(t.p)));
        assert_eq!(w.last_child(d, f), Ok(Some(t.b)));
        assert_eq!(w.previous_sibling(d, f), Ok(Some(t.bt)));
        assert_eq!(w.previous_sibling(d, f), Ok(None));
        assert_eq!(w.parent_node(d, f), Ok(Some(t.p)));
        assert_eq!(w.parent_node(d, f), Ok(Some(t.r)));
        assert_eq!(w.parent_node(d, f), Ok(None), "never above root");
        let mut order = Vec::new();
        while let Ok(Some(n)) = w.next_node(d, f) {
            order.push(n);
        }
        assert_eq!(order, vec![t.a, t.p, t.bt, t.b, t.c, t.comment, t.span, t.d]);
        let mut back = Vec::new();
        while let Ok(Some(n)) = w.previous_node(d, f) {
            back.push(n);
        }
        assert_eq!(back, vec![t.span, t.comment, t.c, t.b, t.bt, t.p, t.a, t.r]);
    }

    #[test]
    fn tree_walker_skip_vs_reject() {
        let t = tree();
        let d = &t.doc;
        let p = t.p;
        let mut skip_p = |_: &Document, n: NodeId| {
            Ok(if n == p { FilterResult::Skip } else { FilterResult::Accept })
        };
        let mut w = TreeWalker::new(t.r, show::ELEMENT | show::TEXT);
        let mut order = Vec::new();
        while let Ok(Some(n)) = w.next_node(d, &mut skip_p) {
            order.push(n);
        }
        assert_eq!(order, vec![t.a, t.bt, t.b, t.c, t.span, t.d]);
        let mut reject_p = |_: &Document, n: NodeId| {
            Ok(if n == p { FilterResult::Reject } else { FilterResult::Accept })
        };
        let mut w = TreeWalker::new(t.r, show::ELEMENT | show::TEXT);
        let mut order = Vec::new();
        while let Ok(Some(n)) = w.next_node(d, &mut reject_p) {
            order.push(n);
        }
        assert_eq!(order, vec![t.a, t.span, t.d]);
        // firstChild through a skipped node descends into it.
        let mut w = TreeWalker::new(t.r, show::ELEMENT);
        assert_eq!(w.first_child(d, &mut skip_p), Ok(Some(t.b)));
        assert_eq!(w.next_sibling(d, &mut skip_p), Ok(Some(t.span)));
    }

    #[test]
    fn filter_abort_propagates() {
        let t = tree();
        let mut boom = |_: &Document, _: NodeId| Err(FilterAbort);
        let mut w = TreeWalker::new(t.r, show::ALL);
        assert_eq!(w.next_node(&t.doc, &mut boom), Err(FilterAbort));
        assert_eq!(w.current_node(), t.r);
        let mut it = NodeIterator::new(t.r, show::ALL);
        assert_eq!(it.next_node(&t.doc, &mut boom), Err(FilterAbort));
    }

    #[test]
    fn current_outside_root_terminates() {
        let t = tree();
        let mut w = TreeWalker::new(t.p, show::ALL);
        w.set_current_node(t.d);
        assert_eq!(w.next_node(&t.doc, &mut AcceptAll), Ok(None));
        let mut reject_all = |_: &Document, _: NodeId| Ok(FilterResult::Reject);
        w.set_current_node(t.span);
        assert_eq!(w.next_node(&t.doc, &mut reject_all), Ok(None));
    }

    #[test]
    fn deep_traversal_iterative() {
        let mut doc = Document::new();
        let root = doc.create_element(Namespace::Html, atom::DIV);
        let mut cur = root;
        for _ in 0..10_000 {
            let d = doc.create_element(Namespace::Html, atom::DIV);
            doc.append_child(cur, d);
            cur = d;
        }
        let mut w = TreeWalker::new(root, show::ALL);
        let mut n = 0;
        while let Ok(Some(_)) = w.next_node(&doc, &mut AcceptAll) {
            n += 1;
        }
        assert_eq!(n, 10_000);
        let mut back = 0;
        while let Ok(Some(_)) = w.previous_node(&doc, &mut AcceptAll) {
            back += 1;
        }
        assert_eq!(back, 10_000);
        let mut it = NodeIterator::new(root, show::ALL);
        let mut m = 0;
        while let Ok(Some(_)) = it.next_node(&doc, &mut AcceptAll) {
            m += 1;
        }
        assert_eq!(m, 10_001);
    }

    #[test]
    fn node_iterators_follow_wrapped_removals() {
        use crate::mutation::MutationObservers;
        let mut t = tree();
        let mut iters = NodeIterators::new();
        let id = iters.create(t.r, show::ALL);
        for _ in 0..4 {
            if let Some(it) = iters.get_mut(id) {
                let _ = it.next_node(&t.doc, &mut AcceptAll);
            }
        }
        assert_eq!(iters.get(id).map(NodeIterator::reference_node), Some(t.bt));
        let mut mo = MutationObservers::new();
        assert!(mo.remove_child_hooked(&mut t.doc, t.r, t.p, &mut iters).is_ok());
        let it = iters.get_mut(id);
        assert!(it.is_some());
        if let Some(it) = it {
            assert_eq!(it.reference_node(), t.a, "pointer after reference: previous node");
            assert_eq!(it.next_node(&t.doc, &mut AcceptAll), Ok(Some(t.comment)));
        }
        assert!(iters.remove(id).is_some());
        assert!(iters.is_empty());
    }
}
