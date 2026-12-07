//! Shadow DOM trees, retargeting, slotting, and flat-tree traversal
//! (WHATWG DOM §4.2.2, §4.8, §2.9).
//!
//! All shadow metadata is stored out-of-line in `Document::shadows`
//! (`Option<Box<ShadowStore>>`), so plain documents without shadow roots pay
//! zero per-node memory overhead and `Node` stays 32 bytes.
//!
//! A `ShadowRoot` is stored as a `NodeKind::DocumentFragment` node in the main
//! arena (matching WHATWG DOM `nodeType == 11`) linked to its host element via
//! `ShadowStore`.

use std::collections::{HashMap, HashSet};
use std::fmt;

use crate::{Document, Namespace, NodeData, NodeId, NodeKind, atom};

/// Encapsulation mode of a shadow root (WHATWG DOM §4.8 `ShadowRootMode`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShadowRootMode {
    Open,
    Closed,
}

/// Slot assignment mode of a shadow root (WHATWG DOM §4.8 `SlotAssignmentMode`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum SlotAssignmentMode {
    #[default]
    Named,
    Manual,
}

/// Configuration passed to [`Document::attach_shadow`] (WHATWG DOM §4.8
/// `ShadowRootInit`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShadowRootInit {
    pub mode: ShadowRootMode,
    pub delegates_focus: bool,
    pub slot_assignment: SlotAssignmentMode,
    pub clonable: bool,
    pub serializable: bool,
}

impl ShadowRootInit {
    /// Creates an init struct with the given mode and default flags
    /// (`delegates_focus = false`, `slot_assignment = Named`,
    /// `clonable = false`, `serializable = false`).
    pub const fn new(mode: ShadowRootMode) -> Self {
        Self {
            mode,
            delegates_focus: false,
            slot_assignment: SlotAssignmentMode::Named,
            clonable: false,
            serializable: false,
        }
    }

    /// Creates an open shadow root init with default flags.
    pub const fn open() -> Self {
        Self::new(ShadowRootMode::Open)
    }

    /// Creates a closed shadow root init with default flags.
    pub const fn closed() -> Self {
        Self::new(ShadowRootMode::Closed)
    }
}

/// Metadata stored out-of-line for each shadow root.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShadowRootData {
    pub host: NodeId,
    pub mode: ShadowRootMode,
    pub delegates_focus: bool,
    pub slot_assignment: SlotAssignmentMode,
    pub clonable: bool,
    pub serializable: bool,
}

/// Errors returned by [`Document::attach_shadow`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShadowError {
    /// Target node is not a live element.
    NotElement,
    /// Target element is not in the HTML namespace or its local name is not a
    /// valid shadow host name.
    InvalidHostName,
    /// Target element already hosts a shadow root.
    AlreadyHasShadowRoot,
}

impl fmt::Display for ShadowError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ShadowError::NotElement => f.write_str("shadow host must be an element"),
            ShadowError::InvalidHostName => {
                f.write_str("element name is not a valid shadow host")
            }
            ShadowError::AlreadyHasShadowRoot => {
                f.write_str("element already has a shadow root")
            }
        }
    }
}

impl std::error::Error for ShadowError {}

/// Out-of-line storage for shadow tree relationships and manual slot
/// assignments. Allocated lazily on the first [`Document::attach_shadow`] call.
#[derive(Default)]
pub(crate) struct ShadowStore {
    pub(crate) host_to_root: HashMap<NodeId, NodeId>,
    pub(crate) root_to_data: HashMap<NodeId, ShadowRootData>,
    pub(crate) manual_slots: HashMap<NodeId, Vec<NodeId>>,
}

impl ShadowStore {
    pub(crate) fn is_empty(&self) -> bool {
        self.host_to_root.is_empty()
            && self.root_to_data.is_empty()
            && self.manual_slots.is_empty()
    }

    pub(crate) fn cleanup_destroyed_node(&mut self, id: NodeId) {
        if let Some(root) = self.host_to_root.remove(&id) {
            self.root_to_data.remove(&root);
        }
        if let Some(data) = self.root_to_data.remove(&id)
            && self.host_to_root.get(&data.host) == Some(&id)
        {
            self.host_to_root.remove(&data.host);
        }
        self.manual_slots.remove(&id);
        if !self.manual_slots.is_empty() {
            self.manual_slots.retain(|_, list| {
                list.retain(|&n| n != id);
                !list.is_empty()
            });
        }
    }

    pub(crate) fn shrink(&mut self, shrink_all: bool) {
        if shrink_all {
            self.host_to_root.shrink_to_fit();
            self.root_to_data.shrink_to_fit();
            self.manual_slots.shrink_to_fit();
            for list in self.manual_slots.values_mut() {
                list.shrink_to_fit();
            }
        } else {
            if self.host_to_root.capacity() > self.host_to_root.len().saturating_mul(4).max(32) {
                self.host_to_root.shrink_to_fit();
            }
            if self.root_to_data.capacity() > self.root_to_data.len().saturating_mul(4).max(32) {
                self.root_to_data.shrink_to_fit();
            }
            if self.manual_slots.capacity() > self.manual_slots.len().saturating_mul(4).max(32) {
                self.manual_slots.shrink_to_fit();
            }
        }
    }

    pub(crate) fn heap_bytes(&self) -> usize {
        size_of::<ShadowStore>()
            + self.host_to_root.capacity() * size_of::<(NodeId, NodeId)>()
            + self.root_to_data.capacity() * size_of::<(NodeId, ShadowRootData)>()
            + self.manual_slots.capacity() * size_of::<(NodeId, Vec<NodeId>)>()
            + self
                .manual_slots
                .values()
                .map(|v| v.capacity() * size_of::<NodeId>())
                .sum::<usize>()
    }
}

/// WHATWG HTML §4.13.3 `PCENChar` predicate for custom element name characters
/// after the leading ASCII lowercase letter.
#[inline]
fn is_pcen_char(c: char) -> bool {
    matches!(
        c,
        '-' | '.'
            | '0'..='9'
            | '_'
            | 'a'..='z'
            | '\u{00B7}'
            | '\u{00C0}'..='\u{00D6}'
            | '\u{00D8}'..='\u{00F6}'
            | '\u{00F8}'..='\u{037D}'
            | '\u{037F}'..='\u{1FFF}'
            | '\u{200C}'..='\u{200D}'
            | '\u{203F}'..='\u{2040}'
            | '\u{2070}'..='\u{218F}'
            | '\u{2C00}'..='\u{2FEF}'
            | '\u{3001}'..='\u{D7FF}'
            | '\u{F900}'..='\u{FDCF}'
            | '\u{FDF0}'..='\u{FFFD}'
            | '\u{10000}'..='\u{EFFFF}'
    )
}

/// Returns `true` if `local` is a valid HTML shadow host local name per
/// WHATWG DOM §4.8 (`Element.prototype.attachShadow`):
///
/// - one of the 18 standard HTML shadow-host elements (`article`, `aside`,
///   `blockquote`, `body`, `div`, `footer`, `h1`–`h6`, `header`, `main`,
///   `nav`, `p`, `section`, `span`), OR
/// - a valid custom element name (starts with ASCII lowercase `a`–`z`,
///   contains `-`, consists solely of `PCENChar`s, and is not one of the 8
///   forbidden hyphenated names).
pub fn is_valid_shadow_host_name(local: &str) -> bool {
    if matches!(
        local,
        "article"
            | "aside"
            | "blockquote"
            | "body"
            | "div"
            | "footer"
            | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "header"
            | "main"
            | "nav"
            | "p"
            | "section"
            | "span"
    ) {
        return true;
    }

    let mut chars = local.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !first.is_ascii_lowercase() {
        return false;
    }
    let mut has_hyphen = false;
    for c in chars {
        if c == '-' {
            has_hyphen = true;
        }
        if !is_pcen_char(c) {
            return false;
        }
    }
    if !has_hyphen {
        return false;
    }
    !matches!(
        local,
        "annotation-xml"
            | "color-profile"
            | "font-face"
            | "font-face-src"
            | "font-face-uri"
            | "font-face-format"
            | "font-face-name"
            | "missing-glyph"
    )
}

impl Document {
    /// Returns `true` if `local` is a valid HTML shadow host local name.
    /// Convenience alias for [`is_valid_shadow_host_name`].
    pub fn is_valid_shadow_host_name(local: &str) -> bool {
        is_valid_shadow_host_name(local)
    }

    /// Attaches a new shadow root to `host` per WHATWG DOM §4.8.
    ///
    /// The shadow root is allocated as a [`NodeKind::DocumentFragment`] node
    /// in this document's arena and linked to `host` via the out-of-line
    /// shadow table.
    pub fn attach_shadow(
        &mut self,
        host: NodeId,
        init: ShadowRootInit,
    ) -> Result<NodeId, ShadowError> {
        let NodeData::Element { name, .. } = self.node(host).data else {
            return Err(ShadowError::NotElement);
        };
        if self.known_namespace(host) != Some(Namespace::Html) {
            return Err(ShadowError::InvalidHostName);
        }
        if !is_valid_shadow_host_name(self.atom_str(name)) {
            return Err(ShadowError::InvalidHostName);
        }
        if self.shadow_root(host).is_some() {
            return Err(ShadowError::AlreadyHasShadowRoot);
        }

        let shadow_root = self.alloc(NodeData::DocumentFragment);
        let data = ShadowRootData {
            host,
            mode: init.mode,
            delegates_focus: init.delegates_focus,
            slot_assignment: init.slot_assignment,
            clonable: init.clonable,
            serializable: init.serializable,
        };
        let store = self.shadows.get_or_insert_with(Box::default);
        store.host_to_root.insert(host, shadow_root);
        store.root_to_data.insert(shadow_root, data);

        if self.is_connected(host) {
            self.set_connected_bit(shadow_root, true);
        }
        self.record_mutation(host);
        Ok(shadow_root)
    }

    /// The shadow root hosted by `host` (open or closed), if any.
    pub fn shadow_root(&self, host: NodeId) -> Option<NodeId> {
        self.shadows
            .as_deref()?
            .host_to_root
            .get(&host)
            .copied()
    }

    /// The open shadow root hosted by `host`, or `None` if `host` has no
    /// shadow root or its shadow root is closed (`Element.prototype.shadowRoot`).
    pub fn open_shadow_root(&self, host: NodeId) -> Option<NodeId> {
        let store = self.shadows.as_deref()?;
        let &root = store.host_to_root.get(&host)?;
        let data = store.root_to_data.get(&root)?;
        (data.mode == ShadowRootMode::Open).then_some(root)
    }

    /// The shadow host element of `root`, if `root` is a shadow root.
    pub fn shadow_host(&self, root: NodeId) -> Option<NodeId> {
        self.shadows
            .as_deref()?
            .root_to_data
            .get(&root)
            .map(|d| d.host)
    }

    /// The metadata of `root`, if `root` is a shadow root.
    pub fn shadow_root_data(&self, root: NodeId) -> Option<&ShadowRootData> {
        self.shadows.as_deref()?.root_to_data.get(&root)
    }

    /// `true` if `node` is a shadow root attached to some host in this document.
    pub fn is_shadow_root(&self, node: NodeId) -> bool {
        self.shadows
            .as_deref()
            .is_some_and(|s| s.root_to_data.contains_key(&node))
    }

    /// Light-tree root of `node` (`Node.prototype.getRootNode({ composed: false })`).
    /// Stops at a `ShadowRoot`, `DocumentFragment`, `Document`, or detached node.
    pub fn root_node(&self, node: NodeId) -> NodeId {
        let limit = self.nodes.len();
        let mut curr = node;
        let mut steps = 0usize;
        while steps <= limit {
            let Some(parent) = self.node(curr).parent else {
                break;
            };
            curr = parent;
            steps += 1;
        }
        curr
    }

    /// Shadow-including root of `node` (`Node.prototype.getRootNode({ composed: true })`).
    /// Iteratively crosses shadow host boundaries with a cycle bound.
    pub fn composed_root(&self, node: NodeId) -> NodeId {
        if self.shadows.is_none() {
            return self.root_node(node);
        }
        let limit = self.nodes.len();
        let mut curr = node;
        let mut steps = 0usize;
        while steps <= limit {
            if let Some(parent) = self.node(curr).parent {
                curr = parent;
            } else if let Some(host) = self.shadow_host(curr) {
                curr = host;
            } else {
                break;
            }
            steps += 1;
        }
        curr
    }

    /// `true` if `node`'s root is a shadow root (WHATWG DOM §4.2.2).
    pub fn is_in_shadow_tree(&self, node: NodeId) -> bool {
        if self.shadows.is_none() {
            return false;
        }
        self.is_shadow_root(self.root_node(node))
    }

    /// `true` if `id` is connected to [`root`](Self::root) AND lives in the
    /// document's light tree (not inside any shadow tree). Used to keep
    /// `element_by_id` strictly scoped to the document light tree.
    #[inline]
    pub(crate) fn is_in_document_light_tree(&self, id: NodeId) -> bool {
        if !self.is_connected(id) {
            return false;
        }
        if self.shadows.is_none() {
            return true;
        }
        !self.is_in_shadow_tree(id)
    }

    /// Scoped `shadowRoot.getElementById(id)`: returns the first element in
    /// tree order inside `shadow_root`'s light tree whose `id` attribute (in
    /// no namespace) equals `id`. Does not cross into nested shadow roots or
    /// `<template>` contents.
    pub fn shadow_root_element_by_id(&self, shadow_root: NodeId, id: &str) -> Option<NodeId> {
        if id.is_empty() || !self.is_shadow_root(shadow_root) {
            return None;
        }
        let mut stack = Vec::new();
        if let Some(first) = self.node(shadow_root).first_child {
            stack.push(first);
        }
        let limit = self.nodes.len();
        let mut visited = 0usize;
        while let Some(curr) = stack.pop() {
            visited += 1;
            if visited > limit {
                break;
            }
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

    /// `true` if `ancestor` is a shadow-including inclusive ancestor of `node`
    /// (WHATWG DOM §4.2.2).
    pub fn is_shadow_including_inclusive_ancestor(
        &self,
        ancestor: NodeId,
        node: NodeId,
    ) -> bool {
        let limit = self.nodes.len();
        let mut curr = node;
        let mut steps = 0usize;
        loop {
            if curr == ancestor {
                return true;
            }
            if steps >= limit {
                return false;
            }
            if let Some(parent) = self.node(curr).parent {
                curr = parent;
            } else if let Some(host) = self.shadow_host(curr) {
                curr = host;
            } else {
                return false;
            }
            steps += 1;
        }
    }

    /// Retargets `a` against `b` per WHATWG DOM §2.9.
    pub fn retarget(&self, mut a: NodeId, b: NodeId) -> NodeId {
        if self.shadows.is_none() {
            return a;
        }
        let limit = self.nodes.len();
        let mut steps = 0usize;
        while steps <= limit {
            let root_a = self.root_node(a);
            let Some(host) = self.shadow_host(root_a) else {
                return a;
            };
            if self.is_shadow_including_inclusive_ancestor(root_a, b) {
                return a;
            }
            a = host;
            steps += 1;
        }
        a
    }

    // ----- slotting & flat-tree traversal (WHATWG DOM §4.2.2.3) -----

    /// `true` if `node` is an HTML `<slot>` element.
    pub fn is_slot(&self, node: NodeId) -> bool {
        self.is_html_element(node, atom::SLOT)
    }

    #[inline]
    fn is_slottable(&self, node: NodeId) -> bool {
        matches!(
            self.node(node).data,
            NodeData::Element { .. } | NodeData::Text { .. } | NodeData::TextOwned(_)
        )
    }

    #[inline]
    fn slottable_name(&self, slottable: NodeId) -> &str {
        match self.node(slottable).data {
            NodeData::Element { .. } => self.attribute(slottable, atom::SLOT).unwrap_or(""),
            _ => "",
        }
    }

    /// Sets the manually assigned slottables for `slot`
    /// (`HTMLSlotElement.prototype.assign(...nodes)`).
    ///
    /// Only takes effect if `slot` is an HTML `<slot>` inside a shadow root
    /// with [`SlotAssignmentMode::Manual`]. Keeps only unique `Element`/`Text`
    /// nodes whose light-tree parent is that shadow root's host, removing them
    /// from any other slot's manual assignment in the same document.
    pub fn assign_slot_manual(&mut self, slot: NodeId, nodes: &[NodeId]) {
        if !self.is_slot(slot) {
            return;
        }
        let root = self.root_node(slot);
        let Some(host) = self
            .shadow_root_data(root)
            .filter(|d| d.slot_assignment == SlotAssignmentMode::Manual)
            .map(|d| d.host)
        else {
            return;
        };

        let mut filtered: Vec<NodeId> = Vec::new();
        let mut seen: HashSet<NodeId> = HashSet::new();
        for &n in nodes {
            if self.is_slottable(n)
                && self.node(n).parent == Some(host)
                && seen.insert(n)
                && filtered.try_reserve(1).is_ok()
            {
                filtered.push(n);
            }
        }

        if let Some(store) = self.shadows.as_deref_mut() {
            // A slottable can belong to at most one slot's manual assignment.
            if !filtered.is_empty() && !store.manual_slots.is_empty() {
                store.manual_slots.retain(|&other_slot, list| {
                    if other_slot == slot {
                        return true;
                    }
                    list.retain(|n| !seen.contains(n));
                    !list.is_empty()
                });
            }
            if filtered.is_empty() {
                store.manual_slots.remove(&slot);
            } else {
                store.manual_slots.insert(slot, filtered);
            }
        }
        self.record_mutation(slot);
    }

    /// Finds the first `<slot>` in `shadow_root` (in tree order) whose `name`
    /// attribute (defaulting to `""`) equals `wanted_name`.
    fn first_named_slot_in(&self, shadow_root: NodeId, wanted_name: &str) -> Option<NodeId> {
        let mut stack = Vec::new();
        if let Some(first) = self.node(shadow_root).first_child {
            stack.push(first);
        }
        let limit = self.nodes.len();
        let mut visited = 0usize;
        while let Some(curr) = stack.pop() {
            visited += 1;
            if visited > limit {
                break;
            }
            if self.is_slot(curr) && self.attribute(curr, atom::NAME).unwrap_or("") == wanted_name {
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

    /// Finds the `<slot>` element to which `slottable` is assigned per
    /// WHATWG DOM §4.2.2.3 (`find a slot`).
    ///
    /// When `open_only` is `true` (as in `Element.prototype.assignedSlot` /
    /// `Text.prototype.assignedSlot`), returns `None` if the host's shadow
    /// root is closed.
    pub fn find_slot(&self, slottable: NodeId, open_only: bool) -> Option<NodeId> {
        if self.shadows.is_none() || !self.is_slottable(slottable) {
            return None;
        }
        let parent = self.node(slottable).parent?;
        let store = self.shadows.as_deref()?;
        let &shadow_root = store.host_to_root.get(&parent)?;
        let data = store.root_to_data.get(&shadow_root)?;
        if open_only && data.mode != ShadowRootMode::Open {
            return None;
        }
        match data.slot_assignment {
            SlotAssignmentMode::Manual => {
                for (&slot, list) in &store.manual_slots {
                    if list.contains(&slottable)
                        && self.is_slot(slot)
                        && self.root_node(slot) == shadow_root
                    {
                        return Some(slot);
                    }
                }
                None
            }
            SlotAssignmentMode::Named => {
                let wanted = self.slottable_name(slottable);
                self.first_named_slot_in(shadow_root, wanted)
            }
        }
    }

    /// Direct (unflattened) slottables assigned to `slot` (WHATWG DOM §4.2.2.3
    /// "find slottables").
    fn direct_assigned_nodes(&self, slot: NodeId) -> Vec<NodeId> {
        if self.shadows.is_none() || !self.is_slot(slot) {
            return Vec::new();
        }
        let root = self.root_node(slot);
        let Some(store) = self.shadows.as_deref() else {
            return Vec::new();
        };
        let Some(data) = store.root_to_data.get(&root) else {
            return Vec::new();
        };
        let host = data.host;
        match data.slot_assignment {
            SlotAssignmentMode::Manual => {
                let Some(list) = store.manual_slots.get(&slot) else {
                    return Vec::new();
                };
                let mut out = Vec::new();
                for &n in list {
                    if self.is_slottable(n)
                        && self.node(n).parent == Some(host)
                        && out.try_reserve(1).is_ok()
                    {
                        out.push(n);
                    }
                }
                out
            }
            SlotAssignmentMode::Named => {
                let slot_name = self.attribute(slot, atom::NAME).unwrap_or("");
                if self.first_named_slot_in(root, slot_name) != Some(slot) {
                    return Vec::new();
                }
                let mut out = Vec::new();
                for child in self.children(host) {
                    if self.is_slottable(child)
                        && self.slottable_name(child) == slot_name
                        && out.try_reserve(1).is_ok()
                    {
                        out.push(child);
                    }
                }
                out
            }
        }
    }

    /// Returns the nodes assigned to `slot` (`HTMLSlotElement.prototype.assignedNodes`).
    ///
    /// - When `flatten == false`: returns directly assigned slottables.
    /// - When `flatten == true`: iteratively flattens nested `<slot>` elements
    ///   (falling back to a `<slot>`'s own slottable children when nothing is
    ///   assigned to it), bounded against cycles and deep nesting.
    pub fn assigned_nodes(&self, slot: NodeId, flatten: bool) -> Vec<NodeId> {
        if !flatten {
            return self.direct_assigned_nodes(slot);
        }
        if self.shadows.is_none() || !self.is_slot(slot) || !self.is_in_shadow_tree(slot) {
            return Vec::new();
        }

        enum Step {
            ExpandSlot(NodeId),
            Emit(NodeId),
        }

        let mut out = Vec::new();
        let mut stack = vec![Step::ExpandSlot(slot)];
        let mut visited_slots: HashSet<NodeId> = HashSet::new();
        let budget = self.nodes.len().saturating_add(1);
        let mut steps = 0usize;

        while let Some(step) = stack.pop() {
            steps += 1;
            if steps > budget {
                break;
            }
            match step {
                Step::Emit(n) => {
                    if out.try_reserve(1).is_ok() {
                        out.push(n);
                    }
                }
                Step::ExpandSlot(s) => {
                    if !visited_slots.insert(s) {
                        continue;
                    }
                    let mut slottables = self.direct_assigned_nodes(s);
                    if slottables.is_empty() {
                        for child in self.children(s) {
                            if self.is_slottable(child) && slottables.try_reserve(1).is_ok() {
                                slottables.push(child);
                            }
                        }
                    }
                    // Push in reverse so stack pops in forward tree order.
                    for &node in slottables.iter().rev() {
                        let next = if self.is_slot(node) && self.is_in_shadow_tree(node) {
                            Step::ExpandSlot(node)
                        } else {
                            Step::Emit(node)
                        };
                        if stack.try_reserve(1).is_ok() {
                            stack.push(next);
                        }
                    }
                }
            }
        }
        out
    }

    /// Returns the element nodes assigned to `slot`
    /// (`HTMLSlotElement.prototype.assignedElements`).
    pub fn assigned_elements(&self, slot: NodeId, flatten: bool) -> Vec<NodeId> {
        let mut nodes = self.assigned_nodes(slot, flatten);
        nodes.retain(|&n| self.kind(n) == NodeKind::Element);
        nodes
    }

    /// Returns the flat-tree children of `node` (CSS Scoping / Shadow DOM flat
    /// tree):
    ///
    /// - If `node` hosts a shadow root: the children of its shadow root.
    /// - If `node` is a `<slot>` inside a shadow tree: its directly assigned
    ///   nodes if non-empty, otherwise its light-tree fallback children.
    /// - Otherwise: its light-tree children.
    pub fn flat_tree_children(&self, node: NodeId) -> Vec<NodeId> {
        if let Some(sr) = self.shadow_root(node) {
            return self.children(sr).collect();
        }
        if self.is_slot(node) && self.is_in_shadow_tree(node) {
            let assigned = self.direct_assigned_nodes(node);
            if !assigned.is_empty() {
                return assigned;
            }
        }
        self.children(node).collect()
    }

    /// Returns the flat-tree parent of `node`, or `None` if `node` is not part
    /// of the flat tree (e.g., an unslotted light-tree child of a shadow host,
    /// an unused fallback child of a populated `<slot>`, a detached root, or a
    /// `ShadowRoot` itself).
    pub fn flat_tree_parent(&self, node: NodeId) -> Option<NodeId> {
        if self.shadows.is_none() {
            return self.node(node).parent;
        }
        if self.is_shadow_root(node) {
            return None;
        }
        if let Some(slot) = self.find_slot(node, false) {
            return Some(slot);
        }
        let parent = self.node(node).parent?;
        if let Some(host) = self.shadow_host(parent) {
            return Some(host);
        }
        if self.shadow_root(parent).is_some() {
            // Light-tree child of a shadow host that was not assigned to any slot.
            return None;
        }
        if self.is_slot(parent)
            && self.is_in_shadow_tree(parent)
            && !self.direct_assigned_nodes(parent).is_empty()
        {
            // Fallback child suppressed because the slot has assigned slottables.
            return None;
        }
        Some(parent)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AttrNamespace, AttrPrefix};

    #[test]
    fn valid_and_invalid_shadow_host_names() {
        let standard_18 = [
            "article",
            "aside",
            "blockquote",
            "body",
            "div",
            "footer",
            "h1",
            "h2",
            "h3",
            "h4",
            "h5",
            "h6",
            "header",
            "main",
            "nav",
            "p",
            "section",
            "span",
        ];
        for name in standard_18 {
            assert!(is_valid_shadow_host_name(name), "expected valid: {name}");
            assert!(Document::is_valid_shadow_host_name(name));
        }

        // Valid custom elements.
        for name in [
            "x-foo",
            "my-component",
            "a-",
            "a-1_2.3",
            "custom-elem-é",
            "widget-\u{10000}",
        ] {
            assert!(is_valid_shadow_host_name(name), "expected valid: {name}");
        }

        // Invalid standard HTML elements.
        for name in [
            "",
            "a",
            "button",
            "form",
            "html",
            "img",
            "input",
            "li",
            "select",
            "slot",
            "table",
            "template",
            "textarea",
            "ul",
            "video",
            "DIV",
        ] {
            assert!(!is_valid_shadow_host_name(name), "expected invalid: {name}");
        }

        // Forbidden hyphenated names (8).
        for name in [
            "annotation-xml",
            "color-profile",
            "font-face",
            "font-face-src",
            "font-face-uri",
            "font-face-format",
            "font-face-name",
            "missing-glyph",
        ] {
            assert!(!is_valid_shadow_host_name(name), "expected forbidden: {name}");
        }

        // Malformed custom element names.
        for name in [
            "-foo",
            "1-foo",
            "Foo-bar",
            "foo-Bar",
            "foo-bar:baz",
            "foo bar-baz",
            "É-foo",
        ] {
            assert!(!is_valid_shadow_host_name(name), "expected invalid: {name}");
        }
    }

    #[test]
    fn attach_shadow_validation_and_open_closed_modes() {
        let mut doc = Document::new();
        assert!(doc.shadows.is_none());

        // Non-elements fail with NotElement.
        let txt = doc.create_text("hi");
        let comment = doc.create_comment("c");
        let frag = doc.create_fragment();
        assert_eq!(
            doc.attach_shadow(doc.root(), ShadowRootInit::open()),
            Err(ShadowError::NotElement)
        );
        assert_eq!(
            doc.attach_shadow(txt, ShadowRootInit::open()),
            Err(ShadowError::NotElement)
        );
        assert_eq!(
            doc.attach_shadow(comment, ShadowRootInit::open()),
            Err(ShadowError::NotElement)
        );
        assert_eq!(
            doc.attach_shadow(frag, ShadowRootInit::open()),
            Err(ShadowError::NotElement)
        );

        // Non-HTML namespace elements (even with local name "div") fail with InvalidHostName.
        let svg_div = doc.create_element(Namespace::Svg, atom::DIV);
        let xml_div = doc.create_element_ns("urn:example", "ex", atom::DIV);
        assert_eq!(
            doc.attach_shadow(svg_div, ShadowRootInit::open()),
            Err(ShadowError::InvalidHostName)
        );
        assert_eq!(
            doc.attach_shadow(xml_div, ShadowRootInit::open()),
            Err(ShadowError::InvalidHostName)
        );

        // Disallowed HTML element names fail with InvalidHostName.
        let input = doc.create_element(Namespace::Html, atom::INPUT);
        let forbidden_atom = doc.intern("font-face");
        let forbidden = doc.create_element(Namespace::Html, forbidden_atom);
        assert_eq!(
            doc.attach_shadow(input, ShadowRootInit::open()),
            Err(ShadowError::InvalidHostName)
        );
        assert_eq!(
            doc.attach_shadow(forbidden, ShadowRootInit::open()),
            Err(ShadowError::InvalidHostName)
        );
        // Failed attach_shadow must not lazily allocate ShadowStore!
        assert!(doc.shadows.is_none());

        // Valid open shadow root on standard HTML host.
        let host_open = doc.create_element(Namespace::Html, atom::DIV);
        let epoch_before = doc.mutation_epoch();
        let init_open = ShadowRootInit {
            mode: ShadowRootMode::Open,
            delegates_focus: true,
            slot_assignment: SlotAssignmentMode::Named,
            clonable: true,
            serializable: true,
        };
        let sr_open = doc.attach_shadow(host_open, init_open).unwrap();
        assert_eq!(doc.mutation_epoch(), epoch_before + 1);
        assert_eq!(doc.kind(sr_open), NodeKind::DocumentFragment);
        assert!(doc.is_shadow_root(sr_open));
        assert!(!doc.is_shadow_root(host_open));
        assert!(!doc.is_shadow_root(frag));
        assert_eq!(doc.shadow_root(host_open), Some(sr_open));
        assert_eq!(doc.open_shadow_root(host_open), Some(sr_open));
        assert_eq!(doc.shadow_host(sr_open), Some(host_open));
        assert_eq!(
            doc.shadow_root_data(sr_open),
            Some(&ShadowRootData {
                host: host_open,
                mode: ShadowRootMode::Open,
                delegates_focus: true,
                slot_assignment: SlotAssignmentMode::Named,
                clonable: true,
                serializable: true,
            })
        );

        // Attaching a second shadow root fails with AlreadyHasShadowRoot.
        assert_eq!(
            doc.attach_shadow(host_open, ShadowRootInit::closed()),
            Err(ShadowError::AlreadyHasShadowRoot)
        );

        // Valid closed shadow root on custom element host.
        let custom_name = doc.intern("x-widget");
        let host_closed = doc.create_element(Namespace::Html, custom_name);
        let sr_closed = doc
            .attach_shadow(host_closed, ShadowRootInit::closed())
            .unwrap();
        assert_eq!(doc.shadow_root(host_closed), Some(sr_closed));
        assert_eq!(doc.open_shadow_root(host_closed), None);
        assert_eq!(doc.shadow_host(sr_closed), Some(host_closed));
    }

    #[test]
    fn connectivity_and_element_by_id_isolation_across_nested_shadows() {
        let mut doc = Document::new();
        let body = doc.create_element(Namespace::Html, atom::BODY);
        doc.append_child(doc.root(), body);

        // Build a detached host with 2-level nested shadow trees BEFORE connecting.
        let outer_host = doc.create_element(Namespace::Html, atom::DIV);
        doc.set_attribute(outer_host, atom::ID, "outer-host");
        let outer_sr = doc
            .attach_shadow(outer_host, ShadowRootInit::open())
            .unwrap();
        let inner_host = doc.create_element(Namespace::Html, atom::SECTION);
        doc.set_attribute(inner_host, atom::ID, "shared-id");
        doc.append_child(outer_sr, inner_host);

        let inner_sr = doc
            .attach_shadow(inner_host, ShadowRootInit::closed())
            .unwrap();
        let inner_leaf = doc.create_element(Namespace::Html, atom::SPAN);
        doc.set_attribute(inner_leaf, atom::ID, "shared-id");
        doc.append_child(inner_sr, inner_leaf);

        // Nothing is connected yet.
        for n in [outer_host, outer_sr, inner_host, inner_sr, inner_leaf] {
            assert!(!doc.is_connected(n));
        }
        assert_eq!(doc.root_node(inner_leaf), inner_sr);
        assert_eq!(doc.composed_root(inner_leaf), outer_host);
        assert!(doc.is_in_shadow_tree(outer_sr));
        assert!(doc.is_in_shadow_tree(inner_host));
        assert!(doc.is_in_shadow_tree(inner_leaf));
        assert!(!doc.is_in_shadow_tree(outer_host));

        // Connect outer_host -> ALL nested shadow trees become connected!
        doc.append_child(body, outer_host);
        for n in [outer_host, outer_sr, inner_host, inner_sr, inner_leaf] {
            assert!(doc.is_connected(n), "expected connected: {n:?}");
        }
        assert_eq!(doc.composed_root(inner_leaf), doc.root());
        assert_eq!(doc.root_node(inner_leaf), inner_sr);

        // Document element_by_id sees outer-host, NEVER sees shadow-tree IDs!
        assert_eq!(doc.element_by_id("outer-host"), Some(outer_host));
        assert_eq!(doc.element_by_id("shared-id"), None);

        // Scoped shadow_root_element_by_id sees only its own shadow tree!
        assert_eq!(
            doc.shadow_root_element_by_id(outer_sr, "shared-id"),
            Some(inner_host)
        );
        assert_eq!(
            doc.shadow_root_element_by_id(inner_sr, "shared-id"),
            Some(inner_leaf)
        );
        assert_eq!(doc.shadow_root_element_by_id(outer_sr, "outer-host"), None);
        assert_eq!(doc.shadow_root_element_by_id(outer_sr, ""), None);
        assert_eq!(doc.shadow_root_element_by_id(outer_host, "shared-id"), None);

        // Mutating an id inside a connected shadow tree does NOT leak into element_by_id!
        doc.set_attribute(inner_leaf, atom::ID, "shadow-mutated");
        assert_eq!(doc.element_by_id("shadow-mutated"), None);
        assert_eq!(
            doc.shadow_root_element_by_id(inner_sr, "shadow-mutated"),
            Some(inner_leaf)
        );
        // Does not cross from outer_sr into inner_sr.
        assert_eq!(doc.shadow_root_element_by_id(outer_sr, "shadow-mutated"), None);

        // Attaching a shadow root to an ALREADY connected host connects it immediately.
        let host2 = doc.create_element(Namespace::Html, atom::DIV);
        doc.append_child(body, host2);
        let sr2 = doc.attach_shadow(host2, ShadowRootInit::open()).unwrap();
        assert!(doc.is_connected(sr2));

        // Moving an element WITH an id from light tree -> connected shadow tree removes it from element_by_id!
        let nomad = doc.create_element(Namespace::Html, atom::P);
        doc.set_attribute(nomad, atom::ID, "nomad");
        doc.append_child(body, nomad);
        assert_eq!(doc.element_by_id("nomad"), Some(nomad));
        doc.append_child(sr2, nomad);
        assert!(doc.is_connected(nomad));
        assert!(doc.is_in_shadow_tree(nomad));
        assert_eq!(doc.element_by_id("nomad"), None);
        assert_eq!(doc.shadow_root_element_by_id(sr2, "nomad"), Some(nomad));

        // Moving it BACK to light tree re-registers it in element_by_id!
        doc.append_child(body, nomad);
        assert!(!doc.is_in_shadow_tree(nomad));
        assert_eq!(doc.element_by_id("nomad"), Some(nomad));

        // Reparenting children from light tree into shadow tree unindexes them.
        let holder = doc.create_element(Namespace::Html, atom::DIV);
        doc.append_child(body, holder);
        doc.append_child(holder, nomad);
        assert_eq!(doc.element_by_id("nomad"), Some(nomad));
        doc.reparent_children(holder, sr2);
        assert_eq!(doc.element_by_id("nomad"), None);
        doc.reparent_children(sr2, holder);
        assert_eq!(doc.element_by_id("nomad"), Some(nomad));

        // Detaching outer_host disconnects all nested shadow trees!
        doc.detach(outer_host);
        for n in [outer_host, outer_sr, inner_host, inner_sr, inner_leaf] {
            assert!(!doc.is_connected(n));
        }
        assert_eq!(doc.element_by_id("outer-host"), None);
    }

    #[test]
    fn shadow_including_ancestor_and_retarget() {
        let mut doc = Document::new();
        let body = doc.create_element(Namespace::Html, atom::BODY);
        let sibling = doc.create_element(Namespace::Html, atom::DIV);
        let h1 = doc.create_element(Namespace::Html, atom::DIV);
        doc.append_child(doc.root(), body);
        doc.append_child(body, sibling);
        doc.append_child(body, h1);

        let sr1 = doc.attach_shadow(h1, ShadowRootInit::open()).unwrap();
        let in_sr1 = doc.create_element(Namespace::Html, atom::SPAN);
        let h2 = doc.create_element(Namespace::Html, atom::DIV);
        doc.append_child(sr1, in_sr1);
        doc.append_child(sr1, h2);

        let sr2 = doc.attach_shadow(h2, ShadowRootInit::closed()).unwrap();
        let in_sr2 = doc.create_element(Namespace::Html, atom::P);
        doc.append_child(sr2, in_sr2);

        // Shadow-including inclusive ancestor checks.
        assert!(doc.is_shadow_including_inclusive_ancestor(doc.root(), in_sr2));
        assert!(doc.is_shadow_including_inclusive_ancestor(body, in_sr2));
        assert!(doc.is_shadow_including_inclusive_ancestor(h1, in_sr2));
        assert!(doc.is_shadow_including_inclusive_ancestor(sr1, in_sr2));
        assert!(doc.is_shadow_including_inclusive_ancestor(h2, in_sr2));
        assert!(doc.is_shadow_including_inclusive_ancestor(sr2, in_sr2));
        assert!(doc.is_shadow_including_inclusive_ancestor(in_sr2, in_sr2));
        assert!(!doc.is_shadow_including_inclusive_ancestor(sibling, in_sr2));
        assert!(!doc.is_shadow_including_inclusive_ancestor(in_sr1, in_sr2));
        assert!(!doc.is_shadow_including_inclusive_ancestor(sr2, h2));
        assert!(!doc.is_shadow_including_inclusive_ancestor(sr1, h1));

        // WHATWG DOM §2.9 retarget(a, b):
        // Same shadow tree -> unchanged.
        assert_eq!(doc.retarget(in_sr2, in_sr2), in_sr2);
        assert_eq!(doc.retarget(in_sr2, sr2), in_sr2);
        // Inner shadow -> outer shadow -> retargets to h2.
        assert_eq!(doc.retarget(in_sr2, in_sr1), h2);
        assert_eq!(doc.retarget(in_sr2, h2), h2);
        assert_eq!(doc.retarget(in_sr2, sr1), h2);
        // Inner shadow -> light tree -> retargets to h1.
        assert_eq!(doc.retarget(in_sr2, h1), h1);
        assert_eq!(doc.retarget(in_sr2, sibling), h1);
        assert_eq!(doc.retarget(in_sr2, doc.root()), h1);
        // Outer shadow -> inner shadow -> sr1 IS ancestor of in_sr2, so unchanged!
        assert_eq!(doc.retarget(in_sr1, in_sr2), in_sr1);
        // Light tree -> shadow tree -> unchanged!
        assert_eq!(doc.retarget(sibling, in_sr2), sibling);
        assert_eq!(doc.retarget(h1, in_sr2), h1);
    }

    #[test]
    fn named_slotting_flattening_fallback_and_flat_tree() {
        let mut doc = Document::new();
        let outer_host = doc.create_element(Namespace::Html, atom::DIV);
        doc.append_child(doc.root(), outer_host);

        // Light-tree children of outer_host:
        let title_el = doc.create_element(Namespace::Html, atom::H1);
        doc.set_attribute(title_el, atom::SLOT, "header");
        let default_el = doc.create_element(Namespace::Html, atom::P);
        let default_txt = doc.create_text("hello");
        let comment = doc.create_comment("not slottable");
        let unmatched = doc.create_element(Namespace::Html, atom::SPAN);
        doc.set_attribute(unmatched, atom::SLOT, "nowhere");
        doc.append_child(outer_host, title_el);
        doc.append_child(outer_host, default_el);
        doc.append_child(outer_host, default_txt);
        doc.append_child(outer_host, comment);
        doc.append_child(outer_host, unmatched);

        let outer_sr = doc
            .attach_shadow(outer_host, ShadowRootInit::open())
            .unwrap();
        let header_slot1 = doc.create_element(Namespace::Html, atom::SLOT);
        doc.set_attribute(header_slot1, atom::NAME, "header");
        let header_slot2 = doc.create_element(Namespace::Html, atom::SLOT);
        doc.set_attribute(header_slot2, atom::NAME, "header");
        let empty_slot = doc.create_element(Namespace::Html, atom::SLOT);
        doc.set_attribute(empty_slot, atom::NAME, "footer");
        let fb_el = doc.create_element(Namespace::Html, atom::SPAN);
        let fb_comment = doc.create_comment("fallback comment");
        let fb_txt = doc.create_text("default footer");
        doc.append_child(empty_slot, fb_el);
        doc.append_child(empty_slot, fb_comment);
        doc.append_child(empty_slot, fb_txt);

        // Inner shadow host inside outer_sr forwarding outer default slot!
        let inner_host = doc.create_element(Namespace::Html, atom::DIV);
        let outer_default_slot = doc.create_element(Namespace::Html, atom::SLOT);
        doc.append_child(inner_host, outer_default_slot);

        let inner_sr = doc
            .attach_shadow(inner_host, ShadowRootInit::closed())
            .unwrap();
        let inner_default_slot = doc.create_element(Namespace::Html, atom::SLOT);
        doc.append_child(inner_sr, inner_default_slot);

        doc.append_child(outer_sr, header_slot1);
        doc.append_child(outer_sr, header_slot2);
        doc.append_child(outer_sr, inner_host);
        doc.append_child(outer_sr, empty_slot);

        assert!(doc.is_slot(header_slot1));
        assert!(!doc.is_slot(outer_host));

        // find_slot: first matching slot wins, Text goes to default slot, Comment never slotted.
        assert_eq!(doc.find_slot(title_el, true), Some(header_slot1));
        assert_eq!(doc.find_slot(default_el, true), Some(outer_default_slot));
        assert_eq!(doc.find_slot(default_txt, true), Some(outer_default_slot));
        assert_eq!(doc.find_slot(comment, false), None);
        assert_eq!(doc.find_slot(unmatched, false), None);

        // open_only respects Closed shadow roots!
        assert_eq!(doc.find_slot(outer_default_slot, false), Some(inner_default_slot));
        assert_eq!(doc.find_slot(outer_default_slot, true), None);

        // Direct assigned_nodes / assigned_elements:
        assert_eq!(doc.assigned_nodes(header_slot1, false), vec![title_el]);
        assert!(doc.assigned_nodes(header_slot2, false).is_empty());
        assert_eq!(
            doc.assigned_nodes(outer_default_slot, false),
            vec![default_el, default_txt]
        );
        assert_eq!(
            doc.assigned_elements(outer_default_slot, false),
            vec![default_el]
        );

        // Nested slot flattening!
        assert_eq!(
            doc.assigned_nodes(inner_default_slot, false),
            vec![outer_default_slot]
        );
        assert_eq!(
            doc.assigned_nodes(inner_default_slot, true),
            vec![default_el, default_txt]
        );
        assert_eq!(
            doc.assigned_elements(inner_default_slot, true),
            vec![default_el]
        );

        // Fallback content on empty slot (flattening excludes non-slottable comment).
        assert!(doc.assigned_nodes(empty_slot, false).is_empty());
        assert_eq!(doc.assigned_nodes(empty_slot, true), vec![fb_el, fb_txt]);
        assert_eq!(doc.assigned_elements(empty_slot, true), vec![fb_el]);

        // Flat-tree children & parents:
        assert_eq!(
            doc.flat_tree_children(outer_host),
            vec![header_slot1, header_slot2, inner_host, empty_slot]
        );
        assert_eq!(doc.flat_tree_children(header_slot1), vec![title_el]);
        assert_eq!(
            doc.flat_tree_children(empty_slot),
            vec![fb_el, fb_comment, fb_txt]
        );
        assert_eq!(doc.flat_tree_children(inner_host), vec![inner_default_slot]);
        assert_eq!(
            doc.flat_tree_children(inner_default_slot),
            vec![outer_default_slot]
        );
        assert_eq!(
            doc.flat_tree_children(outer_default_slot),
            vec![default_el, default_txt]
        );

        assert_eq!(doc.flat_tree_parent(header_slot1), Some(outer_host));
        assert_eq!(doc.flat_tree_parent(title_el), Some(header_slot1));
        assert_eq!(doc.flat_tree_parent(unmatched), None);
        assert_eq!(doc.flat_tree_parent(fb_el), Some(empty_slot));
        assert_eq!(doc.flat_tree_parent(outer_sr), None);

        // A <slot> in the document light tree (not inside a shadow root) has no assigned nodes.
        let light_slot = doc.create_element(Namespace::Html, atom::SLOT);
        let light_fb = doc.create_element(Namespace::Html, atom::SPAN);
        doc.append_child(light_slot, light_fb);
        doc.append_child(doc.root(), light_slot);
        assert!(doc.assigned_nodes(light_slot, false).is_empty());
        assert!(doc.assigned_nodes(light_slot, true).is_empty());
    }

    #[test]
    fn manual_slotting_reassignment_and_cleanup() {
        let mut doc = Document::new();
        let host = doc.create_element(Namespace::Html, atom::DIV);
        let outsider = doc.create_element(Namespace::Html, atom::SPAN);
        doc.append_child(doc.root(), host);
        doc.append_child(doc.root(), outsider);

        let a = doc.create_element(Namespace::Html, atom::P);
        let b = doc.create_text("txt");
        let c = doc.create_comment("comment");
        doc.append_child(host, a);
        doc.append_child(host, b);
        doc.append_child(host, c);

        let sr = doc
            .attach_shadow(
                host,
                ShadowRootInit {
                    mode: ShadowRootMode::Open,
                    delegates_focus: false,
                    slot_assignment: SlotAssignmentMode::Manual,
                    clonable: false,
                    serializable: false,
                },
            )
            .unwrap();
        let s1 = doc.create_element(Namespace::Html, atom::SLOT);
        let s2 = doc.create_element(Namespace::Html, atom::SLOT);
        doc.append_child(sr, s1);
        doc.append_child(sr, s2);

        // Unassigned initially even though s1 has no name!
        assert_eq!(doc.find_slot(a, false), None);
        assert!(doc.assigned_nodes(s1, false).is_empty());

        // Manual assign filters duplicates, non-slottables, and non-children of host; preserves order.
        doc.assign_slot_manual(s1, &[b, c, outsider, a, b]);
        assert_eq!(doc.assigned_nodes(s1, false), vec![b, a]);
        assert_eq!(doc.assigned_elements(s1, false), vec![a]);
        assert_eq!(doc.find_slot(a, true), Some(s1));
        assert_eq!(doc.find_slot(b, true), Some(s1));

        // Reassigning `a` to `s2` removes it from `s1`!
        doc.assign_slot_manual(s2, &[a]);
        assert_eq!(doc.assigned_nodes(s1, false), vec![b]);
        assert_eq!(doc.assigned_nodes(s2, false), vec![a]);
        assert_eq!(doc.find_slot(a, true), Some(s2));

        // Detaching `b` from host immediately drops it from `s1` results.
        doc.detach(b);
        assert!(doc.assigned_nodes(s1, false).is_empty());
        assert_eq!(doc.find_slot(b, false), None);

        // Destroying `a` cleans it from manual_slots so a reused NodeId never gets falsely slotted!
        doc.destroy_node(a);
        assert!(doc.assigned_nodes(s2, false).is_empty());
        let reused = doc.create_element(Namespace::Html, atom::SPAN);
        assert_eq!(reused, a);
        doc.append_child(host, reused);
        assert!(doc.assigned_nodes(s2, false).is_empty());
        assert_eq!(doc.find_slot(reused, false), None);
    }

    #[test]
    fn clone_destroy_and_compact_with_shadow_roots() {
        let mut doc = Document::new();
        doc.set_auto_compact_threshold(usize::MAX);

        let host1 = doc.create_element(Namespace::Html, atom::DIV);
        let host2 = doc.create_element(Namespace::Html, atom::DIV);
        doc.append_child(doc.root(), host1);
        doc.append_child(doc.root(), host2);

        // host1 has clonable: true, host2 has clonable: false.
        let sr1 = doc
            .attach_shadow(
                host1,
                ShadowRootInit {
                    mode: ShadowRootMode::Open,
                    delegates_focus: true,
                    slot_assignment: SlotAssignmentMode::Named,
                    clonable: true,
                    serializable: true,
                },
            )
            .unwrap();
        let inner1 = doc.create_element(Namespace::Html, atom::P);
        doc.insert_text(inner1, None, "cloned shadow");
        doc.append_child(sr1, inner1);

        let sr2 = doc.attach_shadow(host2, ShadowRootInit::closed()).unwrap();
        let inner2 = doc.create_element(Namespace::Html, atom::SPAN);
        doc.insert_text(inner2, None, "not cloned");
        doc.append_child(sr2, inner2);

        // ShadowRoot itself cannot be cloned directly.
        assert_eq!(doc.clone_subtree(sr1), None);

        let copy1 = doc.clone_subtree(host1).unwrap();
        let copy1_sr = doc.shadow_root(copy1).unwrap();
        assert_ne!(copy1_sr, sr1);
        assert_eq!(doc.shadow_host(copy1_sr), Some(copy1));
        assert_eq!(doc.inner_html(copy1_sr), "<p>cloned shadow</p>");
        assert!(!doc.is_connected(copy1_sr));

        let copy2 = doc.clone_subtree(host2).unwrap();
        assert_eq!(doc.shadow_root(copy2), None);

        // Create dead text/attrs and compact: live shadow roots survive intact!
        let trash = doc.create_text(&"x".repeat(4096));
        doc.push_attribute(host1, AttrNamespace::None, AttrPrefix::None, atom::CLASS, "c");
        doc.destroy_node(trash);
        doc.destroy_subtree(copy1);
        doc.destroy_subtree(copy2);

        let epoch = doc.mutation_epoch();
        doc.compact();
        assert_eq!(doc.dead_bytes(), 0);
        assert_eq!(doc.mutation_epoch(), epoch);
        assert_eq!(doc.shadow_root(host1), Some(sr1));
        assert_eq!(doc.shadow_root(host2), Some(sr2));
        assert_eq!(doc.inner_html(sr1), "<p>cloned shadow</p>");
        assert_eq!(doc.inner_html(sr2), "<span>not cloned</span>");

        // Destroying all hosts frees ShadowStore completely (back to None / 0 B overhead!).
        doc.destroy_subtree(host1);
        doc.destroy_subtree(host2);
        assert!(doc.shadows.is_none());
        doc.compact();
        assert_eq!(doc.live_node_count(), 1);
    }

    #[test]
    fn deep_nested_shadow_trees_do_not_overflow_stack() {
        let mut doc = Document::new();
        let mut parent = doc.root();
        let mut deepest = parent;
        for _ in 0..2_000 {
            let host = doc.create_element(Namespace::Html, atom::DIV);
            doc.append_child(parent, host);
            let sr = doc.attach_shadow(host, ShadowRootInit::open()).unwrap();
            parent = sr;
            deepest = sr;
        }
        let leaf = doc.create_element(Namespace::Html, atom::SPAN);
        doc.append_child(deepest, leaf);

        assert!(doc.is_connected(leaf));
        assert_eq!(doc.composed_root(leaf), doc.root());
        assert!(doc.is_shadow_including_inclusive_ancestor(doc.root(), leaf));
        let top_host = doc.first_child(doc.root()).unwrap();
        assert_eq!(doc.retarget(leaf, doc.root()), top_host);

        doc.destroy_subtree(top_host);
        assert!(doc.shadows.is_none());
        assert_eq!(doc.live_node_count(), 1);
    }

    #[test]
    fn plain_document_has_zero_shadow_overhead() {
        let mut doc = Document::new();
        let container = doc.create_element(Namespace::Html, atom::DIV);
        doc.append_child(doc.root(), container);
        for _ in 0..1_000 {
            let el = doc.create_element(Namespace::Html, atom::SPAN);
            doc.append_child(container, el);
        }
        assert!(doc.shadows.is_none());
        assert_eq!(size_of::<crate::Node>(), 32);
    }

    #[test]
    fn destroy_host_or_shadow_root_individually_and_foreign_ids() {
        let mut doc = Document::new();
        let body = doc.create_element(Namespace::Html, atom::BODY);
        let host1 = doc.create_element(Namespace::Html, atom::DIV);
        let host2 = doc.create_element(Namespace::Html, atom::DIV);
        doc.append_child(doc.root(), body);
        doc.append_child(body, host1);
        doc.append_child(body, host2);

        let sr1 = doc.attach_shadow(host1, ShadowRootInit::open()).unwrap();
        let sr1_child = doc.create_element(Namespace::Html, atom::SPAN);
        doc.append_child(sr1, sr1_child);

        let sr2 = doc.attach_shadow(host2, ShadowRootInit::open()).unwrap();
        let sr2_child = doc.create_element(Namespace::Html, atom::P);
        doc.append_child(sr2, sr2_child);

        // Single-node destroy_node(host1) disconnects sr1 & sr1_child and unlinks host1 <-> sr1.
        doc.destroy_node(host1);
        assert!(!doc.is_connected(sr1));
        assert!(!doc.is_connected(sr1_child));
        assert!(!doc.is_shadow_root(sr1));
        assert_eq!(doc.shadow_host(sr1), None);

        // Single-node destroy_node(sr2) disconnects sr2_child and unlinks host2 so host2 can reattach.
        doc.destroy_node(sr2);
        assert!(!doc.is_connected(sr2_child));
        assert_eq!(doc.shadow_root(host2), None);
        let sr2_new = doc.attach_shadow(host2, ShadowRootInit::closed()).unwrap();
        assert!(doc.is_connected(sr2_new));

        // Foreign NodeIds never panic on any shadow API.
        let mut big = Document::new();
        let mut foreign = big.root();
        for _ in 0..50 {
            foreign = big.create_element(Namespace::Html, atom::DIV);
        }
        assert_eq!(
            doc.attach_shadow(foreign, ShadowRootInit::open()),
            Err(ShadowError::NotElement)
        );
        assert_eq!(doc.shadow_root(foreign), None);
        assert_eq!(doc.open_shadow_root(foreign), None);
        assert_eq!(doc.shadow_host(foreign), None);
        assert!(!doc.is_shadow_root(foreign));
        assert_eq!(doc.root_node(foreign), foreign);
        assert_eq!(doc.composed_root(foreign), foreign);
        assert!(!doc.is_in_shadow_tree(foreign));
        assert_eq!(doc.shadow_root_element_by_id(foreign, "x"), None);
        assert_eq!(doc.retarget(foreign, doc.root()), foreign);
        assert_eq!(doc.find_slot(foreign, false), None);
        assert!(doc.assigned_nodes(foreign, true).is_empty());
        assert!(doc.assigned_elements(foreign, true).is_empty());
        assert!(doc.flat_tree_children(foreign).is_empty());
        assert_eq!(doc.flat_tree_parent(foreign), None);
    }
}

