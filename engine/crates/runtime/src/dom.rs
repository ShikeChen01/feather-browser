//! `Node`, `Document`, `Element`, `CharacterData` and their friends (DOM
//! 4), over `feather-dom`, with every tree change made through
//! `feather-webcore`'s recording wrappers so that mutation observers, live
//! ranges and node iterators see it.

use feather_dom::{
    Document, Namespace, NodeId, NodeKind, ShadowError, ShadowRootInit, ShadowRootMode,
    SlotAssignmentMode, atom,
};
use feather_html::ParseOptions;
use feather_js::{Args, Cx, JsResult, NativeSpec, Thrown, Value};
use feather_webcore::{CharacterDataError, MutationObservers, SerializeOptions, TreeHooks};

use crate::binding::{op, 
    Attr, Iface, Interface, host, host_opt, node_of, proto_for_new, ro, rw, this_element,
    this_node, wrap, wrap_opt,
};
use crate::collections::{self, Collection, CollectionKind};
use crate::host::HostState;
use crate::util::{
    HTML_NS, MATHML_NS, SVG_NS, XMLNS_NS, XML_NS, arg_string, descendant_text, dom_error,
    is_inclusive_ancestor, next_in_tree, nullable_string, string_or_null, tree_error,
    utf16_len,
};

// ----- tree changes -----

/// Runs a tree change with the live ranges and node iterators as hooks,
/// then queues the mutation observer microtask if records were made.
pub(crate) fn mutate<R>(
    cx: &mut Cx<'_>,
    f: impl FnOnce(&mut MutationObservers, &mut Document, &mut dyn TreeHooks) -> R,
) -> Option<R> {
    let result = {
        let h = host_opt(cx)?;
        let mut hooks = (&mut h.ranges, &mut h.iterators);
        let r = f(&mut h.observers, &mut h.doc, &mut hooks);
        crate::frames::after_mutation(h);
        crate::media::after_mutation(h);
        r
    };
    crate::misc::schedule_mutation_observers(cx);
    Some(result)
}

/// Nodes a pre-insert of `node` adds: its children for a fragment.
fn inserted_nodes(doc: &Document, node: NodeId) -> Vec<NodeId> {
    if doc.kind(node) == NodeKind::DocumentFragment {
        doc.children(node).collect()
    } else {
        vec![node]
    }
}

// ----- slotchange tracking & attribute hooks -----

/// Pre-mutation snapshot of all `<slot>` elements and their assigned nodes
/// inside one shadow root.
pub(crate) struct SlotSnapshot {
    pub shadow_root: NodeId,
    pub slots: Vec<(NodeId, Vec<NodeId>)>,
}

fn collect_slots_in_shadow_root(doc: &Document, sr: NodeId) -> Vec<NodeId> {
    let mut out = Vec::new();
    let mut at = doc.first_child(sr);
    let limit = doc.node_count().saturating_add(1);
    let mut steps = 0usize;
    while let Some(n) = at {
        steps += 1;
        if steps > limit {
            break;
        }
        if doc.is_slot(n) {
            out.push(n);
        }
        at = next_in_tree(doc, sr, n);
    }
    out
}

pub(crate) fn snapshot_slots_for_shadow_root(doc: &Document, sr: NodeId) -> SlotSnapshot {
    let slots = collect_slots_in_shadow_root(doc, sr)
        .into_iter()
        .map(|s| (s, doc.assigned_nodes(s, false)))
        .collect();
    SlotSnapshot {
        shadow_root: sr,
        slots,
    }
}

fn push_unique_sr(doc: &Document, srs: &mut Vec<NodeId>, sr: NodeId) {
    if doc.is_shadow_root(sr) && !srs.contains(&sr) {
        srs.push(sr);
    }
}

fn snapshot_slots_for_tree_op(
    doc: &Document,
    parent: NodeId,
    extra_parents: &[NodeId],
) -> Vec<SlotSnapshot> {
    let mut srs = Vec::new();
    if let Some(sr) = doc.shadow_root(parent) {
        push_unique_sr(doc, &mut srs, sr);
    }
    let parent_root = doc.root_node(parent);
    if doc.is_shadow_root(parent_root) {
        push_unique_sr(doc, &mut srs, parent_root);
    }
    for &p in extra_parents {
        if let Some(sr) = doc.shadow_root(p) {
            push_unique_sr(doc, &mut srs, sr);
        }
        let r = doc.root_node(p);
        if doc.is_shadow_root(r) {
            push_unique_sr(doc, &mut srs, r);
        }
    }
    srs.into_iter()
        .map(|sr| snapshot_slots_for_shadow_root(doc, sr))
        .collect()
}

pub(crate) fn snapshot_slots_for_attr_change(
    doc: &Document,
    element: NodeId,
    attr_name: &str,
) -> Vec<SlotSnapshot> {
    let mut srs = Vec::new();
    if attr_name == "slot"
        && let Some(parent) = doc.parent(element)
        && let Some(sr) = doc.shadow_root(parent)
    {
        push_unique_sr(doc, &mut srs, sr);
    }
    if attr_name == "name" && doc.is_slot(element) {
        let r = doc.root_node(element);
        if doc.is_shadow_root(r) {
            push_unique_sr(doc, &mut srs, r);
        }
    }
    srs.into_iter()
        .map(|sr| snapshot_slots_for_shadow_root(doc, sr))
        .collect()
}

pub(crate) fn queue_slotchange(cx: &mut Cx<'_>, slot: NodeId) {
    let (schedule, helper) = {
        let Some(h) = host_opt(cx) else {
            return;
        };
        if !h.pending_slotchange.contains(&slot) {
            h.pending_slotchange.push(slot);
        }
        if h.slotchange_queued {
            (false, Value::UNDEFINED)
        } else {
            h.slotchange_queued = true;
            (true, h.realm.slotchange_helper)
        }
    };
    if schedule && cx.is_callable(helper) {
        let _ = cx.enqueue_microtask(helper, &[]);
    }
}

pub(crate) fn finish_slot_snapshots(cx: &mut Cx<'_>, snaps: Vec<SlotSnapshot>) {
    if snaps.is_empty() {
        return;
    }
    let changed: Vec<NodeId> = {
        let Some(h) = host_opt(cx) else {
            return;
        };
        let mut out = Vec::new();
        for snap in snaps {
            let mut seen = Vec::new();
            for (slot, before) in snap.slots {
                seen.push(slot);
                let after = if h.doc.root_node(slot) == snap.shadow_root {
                    h.doc.assigned_nodes(slot, false)
                } else {
                    Vec::new()
                };
                if after != before && !out.contains(&slot) {
                    out.push(slot);
                }
            }
            for slot in collect_slots_in_shadow_root(&h.doc, snap.shadow_root) {
                if !seen.contains(&slot)
                    && !h.doc.assigned_nodes(slot, false).is_empty()
                    && !out.contains(&slot)
                {
                    out.push(slot);
                }
            }
        }
        out
    };
    for slot in changed {
        queue_slotchange(cx, slot);
    }
}

static NOTIFY_SLOTCHANGE: NativeSpec = NativeSpec::function("notifySlotChange", 0, notify_slotchange);

pub(crate) fn make_slotchange_helper(cx: &mut Cx<'_>) -> Value {
    Value::object(cx.native_function_with(&NOTIFY_SLOTCHANGE, "notifySlotChange", &[]))
}

fn notify_slotchange(cx: &mut Cx<'_>, _this: Value, _args: Args) -> JsResult<Value> {
    let slots = {
        let Some(h) = host_opt(cx) else {
            return Ok(Value::UNDEFINED);
        };
        h.slotchange_queued = false;
        std::mem::take(&mut h.pending_slotchange)
    };
    for slot in slots {
        crate::event::fire(cx, crate::event::TargetKey::Node(slot), "slotchange", true, false)?;
    }
    Ok(Value::UNDEFINED)
}

/// Runs post-mutation reactions after a null-namespace attribute changes on `element`.
pub(crate) fn after_attribute_change(
    cx: &mut Cx<'_>,
    element: NodeId,
    attr_name: &str,
    old_value: Option<&str>,
    new_value: Option<&str>,
    slot_snap: Vec<SlotSnapshot>,
) -> JsResult<()> {
    crate::misc::schedule_mutation_observers(cx);
    finish_slot_snapshots(cx, slot_snap);
    crate::script::attribute_changed(cx, element, attr_name)?;
    crate::custom_elements::notify_attribute_changed(cx, element, attr_name, old_value, new_value)?;
    Ok(())
}

/// Pre-insert `node` into `parent` before `child`, then the insertion
/// steps (scripts that became connected run, custom elements upgrade /
/// receive lifecycle callbacks, and affected slots signal `slotchange`).
pub(crate) fn insert(
    cx: &mut Cx<'_>,
    parent: NodeId,
    node: NodeId,
    child: Option<NodeId>,
) -> JsResult<()> {
    let (nodes, was_connected, slot_snap) = match host_opt(cx) {
        Some(h) => {
            let nodes = inserted_nodes(&h.doc, node);
            let mut old_parents = Vec::new();
            let mut was_connected = Vec::new();
            for &n in &nodes {
                if let Some(p) = h.doc.parent(n) {
                    old_parents.push(p);
                }
                if h.in_a_document(n) {
                    was_connected.push(n);
                }
            }
            let snap = snapshot_slots_for_tree_op(&h.doc, parent, &old_parents);
            (nodes, was_connected, snap)
        }
        None => (Vec::new(), Vec::new(), Vec::new()),
    };
    let result = mutate(cx, |obs, doc, hooks| {
        obs.insert_before_hooked(doc, parent, node, child, hooks)
    });
    match result {
        Some(Ok(())) => {
            finish_slot_snapshots(cx, slot_snap);
            if !was_connected.is_empty() {
                crate::custom_elements::notify_disconnected(cx, &was_connected)?;
            }
            let now_connected: Vec<NodeId> = host_opt(cx).map_or_else(Vec::new, |h| {
                nodes
                    .iter()
                    .copied()
                    .filter(|&n| h.in_a_document(n))
                    .collect()
            });
            if !now_connected.is_empty() {
                crate::custom_elements::notify_connected(cx, &now_connected)?;
            }
            crate::script::after_insert(cx, &nodes)?;
            Ok(())
        }
        Some(Err(e)) => Err(tree_error(cx, e)),
        None => Ok(()),
    }
}

pub(crate) fn remove(cx: &mut Cx<'_>, parent: NodeId, child: NodeId) -> JsResult<()> {
    let (was_connected, slot_snap) = match host_opt(cx) {
        Some(h) => {
            let connected = h.in_a_document(child);
            let snap = snapshot_slots_for_tree_op(&h.doc, parent, &[]);
            (connected, snap)
        }
        None => (false, Vec::new()),
    };
    match mutate(cx, |obs, doc, hooks| obs.remove_child_hooked(doc, parent, child, hooks)) {
        Some(Err(e)) => Err(tree_error(cx, e)),
        Some(Ok(())) => {
            finish_slot_snapshots(cx, slot_snap);
            if was_connected {
                crate::custom_elements::notify_disconnected(cx, &[child])?;
            }
            Ok(())
        }
        None => Ok(()),
    }
}

/// Replaces all children of `parent` with `node` (or nothing).
pub(crate) fn replace_all(cx: &mut Cx<'_>, parent: NodeId, node: Option<NodeId>) -> JsResult<()> {
    let (nodes, removed_connected, moved_connected, slot_snap) = match host_opt(cx) {
        Some(h) => {
            let nodes = match node {
                Some(n) => inserted_nodes(&h.doc, n),
                None => Vec::new(),
            };
            let mut old_parents = Vec::new();
            let mut moved_connected = Vec::new();
            for &n in &nodes {
                if let Some(p) = h.doc.parent(n) {
                    old_parents.push(p);
                }
                if h.in_a_document(n) {
                    moved_connected.push(n);
                }
            }
            let removed_connected: Vec<NodeId> = if h.in_a_document(parent) {
                h.doc.children(parent).collect()
            } else {
                Vec::new()
            };
            let snap = snapshot_slots_for_tree_op(&h.doc, parent, &old_parents);
            (nodes, removed_connected, moved_connected, snap)
        }
        None => (Vec::new(), Vec::new(), Vec::new(), Vec::new()),
    };
    match mutate(cx, |obs, doc, hooks| obs.replace_all_hooked(doc, parent, node, hooks)) {
        Some(Ok(())) => {
            finish_slot_snapshots(cx, slot_snap);
            if !removed_connected.is_empty() {
                crate::custom_elements::notify_disconnected(cx, &removed_connected)?;
            }
            if !moved_connected.is_empty() {
                let extra: Vec<NodeId> = moved_connected
                    .into_iter()
                    .filter(|n| !removed_connected.contains(n))
                    .collect();
                if !extra.is_empty() {
                    crate::custom_elements::notify_disconnected(cx, &extra)?;
                }
            }
            let now_connected: Vec<NodeId> = host_opt(cx).map_or_else(Vec::new, |h| {
                nodes
                    .iter()
                    .copied()
                    .filter(|&n| h.in_a_document(n))
                    .collect()
            });
            if !now_connected.is_empty() {
                crate::custom_elements::notify_connected(cx, &now_connected)?;
            }
            crate::script::after_insert(cx, &nodes)?;
            Ok(())
        }
        Some(Err(e)) => Err(tree_error(cx, e)),
        None => Ok(()),
    }
}

fn char_error(cx: &mut Cx<'_>, e: CharacterDataError) -> Thrown {
    match e {
        CharacterDataError::IndexSize => dom_error(cx, "IndexSizeError", "The offset is out of range."),
        CharacterDataError::OutOfMemory => cx.range_error("out of memory"),
        _ => dom_error(cx, "HierarchyRequestError", "Not character data."),
    }
}

/// Sets the data of a text, comment or processing-instruction node.
pub(crate) fn set_data(cx: &mut Cx<'_>, node: NodeId, data: &str) -> JsResult<()> {
    let length = {
        let h = host!(cx);
        character_data(&h.doc, node).map_or(0, utf16_len)
    };
    match mutate(cx, |obs, doc, hooks| {
        obs.replace_data_hooked(doc, node, 0, length as u32, data, hooks)
    }) {
        Some(Err(e)) => Err(char_error(cx, e)),
        _ => Ok(()),
    }
}

pub(crate) fn character_data(doc: &Document, node: NodeId) -> Option<&str> {
    match doc.kind(node) {
        NodeKind::Text => doc.text(node),
        NodeKind::Comment => doc.comment(node),
        NodeKind::ProcessingInstruction => doc.processing_instruction(node).map(|p| &*p.data),
        _ => None,
    }
}

pub(crate) fn body_element(doc: &Document) -> Option<NodeId> {
    let html = document_element(doc)?;
    doc.children(html)
        .find(|&c| doc.is_html_element(c, atom::BODY) || doc.is_html_element(c, atom::FRAMESET))
}

pub(crate) fn document_element(doc: &Document) -> Option<NodeId> {
    doc.children(doc.root())
        .find(|&c| doc.kind(c) == NodeKind::Element)
}

/// The document element of document node `d`.
pub(crate) fn document_element_of(doc: &Document, d: NodeId) -> Option<NodeId> {
    doc.children(d).find(|&c| doc.kind(c) == NodeKind::Element)
}

/// The body of document node `d`.
pub(crate) fn body_element_of(doc: &Document, d: NodeId) -> Option<NodeId> {
    let html = document_element_of(doc, d)?;
    if !doc.is_html_element(html, atom::HTML) {
        return None;
    }
    doc.children(html)
        .find(|&c| doc.is_html_element(c, atom::BODY) || doc.is_html_element(c, atom::FRAMESET))
}

pub(crate) fn head_element_of(doc: &Document, d: NodeId) -> Option<NodeId> {
    let html = document_element_of(doc, d)?;
    if !doc.is_html_element(html, atom::HTML) {
        return None;
    }
    doc.children(html).find(|&c| doc.is_html_element(c, atom::HEAD))
}

/// The node an argument is, or a TypeError naming the method.
pub(crate) fn arg_node(cx: &mut Cx<'_>, args: &Args, i: usize, what: &str) -> JsResult<NodeId> {
    let value = args.get(cx, i);
    match node_of(cx, value) {
        Some(n) => Ok(n),
        None => Err(cx.type_error(&format!(
            "Failed to execute '{what}': parameter {} is not of type 'Node'.",
            i + 1
        ))),
    }
}

fn arg_node_opt(cx: &mut Cx<'_>, args: &Args, i: usize, what: &str) -> JsResult<Option<NodeId>> {
    let value = args.get(cx, i);
    if value.is_nullish() {
        return Ok(None);
    }
    arg_node(cx, args, i, what).map(Some)
}

/// Whether the node lives in an HTML document's HTML namespace (for the
/// name lowercasing rules).
fn is_html_in_html(h: &HostState, node: NodeId) -> bool {
    h.in_html_document(node)
        && h.doc
            .element_name(node)
            .is_some_and(|n| n.ns == Namespace::Html && h.doc.known_namespace(node) == Some(Namespace::Html))
}

/// An element's qualified name as `tagName` gives it.
pub(crate) fn qualified_name(h: &HostState, element: NodeId) -> String {
    let doc = &h.doc;
    let Some(name) = doc.element_name(element) else {
        return String::new();
    };
    let local = doc.atom_str(name.local);
    let mut text = match doc.element_prefix(element) {
        Some(p) if !p.is_empty() => format!("{p}:{local}"),
        _ => local.to_string(),
    };
    if is_html_in_html(h, element) {
        text.make_ascii_uppercase();
    }
    text
}

// ----- Node -----

fn node_type(doc: &Document, node: NodeId) -> i32 {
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

fn n_node_type(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let node = this_node(cx, this)?;
    let h = host!(cx);
    Ok(Value::int(node_type(&h.doc, node)))
}

fn n_node_name(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let node = this_node(cx, this)?;
    let name = {
        let h = host!(cx);
        match h.doc.kind(node) {
            NodeKind::Element => qualified_name(h, node),
            NodeKind::Text => "#text".into(),
            NodeKind::Comment => "#comment".into(),
            NodeKind::Document => "#document".into(),
            NodeKind::DocumentFragment => "#document-fragment".into(),
            NodeKind::Doctype => h.doc.doctype(node).map_or(String::new(), |d| d.name.to_string()),
            NodeKind::ProcessingInstruction => h
                .doc
                .processing_instruction(node)
                .map_or(String::new(), |p| p.target.to_string()),
        }
    };
    Ok(cx.string(&name))
}

fn n_base_uri(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    this_node(cx, this)?;
    let url = {
        let h = host!(cx);
        crate::util::base_url(h).href().to_string()
    };
    Ok(cx.string(&url))
}

fn n_is_connected(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let node = this_node(cx, this)?;
    let h = host!(cx);
    Ok(Value::boolean(h.in_a_document(node)))
}

fn n_owner_document(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let node = this_node(cx, this)?;
    let root = {
        let h = host!(cx);
        if h.doc.kind(node) == NodeKind::Document {
            return Ok(Value::NULL);
        }
        h.node_document(node)
    };
    Ok(wrap(cx, root))
}

fn n_parent_node(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let node = this_node(cx, this)?;
    let parent = host!(cx).doc.parent(node);
    Ok(wrap_opt(cx, parent))
}

fn n_parent_element(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let node = this_node(cx, this)?;
    let parent = {
        let h = host!(cx);
        h.doc.parent(node).filter(|&p| h.doc.kind(p) == NodeKind::Element)
    };
    Ok(wrap_opt(cx, parent))
}

fn n_child_nodes(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let node = this_node(cx, this)?;
    collections::live(cx, CollectionKind::ChildNodes, node, 0, Iface::NodeList)
}

fn n_first_child(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let node = this_node(cx, this)?;
    let n = host!(cx).doc.first_child(node);
    Ok(wrap_opt(cx, n))
}

fn n_last_child(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let node = this_node(cx, this)?;
    let n = host!(cx).doc.last_child(node);
    Ok(wrap_opt(cx, n))
}

fn n_previous_sibling(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let node = this_node(cx, this)?;
    let n = host!(cx).doc.prev_sibling(node);
    Ok(wrap_opt(cx, n))
}

fn n_next_sibling(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let node = this_node(cx, this)?;
    let n = host!(cx).doc.next_sibling(node);
    Ok(wrap_opt(cx, n))
}

fn n_node_value(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let node = this_node(cx, this)?;
    let text = {
        let h = host!(cx);
        character_data(&h.doc, node).map(str::to_string)
    };
    Ok(string_or_null(cx, text.as_deref()))
}

fn n_set_node_value(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let node = this_node(cx, this)?;
    let value = nullable_string(cx, args.get(cx, 0), false)?.unwrap_or_default();
    let is_data = {
        let h = host!(cx);
        character_data(&h.doc, node).is_some()
    };
    if is_data {
        set_data(cx, node, &value)?;
    }
    Ok(Value::UNDEFINED)
}

fn n_text_content(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let node = this_node(cx, this)?;
    let text = {
        let h = host!(cx);
        match h.doc.kind(node) {
            NodeKind::Element | NodeKind::DocumentFragment => Some(descendant_text(&h.doc, node)),
            NodeKind::Text | NodeKind::Comment | NodeKind::ProcessingInstruction => {
                character_data(&h.doc, node).map(str::to_string)
            }
            _ => None,
        }
    };
    Ok(string_or_null(cx, text.as_deref()))
}

/// "String replace all" for `textContent` and friends.
pub(crate) fn string_replace_all(cx: &mut Cx<'_>, node: NodeId, text: &str) -> JsResult<()> {
    let child = if text.is_empty() {
        None
    } else {
        let h = host!(cx);
        Some(h.doc.create_text(text))
    };
    replace_all(cx, node, child)
}

fn n_set_text_content(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let node = this_node(cx, this)?;
    let value = nullable_string(cx, args.get(cx, 0), false)?.unwrap_or_default();
    let kind = host!(cx).doc.kind(node);
    match kind {
        NodeKind::Element | NodeKind::DocumentFragment => string_replace_all(cx, node, &value)?,
        NodeKind::Text | NodeKind::Comment | NodeKind::ProcessingInstruction => {
            set_data(cx, node, &value)?
        }
        _ => {}
    }
    Ok(Value::UNDEFINED)
}

fn n_get_root_node(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let node = this_node(cx, this)?;
    let composed = match args.get(cx, 0).as_object() {
        Some(o) => {
            let v = cx.get_named(o, "composed")?;
            cx.to_boolean(v)
        }
        None => false,
    };
    let root = {
        let doc = &host!(cx).doc;
        if composed {
            doc.composed_root(node)
        } else {
            doc.root_node(node)
        }
    };
    Ok(wrap(cx, root))
}

fn n_has_child_nodes(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let node = this_node(cx, this)?;
    Ok(Value::boolean(host!(cx).doc.first_child(node).is_some()))
}

fn n_normalize(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let node = this_node(cx, this)?;
    // Each exclusive text node descendant: drop it if empty, else merge
    // the contiguous text nodes after it into it.
    let texts: Vec<NodeId> = {
        let h = host!(cx);
        let mut out = Vec::new();
        let mut at = h.doc.first_child(node);
        while let Some(n) = at {
            if h.doc.kind(n) == NodeKind::Text {
                out.push(n);
            }
            at = next_in_tree(&h.doc, node, n);
        }
        out
    };
    for text in texts {
        let (parent, length, merged, following) = {
            let h = host!(cx);
            let Some(parent) = h.doc.parent(text) else {
                continue;
            };
            let data = h.doc.text(text).unwrap_or("");
            let length = utf16_len(data);
            let mut merged = String::new();
            let mut following = Vec::new();
            let mut next = h.doc.next_sibling(text);
            while let Some(n) = next {
                if h.doc.kind(n) != NodeKind::Text {
                    break;
                }
                merged.push_str(h.doc.text(n).unwrap_or(""));
                following.push(n);
                next = h.doc.next_sibling(n);
            }
            (parent, length, merged, following)
        };
        if length == 0 && following.is_empty() {
            remove(cx, parent, text)?;
            continue;
        }
        if length == 0 && merged.is_empty() {
            remove(cx, parent, text)?;
            for n in following {
                remove(cx, parent, n)?;
            }
            continue;
        }
        if !merged.is_empty() {
            let r = mutate(cx, |obs, doc, hooks| {
                obs.replace_data_hooked(doc, text, length as u32, 0, &merged, hooks)
            });
            if let Some(Err(e)) = r {
                return Err(char_error(cx, e));
            }
        }
        for n in following {
            remove(cx, parent, n)?;
        }
    }
    Ok(Value::UNDEFINED)
}

/// Clones `node` (deep or not) and returns the copy.
pub(crate) fn clone_node(h: &mut HostState, node: NodeId, deep: bool) -> Option<NodeId> {
    if h.doc.kind(node) == NodeKind::Document {
        return Some(clone_document(h, node, deep));
    }
    let doc = &mut h.doc;
    let copy = match doc.kind(node) {
        NodeKind::Document => return None,
        _ if deep => doc.clone_subtree(node)?,
        NodeKind::Element => doc.clone_element_shallow(node)?,
        NodeKind::Text => {
            let data = doc.text(node).unwrap_or("").to_string();
            doc.create_text(&data)
        }
        NodeKind::Comment => {
            let data = doc.comment(node).unwrap_or("").to_string();
            doc.create_comment(&data)
        }
        NodeKind::ProcessingInstruction => {
            let (t, d) = doc
                .processing_instruction(node)
                .map(|p| (p.target.to_string(), p.data.to_string()))
                .unwrap_or_default();
            doc.create_processing_instruction(&t, &d)
        }
        NodeKind::Doctype => {
            let (n, p, s) = doc
                .doctype(node)
                .map(|d| (d.name.to_string(), d.public_id.to_string(), d.system_id.to_string()))
                .unwrap_or_default();
            doc.create_doctype(&n, &p, &s)
        }
        NodeKind::DocumentFragment => doc.create_fragment(),
    };
    // A cloned script keeps its "already started" flag.
    if h.started.contains(&node) {
        h.started.insert(copy);
    }
    // DOM §4.5 "clone a node" step 5: clone clonable shadow roots.
    if h.doc.kind(node) == NodeKind::Element
        && h.doc.shadow_root(copy).is_none()
        && let Some(src_sr) = h.doc.shadow_root(node)
        && let Some(sr_data) = h.doc.shadow_root_data(src_sr)
        && sr_data.clonable
    {
        let init = ShadowRootInit {
            mode: sr_data.mode,
            delegates_focus: sr_data.delegates_focus,
            slot_assignment: sr_data.slot_assignment,
            clonable: sr_data.clonable,
            serializable: sr_data.serializable,
        };
        if let Ok(dst_sr) = h.doc.attach_shadow(copy, init) {
            let kids: Vec<NodeId> = h.doc.children(src_sr).collect();
            for k in kids {
                if let Some(c) = clone_node(h, k, true) {
                    h.doc.append_child(dst_sr, c);
                }
            }
        }
    }
    let owner = h.node_document(node);
    crate::docs::adopt(h, copy, owner);
    Some(copy)
}

/// A copy of document `node`, with copies of its children if `deep`.
fn clone_document(h: &mut HostState, node: NodeId, deep: bool) -> NodeId {
    let copy = crate::docs::clone_document_node(h, node);
    if deep {
        let kids: Vec<NodeId> = h.doc.children(node).collect();
        for k in kids {
            if let Some(c) = clone_node(h, k, true) {
                crate::docs::adopt(h, c, copy);
                h.doc.append_child(copy, c);
            }
        }
    }
    copy
}

fn n_clone_node(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let node = this_node(cx, this)?;
    let deep = cx.to_boolean(args.get(cx, 0));
    let copy = clone_node(host!(cx), node, deep);
    Ok(wrap_opt(cx, copy))
}

fn equal_nodes(h: &HostState, a: NodeId, b: NodeId) -> bool {
    let doc = &h.doc;
    // Compare the two trees in step with an explicit stack.
    let mut work = vec![(a, b)];
    while let Some((x, y)) = work.pop() {
        if doc.kind(x) != doc.kind(y) {
            return false;
        }
        match doc.kind(x) {
            NodeKind::Element => {
                if doc.element_name(x) != doc.element_name(y)
                    || doc.namespace_uri(x) != doc.namespace_uri(y)
                    || doc.element_prefix(x) != doc.element_prefix(y)
                {
                    return false;
                }
                let ax = doc.attributes(x);
                let ay = doc.attributes(y);
                if ax.len() != ay.len() {
                    return false;
                }
                for attr in ax {
                    let found = ay.iter().any(|other| {
                        other.name == attr.name
                            && doc.attr_namespace_uri(other) == doc.attr_namespace_uri(attr)
                            && doc.attr_value(other) == doc.attr_value(attr)
                    });
                    if !found {
                        return false;
                    }
                }
            }
            NodeKind::Doctype => {
                let (dx, dy) = (doc.doctype(x), doc.doctype(y));
                match (dx, dy) {
                    (Some(p), Some(q)) => {
                        if p.name != q.name || p.public_id != q.public_id || p.system_id != q.system_id {
                            return false;
                        }
                    }
                    _ => return false,
                }
            }
            NodeKind::ProcessingInstruction => {
                let (px, py) = (doc.processing_instruction(x), doc.processing_instruction(y));
                match (px, py) {
                    (Some(p), Some(q)) if p.target == q.target && p.data == q.data => {}
                    _ => return false,
                }
            }
            NodeKind::Text | NodeKind::Comment => {
                if character_data(doc, x) != character_data(doc, y) {
                    return false;
                }
            }
            _ => {}
        }
        let cx_: Vec<NodeId> = doc.children(x).collect();
        let cy: Vec<NodeId> = doc.children(y).collect();
        if cx_.len() != cy.len() {
            return false;
        }
        work.extend(cx_.into_iter().zip(cy));
    }
    true
}

fn n_is_equal_node(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let node = this_node(cx, this)?;
    let other = arg_node_opt(cx, &args, 0, "isEqualNode")?;
    let h = host!(cx);
    Ok(Value::boolean(other.is_some_and(|o| equal_nodes(h, node, o))))
}

fn n_is_same_node(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let node = this_node(cx, this)?;
    let other = arg_node_opt(cx, &args, 0, "isSameNode")?;
    Ok(Value::boolean(other == Some(node)))
}

fn n_contains(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let node = this_node(cx, this)?;
    let other = arg_node_opt(cx, &args, 0, "contains")?;
    let h = host!(cx);
    Ok(Value::boolean(
        other.is_some_and(|o| is_inclusive_ancestor(&h.doc, node, o)),
    ))
}

fn ancestors(doc: &Document, node: NodeId) -> Vec<NodeId> {
    let mut out = vec![node];
    let mut at = node;
    let limit = doc.node_count() + 1;
    while let Some(p) = doc.parent(at) {
        out.push(p);
        at = p;
        if out.len() > limit {
            break;
        }
    }
    out
}

fn n_compare_document_position(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let node = this_node(cx, this)?;
    let other = arg_node(cx, &args, 0, "compareDocumentPosition")?;
    if node == other {
        return Ok(Value::int(0));
    }
    let h = host!(cx);
    let doc = &h.doc;
    let a = ancestors(doc, other);
    let b = ancestors(doc, node);
    if a.last() != b.last() {
        // Disconnected: implementation-specific but consistent.
        let order = if other.get() < node.get() { 2 } else { 4 };
        return Ok(Value::int(1 | 32 | order));
    }
    // `other` contains `node`: 8 | 2 (preceding); contained by: 16 | 4.
    if b.contains(&other) {
        return Ok(Value::int(8 | 2));
    }
    if a.contains(&node) {
        return Ok(Value::int(16 | 4));
    }
    // Find the children of the common ancestor on each side.
    let mut i = a.len();
    let mut j = b.len();
    while i > 0 && j > 0 && a[i - 1] == b[j - 1] {
        i -= 1;
        j -= 1;
    }
    let (ca, cb) = (a[i - 1], b[j - 1]);
    let mut at = doc.next_sibling(cb);
    while let Some(n) = at {
        if n == ca {
            return Ok(Value::int(4));
        }
        at = doc.next_sibling(n);
    }
    Ok(Value::int(2))
}

/// The namespace of a prefix (DOM "locate a namespace").
fn locate_namespace(h: &HostState, node: NodeId, prefix: Option<&str>) -> Option<String> {
    let doc = &h.doc;
    let mut at = match doc.kind(node) {
        NodeKind::Element => Some(node),
        NodeKind::Document => document_element(doc),
        NodeKind::Doctype | NodeKind::DocumentFragment => None,
        _ => doc.parent(node).filter(|&p| doc.kind(p) == NodeKind::Element),
    };
    while let Some(el) = at {
        let ns = doc.namespace_uri(el).map(str::to_string);
        let el_prefix = doc.element_prefix(el).filter(|p| !p.is_empty());
        if ns.is_some() && el_prefix == prefix {
            return ns;
        }
        for attr in doc.attributes(el) {
            if doc.attr_namespace_uri(attr) == Some(XMLNS_NS) {
                let name = doc.atom_str(attr.name);
                let attr_prefix = doc.attr_prefix(attr).filter(|p| !p.is_empty());
                let matches = match prefix {
                    Some(p) => attr_prefix == Some("xmlns") && name == p,
                    None => attr_prefix.is_none() && name == "xmlns",
                };
                if matches {
                    let v = doc.attr_value(attr);
                    return if v.is_empty() { None } else { Some(v.to_string()) };
                }
            }
        }
        at = doc.parent(el).filter(|&p| doc.kind(p) == NodeKind::Element);
    }
    match prefix {
        Some("xml") => Some(XML_NS.into()),
        Some("xmlns") => Some(XMLNS_NS.into()),
        _ => None,
    }
}

fn n_lookup_namespace_uri(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let node = this_node(cx, this)?;
    let prefix = nullable_string(cx, args.get(cx, 0), true)?.filter(|p| !p.is_empty());
    let ns = locate_namespace(host!(cx), node, prefix.as_deref());
    Ok(string_or_null(cx, ns.as_deref()))
}

fn n_lookup_prefix(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let node = this_node(cx, this)?;
    let ns = nullable_string(cx, args.get(cx, 0), true)?.filter(|p| !p.is_empty());
    let Some(ns) = ns else {
        return Ok(Value::NULL);
    };
    let found = {
        let h = host!(cx);
        let doc = &h.doc;
        let mut at = match doc.kind(node) {
            NodeKind::Element => Some(node),
            NodeKind::Document => document_element(doc),
            NodeKind::Doctype | NodeKind::DocumentFragment => None,
            _ => doc.parent(node).filter(|&p| doc.kind(p) == NodeKind::Element),
        };
        let mut found = None;
        while let Some(el) = at {
            if doc.namespace_uri(el) == Some(ns.as_str())
                && let Some(p) = doc.element_prefix(el).filter(|p| !p.is_empty())
            {
                found = Some(p.to_string());
                break;
            }
            if let Some(attr) = doc.attributes(el).iter().find(|a| {
                doc.attr_prefix(a) == Some("xmlns") && doc.attr_value(a) == ns
            }) {
                found = Some(doc.atom_str(attr.name).to_string());
                break;
            }
            at = doc.parent(el).filter(|&p| doc.kind(p) == NodeKind::Element);
        }
        found
    };
    Ok(string_or_null(cx, found.as_deref()))
}

fn n_is_default_namespace(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let node = this_node(cx, this)?;
    let ns = nullable_string(cx, args.get(cx, 0), true)?.filter(|p| !p.is_empty());
    let default = locate_namespace(host!(cx), node, None);
    Ok(Value::boolean(default == ns))
}

fn n_insert_before(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let parent = this_node(cx, this)?;
    let node = arg_node(cx, &args, 0, "insertBefore")?;
    if args.len() < 2 {
        return Err(cx.type_error("Failed to execute 'insertBefore': 2 arguments required."));
    }
    let child = arg_node_opt(cx, &args, 1, "insertBefore")?;
    let value = args.get(cx, 0);
    insert(cx, parent, node, child)?;
    Ok(value)
}

fn n_append_child(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let parent = this_node(cx, this)?;
    let node = arg_node(cx, &args, 0, "appendChild")?;
    let value = args.get(cx, 0);
    insert(cx, parent, node, None)?;
    Ok(value)
}

fn replace_child_and_notify(
    cx: &mut Cx<'_>,
    parent: NodeId,
    node: NodeId,
    child: NodeId,
) -> JsResult<()> {
    let (nodes, child_connected, moved_connected, slot_snap) = match host_opt(cx) {
        Some(h) => {
            let nodes = inserted_nodes(&h.doc, node);
            let mut old_parents = Vec::new();
            let mut moved_connected = Vec::new();
            for &n in &nodes {
                if let Some(p) = h.doc.parent(n) {
                    old_parents.push(p);
                }
                if h.in_a_document(n) {
                    moved_connected.push(n);
                }
            }
            let child_connected = h.in_a_document(child);
            let snap = snapshot_slots_for_tree_op(&h.doc, parent, &old_parents);
            (nodes, child_connected, moved_connected, snap)
        }
        None => (Vec::new(), false, Vec::new(), Vec::new()),
    };
    match mutate(cx, |obs, doc, hooks| {
        obs.replace_child_hooked(doc, parent, node, child, hooks)
    }) {
        Some(Err(e)) => Err(tree_error(cx, e)),
        Some(Ok(())) => {
            finish_slot_snapshots(cx, slot_snap);
            if child_connected {
                crate::custom_elements::notify_disconnected(cx, &[child])?;
            }
            if !moved_connected.is_empty() {
                let extra: Vec<NodeId> = moved_connected
                    .into_iter()
                    .filter(|&n| n != child)
                    .collect();
                if !extra.is_empty() {
                    crate::custom_elements::notify_disconnected(cx, &extra)?;
                }
            }
            let now_connected: Vec<NodeId> = host_opt(cx).map_or_else(Vec::new, |h| {
                nodes
                    .iter()
                    .copied()
                    .filter(|&n| h.in_a_document(n))
                    .collect()
            });
            if !now_connected.is_empty() {
                crate::custom_elements::notify_connected(cx, &now_connected)?;
            }
            crate::script::after_insert(cx, &nodes)?;
            Ok(())
        }
        None => Ok(()),
    }
}

fn n_replace_child(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let parent = this_node(cx, this)?;
    let node = arg_node(cx, &args, 0, "replaceChild")?;
    let child = arg_node(cx, &args, 1, "replaceChild")?;
    replace_child_and_notify(cx, parent, node, child)?;
    Ok(args.get(cx, 1))
}

fn n_remove_child(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let parent = this_node(cx, this)?;
    let child = arg_node(cx, &args, 0, "removeChild")?;
    remove(cx, parent, child)?;
    Ok(args.get(cx, 0))
}

const NODE_CONSTS: &[(&str, f64)] = &[
    ("ELEMENT_NODE", 1.0),
    ("ATTRIBUTE_NODE", 2.0),
    ("TEXT_NODE", 3.0),
    ("CDATA_SECTION_NODE", 4.0),
    ("ENTITY_REFERENCE_NODE", 5.0),
    ("ENTITY_NODE", 6.0),
    ("PROCESSING_INSTRUCTION_NODE", 7.0),
    ("COMMENT_NODE", 8.0),
    ("DOCUMENT_NODE", 9.0),
    ("DOCUMENT_TYPE_NODE", 10.0),
    ("DOCUMENT_FRAGMENT_NODE", 11.0),
    ("NOTATION_NODE", 12.0),
    ("DOCUMENT_POSITION_DISCONNECTED", 1.0),
    ("DOCUMENT_POSITION_PRECEDING", 2.0),
    ("DOCUMENT_POSITION_FOLLOWING", 4.0),
    ("DOCUMENT_POSITION_CONTAINS", 8.0),
    ("DOCUMENT_POSITION_CONTAINED_BY", 16.0),
    ("DOCUMENT_POSITION_IMPLEMENTATION_SPECIFIC", 32.0),
];

pub(crate) static NODE: Interface = Interface {
    attrs: &[
        ro("nodeType", n_node_type),
        ro("nodeName", n_node_name),
        ro("baseURI", n_base_uri),
        ro("isConnected", n_is_connected),
        ro("ownerDocument", n_owner_document),
        ro("parentNode", n_parent_node),
        ro("parentElement", n_parent_element),
        ro("childNodes", n_child_nodes),
        ro("firstChild", n_first_child),
        ro("lastChild", n_last_child),
        ro("previousSibling", n_previous_sibling),
        ro("nextSibling", n_next_sibling),
        rw("nodeValue", n_node_value, n_set_node_value),
        rw("textContent", n_text_content, n_set_text_content),
    ],
    methods: &[
        op!("getRootNode", 0, n_get_root_node),
        op!("hasChildNodes", 0, n_has_child_nodes),
        op!("normalize", 0, n_normalize),
        op!("cloneNode", 0, n_clone_node),
        op!("isEqualNode", 1, n_is_equal_node),
        op!("isSameNode", 1, n_is_same_node),
        op!("compareDocumentPosition", 1, n_compare_document_position),
        op!("contains", 1, n_contains),
        op!("lookupPrefix", 1, n_lookup_prefix),
        op!("lookupNamespaceURI", 1, n_lookup_namespace_uri),
        op!("isDefaultNamespace", 1, n_is_default_namespace),
        op!("insertBefore", 2, n_insert_before),
        op!("appendChild", 1, n_append_child),
        op!("replaceChild", 2, n_replace_child),
        op!("removeChild", 1, n_remove_child),
    ],
    consts: NODE_CONSTS,
    ..Interface::new("Node", Some(Iface::EventTarget))
};

// ----- ParentNode, ChildNode, NonElementParentNode -----

fn element_children(doc: &Document, node: NodeId) -> impl Iterator<Item = NodeId> + '_ {
    doc.children(node).filter(move |&c| doc.kind(c) == NodeKind::Element)
}

fn p_children(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let node = this_node(cx, this)?;
    collections::live(cx, CollectionKind::Children, node, 0, Iface::HTMLCollection)
}

fn p_first_element_child(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let node = this_node(cx, this)?;
    let n = element_children(&host!(cx).doc, node).next();
    Ok(wrap_opt(cx, n))
}

fn p_last_element_child(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let node = this_node(cx, this)?;
    let n = element_children(&host!(cx).doc, node).last();
    Ok(wrap_opt(cx, n))
}

fn p_child_element_count(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let node = this_node(cx, this)?;
    let n = element_children(&host!(cx).doc, node).count();
    Ok(Value::number(n as f64))
}

fn c_previous_element_sibling(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let node = this_node(cx, this)?;
    let n = {
        let doc = &host!(cx).doc;
        let mut at = doc.prev_sibling(node);
        while let Some(s) = at {
            if doc.kind(s) == NodeKind::Element {
                break;
            }
            at = doc.prev_sibling(s);
        }
        at
    };
    Ok(wrap_opt(cx, n))
}

fn c_next_element_sibling(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let node = this_node(cx, this)?;
    let n = {
        let doc = &host!(cx).doc;
        let mut at = doc.next_sibling(node);
        while let Some(s) = at {
            if doc.kind(s) == NodeKind::Element {
                break;
            }
            at = doc.next_sibling(s);
        }
        at
    };
    Ok(wrap_opt(cx, n))
}

/// "Convert nodes into a node": strings become text nodes; several nodes
/// go into a new fragment.
fn nodes_from_args(cx: &mut Cx<'_>, args: &Args) -> JsResult<Option<NodeId>> {
    let mut nodes = Vec::new();
    for i in 0..args.len() {
        let value = args.get(cx, i);
        match node_of(cx, value) {
            Some(n) => nodes.push(n),
            None => {
                let text = cx.to_rust_string(value)?;
                let h = host!(cx);
                nodes.push(h.doc.create_text(&text));
            }
        }
    }
    if nodes.is_empty() {
        return Ok(None);
    }
    if nodes.len() == 1 {
        return Ok(Some(nodes[0]));
    }
    let fragment = host!(cx).doc.create_fragment();
    for n in nodes {
        insert(cx, fragment, n, None)?;
    }
    Ok(Some(fragment))
}

fn p_append(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let parent = this_node(cx, this)?;
    if let Some(node) = nodes_from_args(cx, &args)? {
        insert(cx, parent, node, None)?;
    }
    Ok(Value::UNDEFINED)
}

fn p_prepend(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let parent = this_node(cx, this)?;
    if let Some(node) = nodes_from_args(cx, &args)? {
        let first = host!(cx).doc.first_child(parent);
        insert(cx, parent, node, first)?;
    }
    Ok(Value::UNDEFINED)
}

fn p_replace_children(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let parent = this_node(cx, this)?;
    let node = nodes_from_args(cx, &args)?;
    if let Some(n) = node {
        // Validity first, as "ensure pre-insert validity" with no child.
        let ok = host_opt(cx).map(|h| {
            feather_webcore::mutation::ensure_pre_insert_validity(&h.doc, parent, n, None)
        });
        if let Some(Err(e)) = ok {
            return Err(tree_error(cx, e));
        }
    }
    replace_all(cx, parent, node)?;
    Ok(Value::UNDEFINED)
}

fn viable_sibling(doc: &Document, start: Option<NodeId>, nodes: &[NodeId], forward: bool) -> Option<NodeId> {
    let mut at = start;
    while let Some(n) = at {
        if !nodes.contains(&n) {
            return Some(n);
        }
        at = if forward { doc.next_sibling(n) } else { doc.prev_sibling(n) };
    }
    None
}

fn arg_nodes(cx: &mut Cx<'_>, args: &Args) -> Vec<NodeId> {
    (0..args.len())
        .filter_map(|i| {
            let v = args.get(cx, i);
            node_of(cx, v)
        })
        .collect()
}

fn c_before(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let node = this_node(cx, this)?;
    let Some(parent) = host!(cx).doc.parent(node) else {
        return Ok(Value::UNDEFINED);
    };
    let listed = arg_nodes(cx, &args);
    let previous = {
        let doc = &host!(cx).doc;
        viable_sibling(doc, doc.prev_sibling(node), &listed, false)
    };
    if let Some(n) = nodes_from_args(cx, &args)? {
        let reference = {
            let doc = &host!(cx).doc;
            match previous {
                Some(p) => doc.next_sibling(p),
                None => doc.first_child(parent),
            }
        };
        insert(cx, parent, n, reference)?;
    }
    Ok(Value::UNDEFINED)
}

fn c_after(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let node = this_node(cx, this)?;
    let Some(parent) = host!(cx).doc.parent(node) else {
        return Ok(Value::UNDEFINED);
    };
    let listed = arg_nodes(cx, &args);
    let next = {
        let doc = &host!(cx).doc;
        viable_sibling(doc, doc.next_sibling(node), &listed, true)
    };
    if let Some(n) = nodes_from_args(cx, &args)? {
        insert(cx, parent, n, next)?;
    }
    Ok(Value::UNDEFINED)
}

fn c_replace_with(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let node = this_node(cx, this)?;
    let Some(parent) = host!(cx).doc.parent(node) else {
        return Ok(Value::UNDEFINED);
    };
    let listed = arg_nodes(cx, &args);
    let next = {
        let doc = &host!(cx).doc;
        viable_sibling(doc, doc.next_sibling(node), &listed, true)
    };
    let n = nodes_from_args(cx, &args)?;
    let still_child = host!(cx).doc.parent(node) == Some(parent);
    match n {
        Some(n) if still_child => {
            replace_child_and_notify(cx, parent, n, node)?;
        }
        Some(n) => insert(cx, parent, n, next)?,
        None => {
            if still_child {
                remove(cx, parent, node)?;
            }
        }
    }
    Ok(Value::UNDEFINED)
}

fn c_remove(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let node = this_node(cx, this)?;
    if let Some(parent) = host!(cx).doc.parent(node) {
        remove(cx, parent, node)?;
    }
    Ok(Value::UNDEFINED)
}

fn query_root(cx: &mut Cx<'_>, this: Value) -> JsResult<NodeId> {
    this_node(cx, this)
}

fn selector_error(cx: &mut Cx<'_>, selector: &str) -> Thrown {
    dom_error(
        cx,
        "SyntaxError",
        &format!("'{selector}' is not a valid selector."),
    )
}

fn p_query_selector(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let root = query_root(cx, this)?;
    let selector = arg_string(cx, &args, 0)?;
    let found = {
        let h = host!(cx);
        feather_style::query_selector(&h.doc, root, &selector)
    };
    match found {
        Ok(n) => Ok(wrap_opt(cx, n)),
        Err(_) => Err(selector_error(cx, &selector)),
    }
}

fn p_query_selector_all(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let root = query_root(cx, this)?;
    let selector = arg_string(cx, &args, 0)?;
    let found = {
        let h = host!(cx);
        feather_style::query_selector_all(&h.doc, root, &selector)
    };
    match found {
        Ok(nodes) => collections::new_static(cx, nodes, Iface::NodeList),
        Err(_) => Err(selector_error(cx, &selector)),
    }
}

fn e_matches(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let element = this_element(cx, this)?;
    let selector = arg_string(cx, &args, 0)?;
    let result = {
        let h = host!(cx);
        feather_style::matches(&h.doc, element, &selector)
    };
    match result {
        Ok(m) => Ok(Value::boolean(m)),
        Err(_) => Err(selector_error(cx, &selector)),
    }
}

fn e_closest(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let element = this_element(cx, this)?;
    let selector = arg_string(cx, &args, 0)?;
    let found = {
        let h = host!(cx);
        let mut at = Some(element);
        let mut found = None;
        let mut error = false;
        while let Some(n) = at {
            if h.doc.kind(n) != NodeKind::Element {
                break;
            }
            match feather_style::matches(&h.doc, n, &selector) {
                Ok(true) => {
                    found = Some(n);
                    break;
                }
                Ok(false) => {}
                Err(_) => {
                    error = true;
                    break;
                }
            }
            at = h.doc.parent(n);
        }
        if error { Err(()) } else { Ok(found) }
    };
    match found {
        Ok(n) => Ok(wrap_opt(cx, n)),
        Err(()) => Err(selector_error(cx, &selector)),
    }
}

fn get_elements_by_tag_name(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let root = this_node(cx, this)?;
    let name = arg_string(cx, &args, 0)?;
    let atom = host!(cx).doc.intern(&name);
    collections::live(cx, CollectionKind::TagName(name.clone()), root, atom_key(atom), Iface::HTMLCollection)
}

/// A cache key for a collection by element name: the atom's index, with
/// the top bit telling static atoms from interned ones.
fn atom_key(atom: feather_dom::Atom) -> u32 {
    atom.index() | if atom.is_static() { 0 } else { 0x8000_0000 }
}

fn get_elements_by_tag_name_ns(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let root = this_node(cx, this)?;
    let ns = nullable_string(cx, args.get(cx, 0), false)?.filter(|n| !n.is_empty());
    let local = arg_string(cx, &args, 1)?;
    let id = {
        let h = host!(cx);
        h.add_collection(Collection::new(
            CollectionKind::TagNameNs(ns, local),
            root,
        ))
    };
    collections::finish_new(cx, id, Iface::HTMLCollection)
}

fn get_elements_by_class_name(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let root = this_node(cx, this)?;
    let names = arg_string(cx, &args, 0)?;
    let id = {
        let h = host!(cx);
        h.add_collection(Collection::new(CollectionKind::ClassName(names), root))
    };
    collections::finish_new(cx, id, Iface::HTMLCollection)
}

fn get_element_by_id(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let root = this_node(cx, this)?;
    let id = arg_string(cx, &args, 0)?;
    let found = {
        let h = host!(cx);
        if root == h.doc.root() {
            h.doc.element_by_id(&id)
        } else {
            // A fragment or a detached tree: walk it.
            let mut at = h.doc.first_child(root);
            let mut found = None;
            let id_atom = atom::ID;
            while let Some(n) = at {
                if h.doc.kind(n) == NodeKind::Element && h.doc.attribute(n, id_atom) == Some(id.as_str()) {
                    found = Some(n);
                    break;
                }
                at = next_in_tree(&h.doc, root, n);
            }
            found
        }
    };
    Ok(wrap_opt(cx, found))
}

static PARENT_NODE_ATTRS: [Attr; 4] = [
    ro("children", p_children),
    ro("firstElementChild", p_first_element_child),
    ro("lastElementChild", p_last_element_child),
    ro("childElementCount", p_child_element_count),
];

// ----- Document -----

pub(crate) fn this_document(cx: &mut Cx<'_>, this: Value) -> JsResult<NodeId> {
    let node = this_node(cx, this)?;
    if host!(cx).doc.kind(node) == NodeKind::Document {
        Ok(node)
    } else {
        Err(cx.type_error("Illegal invocation"))
    }
}

fn d_implementation(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let doc = this_document(cx, this)?;
    crate::docs::implementation_of(cx, doc)
}

fn d_url(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let doc = this_document(cx, this)?;
    let url = host!(cx).document_url(doc).href().to_string();
    Ok(cx.string(&url))
}

fn d_compat_mode(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let doc = this_document(cx, this)?;
    let quirks = host!(cx).document_quirks(doc) == feather_dom::QuirksMode::Quirks;
    Ok(cx.string(if quirks { "BackCompat" } else { "CSS1Compat" }))
}

fn d_character_set(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let doc = this_document(cx, this)?;
    let name = {
        let h = host!(cx);
        if doc == h.doc.root() { h.character_set.clone() } else { "UTF-8".to_string() }
    };
    Ok(cx.string(&name))
}

fn d_content_type(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let doc = this_document(cx, this)?;
    let t = host!(cx).content_type(doc);
    Ok(cx.string(t))
}

/// Whether `doc` is the page's own document.
fn is_main(cx: &mut Cx<'_>, doc: NodeId) -> bool {
    host_opt(cx).is_some_and(|h| doc == h.doc.root())
}

fn d_doctype(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let doc_node = this_document(cx, this)?;
    let n = {
        let doc = &host!(cx).doc;
        doc.children(doc_node).find(|&c| doc.kind(c) == NodeKind::Doctype)
    };
    Ok(wrap_opt(cx, n))
}

fn d_document_element(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let d = this_document(cx, this)?;
    let n = document_element_of(&host!(cx).doc, d);
    Ok(wrap_opt(cx, n))
}

fn d_head(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let d = this_document(cx, this)?;
    let n = head_element_of(&host!(cx).doc, d);
    Ok(wrap_opt(cx, n))
}

fn d_body(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let d = this_document(cx, this)?;
    let n = body_element_of(&host!(cx).doc, d);
    Ok(wrap_opt(cx, n))
}

fn d_set_body(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let d = this_document(cx, this)?;
    let value = args.get(cx, 0);
    let node = node_of(cx, value);
    let ok = node.is_some_and(|n| {
        host_opt(cx).is_some_and(|h| {
            h.doc.is_html_element(n, atom::BODY) || h.doc.is_html_element(n, atom::FRAMESET)
        })
    });
    let Some(node) = node.filter(|_| ok) else {
        return Err(dom_error(cx, "HierarchyRequestError", "The new body must be a body or frameset element."));
    };
    let (old, html) = {
        let doc = &host!(cx).doc;
        (body_element_of(doc, d), document_element_of(doc, d))
    };
    if old == Some(node) {
        return Ok(Value::UNDEFINED);
    }
    match (old, html) {
        (Some(old), _) => {
            let parent = host!(cx).doc.parent(old);
            if let Some(parent) = parent {
                let nodes = vec![node];
                match mutate(cx, |obs, doc, hooks| obs.replace_child_hooked(doc, parent, node, old, hooks)) {
                    Some(Err(e)) => return Err(tree_error(cx, e)),
                    Some(Ok(())) => crate::script::after_insert(cx, &nodes)?,
                    None => {}
                }
            }
        }
        (None, Some(html)) => insert(cx, html, node, None)?,
        (None, None) => {
            return Err(dom_error(cx, "HierarchyRequestError", "There is no document element."));
        }
    }
    Ok(Value::UNDEFINED)
}

fn title_element(doc: &Document, root: NodeId) -> Option<NodeId> {
    // In an SVG document, the first `title` child of the root element.
    if let Some(e) = document_element_of(doc, root)
        && doc.is_element(e, Namespace::Svg, atom::SVG)
    {
        return doc.children(e).find(|&c| doc.is_element(c, Namespace::Svg, atom::TITLE));
    }
    let mut at = doc.first_child(root);
    while let Some(n) = at {
        if doc.is_html_element(n, atom::TITLE) {
            return Some(n);
        }
        at = next_in_tree(doc, root, n);
    }
    None
}

fn d_title(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let d = this_document(cx, this)?;
    let text = {
        let doc = &host!(cx).doc;
        let raw = title_element(doc, d).map(|t| descendant_text(doc, t)).unwrap_or_default();
        raw.split(['\t', '\n', '\x0C', '\r', ' '])
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" ")
    };
    Ok(cx.string(&text))
}

fn d_set_title(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let d = this_document(cx, this)?;
    let value = arg_string(cx, &args, 0)?;
    let (title, head, svg_root) = {
        let doc = &host!(cx).doc;
        let root = document_element_of(doc, d).filter(|&e| doc.is_element(e, Namespace::Svg, atom::SVG));
        (title_element(doc, d), head_element_of(doc, d), root)
    };
    let title = match title {
        Some(t) => t,
        None => {
            if let Some(svg) = svg_root {
                let t = host!(cx).doc.create_element(Namespace::Svg, atom::TITLE);
                let first = host!(cx).doc.first_child(svg);
                insert(cx, svg, t, first)?;
                t
            } else {
                let Some(head) = head else {
                    return Ok(Value::UNDEFINED);
                };
                let t = host!(cx).doc.create_element(Namespace::Html, atom::TITLE);
                insert(cx, head, t, None)?;
                t
            }
        }
    };
    string_replace_all(cx, title, &value)?;
    Ok(Value::UNDEFINED)
}

fn d_ready_state(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let d = this_document(cx, this)?;
    if !is_main(cx, d) {
        return Ok(cx.string("complete"));
    }
    let s = match host!(cx).ready_state {
        crate::host::ReadyState::Loading => "loading",
        crate::host::ReadyState::Interactive => "interactive",
        crate::host::ReadyState::Complete => "complete",
    };
    Ok(cx.string(s))
}

fn d_current_script(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let d = this_document(cx, this)?;
    if !is_main(cx, d) {
        return Ok(Value::NULL);
    }
    let n = host!(cx).current_script;
    Ok(wrap_opt(cx, n))
}

fn d_default_view(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let d = this_document(cx, this)?;
    if !is_main(cx, d) {
        return Ok(Value::NULL);
    }
    Ok(host!(cx).realm.window)
}

fn d_location(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let d = this_document(cx, this)?;
    if !is_main(cx, d) {
        return Ok(Value::NULL);
    }
    Ok(host!(cx).realm.location)
}

fn d_set_location(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let d = this_document(cx, this)?;
    let value = arg_string(cx, &args, 0)?;
    let h = host!(cx);
    if d == h.doc.root() {
        crate::window::request_navigation(h, &value);
    } else if let Some(frame_idx) = h.frame_of_doc(d) {
        let target = h
            .document_url(d)
            .join(&value)
            .map(|u| u.href().to_string())
            .unwrap_or(value);
        crate::frames::navigate(h, frame_idx, &target);
    }
    Ok(Value::UNDEFINED)
}

/// The URL a document's cookies are for: the page's or a frame's
/// document (others are "cookie-averse": no cookies).
fn cookie_url(cx: &mut Cx<'_>, d: NodeId) -> JsResult<Option<feather_url::Url>> {
    if !is_main(cx, d) && host!(cx).frame_of_doc(d).is_none() {
        return Ok(None);
    }
    let h = host!(cx);
    let url = h.document_url(d).clone();
    Ok(matches!(url.scheme(), "http" | "https" | "file").then_some(url))
}

fn cookie_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn d_cookie(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let d = this_document(cx, this)?;
    let Some(url) = cookie_url(cx, d)? else {
        return Ok(cx.string(""));
    };
    let h = host!(cx);
    let c = match h.net.fetcher.as_ref() {
        // The session's jar; HttpOnly cookies stay hidden.
        Some(f) if url.scheme() != "file" => f.document_cookie(&url, cookie_now()),
        _ => h.cookie.clone(),
    };
    Ok(cx.string(&c))
}

fn d_set_cookie(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let d = this_document(cx, this)?;
    let value = arg_string(cx, &args, 0)?;
    let Some(url) = cookie_url(cx, d)? else {
        return Ok(Value::UNDEFINED);
    };
    let h = host!(cx);
    if let Some(f) = h.net.fetcher.as_ref()
        && url.scheme() != "file"
    {
        f.set_document_cookie(&url, &value, cookie_now());
        return Ok(Value::UNDEFINED);
    }
    // Without a jar: kept for this page only, name=value pairs, no
    // attributes.
    let pair = value.split(';').next().unwrap_or("").trim().to_string();
    if let Some((name, _)) = pair.split_once('=') {
        let name = name.trim().to_string();
        let mut pairs: Vec<String> = h
            .cookie
            .split("; ")
            .filter(|p| !p.is_empty() && p.split_once('=').map(|(n, _)| n.trim()) != Some(name.as_str()))
            .map(str::to_string)
            .collect();
        pairs.push(pair);
        h.cookie = pairs.join("; ");
    }
    Ok(Value::UNDEFINED)
}

fn d_referrer(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    this_document(cx, this)?;
    Ok(cx.string(""))
}

fn d_domain(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    this_document(cx, this)?;
    let host_name = host!(cx).url.hostname().to_string();
    Ok(cx.string(&host_name))
}

fn d_last_modified(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    this_document(cx, this)?;
    Ok(cx.string("01/01/1970 00:00:00"))
}

fn d_visibility_state(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    this_document(cx, this)?;
    Ok(cx.string("visible"))
}

fn d_hidden(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    this_document(cx, this)?;
    Ok(Value::FALSE)
}

fn d_active_element(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let d = this_document(cx, this)?;
    let n = {
        let h = host!(cx);
        if d == h.doc.root() {
            crate::forms::focused(h)
                .map(|f| h.doc.retarget(f, d))
                .filter(|&n| h.doc.kind(n) == NodeKind::Element)
                .or_else(|| body_element(&h.doc))
                .or_else(|| document_element(&h.doc))
        } else {
            body_element_of(&h.doc, d).or_else(|| document_element_of(&h.doc, d))
        }
    };
    Ok(wrap_opt(cx, n))
}

fn d_has_focus(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let d = this_document(cx, this)?;
    Ok(Value::boolean(is_main(cx, d)))
}

fn d_dir(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let d = this_document(cx, this)?;
    let dir = {
        let doc = &host!(cx).doc;
        document_element_of(doc, d)
            .and_then(|e| doc.attribute(e, atom::DIR))
            .map(|d| d.to_ascii_lowercase())
            .filter(|d| d == "ltr" || d == "rtl" || d == "auto")
            .unwrap_or_default()
    };
    Ok(cx.string(&dir))
}

fn d_set_dir(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let d = this_document(cx, this)?;
    let value = arg_string(cx, &args, 0)?;
    let h = host!(cx);
    if let Some(e) = document_element_of(&h.doc, d) {
        h.observers.set_attribute(&mut h.doc, e, atom::DIR, &value);
    }
    Ok(Value::UNDEFINED)
}

fn d_collection(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let root = this_document(cx, this)?;
    let which = args.captured(cx, 0).as_int().unwrap_or(0) as u32;
    collections::live(cx, CollectionKind::DocumentList(which as u8), root, which, Iface::HTMLCollection)
}

fn d_get_elements_by_name(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let root = this_document(cx, this)?;
    let name = arg_string(cx, &args, 0)?;
    let id = {
        let h = host!(cx);
        h.add_collection(Collection::new(CollectionKind::Name(name), root))
    };
    collections::finish_new(cx, id, Iface::NodeList)
}

/// `createElement(name)` of document `d`: an HTML element (its name
/// lowercased) in an HTML document or one whose content type is
/// `application/xhtml+xml`, otherwise an element in no namespace.
pub(crate) fn create_element_in(h: &mut HostState, d: NodeId, name: &str) -> NodeId {
    let html_doc = h.is_html_document(d);
    let lower = if html_doc { name.to_ascii_lowercase() } else { name.to_string() };
    let atom = h.doc.intern(&lower);
    let node = if html_doc || h.content_type(d) == "application/xhtml+xml" {
        h.doc.create_element(Namespace::Html, atom)
    } else {
        h.doc.create_element_ns("", "", atom)
    };
    owned_by(h, node, d);
    node
}

/// Records that the new node `node` belongs to document `d`.
pub(crate) fn owned_by(h: &mut HostState, node: NodeId, d: NodeId) {
    if d != h.doc.root() {
        h.owners.insert(node.get(), d);
    }
}

fn d_create_element(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let d = this_document(cx, this)?;
    let name = arg_string(cx, &args, 0)?;
    if !crate::util::is_valid_element_name(&name) {
        return Err(dom_error(cx, "InvalidCharacterError", &format!("'{name}' is not a valid name.")));
    }
    let (is_html, local) = {
        let h = host!(cx);
        let html_doc = h.is_html_document(d);
        let local = if html_doc { name.to_ascii_lowercase() } else { name.clone() };
        (html_doc || h.content_type(d) == "application/xhtml+xml", local)
    };
    if is_html
        && let Some(val) = crate::custom_elements::try_create_element(cx, d, &local)?
    {
        return Ok(val);
    }
    let node = create_element_in(host!(cx), d, &name);
    Ok(wrap(cx, node))
}

/// `createElementNS` and the element half of `createDocument`.
pub(crate) fn create_element_ns(
    cx: &mut Cx<'_>,
    namespace: Option<String>,
    qualified: &str,
) -> JsResult<NodeId> {
    let (ns, prefix, local) = match crate::util::validate_and_extract(namespace, qualified, true) {
        Ok(parts) => parts,
        Err(name) => return Err(dom_error(cx, name, &format!("'{qualified}' is not a valid qualified name."))),
    };
    let h = host!(cx);
    let atom = h.doc.intern(&local);
    let node = match (ns.as_deref(), prefix.as_deref()) {
        (Some(HTML_NS), None) => h.doc.create_element(Namespace::Html, atom),
        (Some(SVG_NS), None) => h.doc.create_element(Namespace::Svg, atom),
        (Some(MATHML_NS), None) => h.doc.create_element(Namespace::MathMl, atom),
        (ns, prefix) => h.doc.create_element_ns(ns.unwrap_or(""), prefix.unwrap_or(""), atom),
    };
    Ok(node)
}

fn d_create_element_ns(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let d = this_document(cx, this)?;
    let ns = nullable_string(cx, args.get(cx, 0), true)?;
    let qualified = arg_string(cx, &args, 1)?;
    if let Ok((Some(ref uri), None, ref local)) =
        crate::util::validate_and_extract(ns.clone(), &qualified, true)
        && uri == HTML_NS
        && let Some(val) = crate::custom_elements::try_create_element(cx, d, local)?
    {
        return Ok(val);
    }
    let node = create_element_ns(cx, ns, &qualified)?;
    owned_by(host!(cx), node, d);
    Ok(wrap(cx, node))
}

fn d_create_fragment(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let d = this_document(cx, this)?;
    let h = host!(cx);
    let n = h.doc.create_fragment();
    owned_by(h, n, d);
    Ok(wrap(cx, n))
}

fn d_create_text_node(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let d = this_document(cx, this)?;
    let data = arg_string(cx, &args, 0)?;
    let h = host!(cx);
    let n = h.doc.create_text(&data);
    owned_by(h, n, d);
    Ok(wrap(cx, n))
}

fn d_create_comment(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let d = this_document(cx, this)?;
    let data = arg_string(cx, &args, 0)?;
    let h = host!(cx);
    let n = h.doc.create_comment(&data);
    owned_by(h, n, d);
    Ok(wrap(cx, n))
}

fn d_create_cdata(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let d = this_document(cx, this)?;
    let data = arg_string(cx, &args, 0)?;
    if host!(cx).is_html_document(d) {
        return Err(dom_error(cx, "NotSupportedError", "CDATA sections are not allowed in HTML documents."));
    }
    if data.contains("]]>") {
        return Err(dom_error(cx, "InvalidCharacterError", "The data contains ']]>'."));
    }
    let h = host!(cx);
    let n = h.doc.create_text(&data);
    owned_by(h, n, d);
    Ok(wrap(cx, n))
}

fn d_create_pi(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let d = this_document(cx, this)?;
    let target = arg_string(cx, &args, 0)?;
    let data = arg_string(cx, &args, 1)?;
    if !crate::util::is_valid_element_name(&target) || target.contains(|c: char| c.is_ascii_whitespace()) {
        return Err(dom_error(cx, "InvalidCharacterError", "The target is not a valid name."));
    }
    if data.contains("?>") {
        return Err(dom_error(cx, "InvalidCharacterError", "The data contains '?>'."));
    }
    let h = host!(cx);
    let n = h.doc.create_processing_instruction(&target, &data);
    owned_by(h, n, d);
    Ok(wrap(cx, n))
}

fn d_import_node(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let d = this_document(cx, this)?;
    let node = arg_node(cx, &args, 0, "importNode")?;
    let deep_arg = args.get(cx, 1);
    let deep = match deep_arg.as_object() {
        // `ImportNodeOptions`: a dictionary, deep unless `selfOnly`.
        Some(o) => {
            let key = cx.key("selfOnly");
            let v = cx.get(o, key, deep_arg)?;
            !cx.to_boolean(v)
        }
        None => cx.to_boolean(deep_arg),
    };
    let copy = {
        let h = host!(cx);
        if h.doc.kind(node) == NodeKind::Document {
            return Err(dom_error(cx, "NotSupportedError", "Documents cannot be imported."));
        }
        let copy = clone_node(h, node, deep);
        if let Some(c) = copy {
            crate::docs::adopt(h, c, d);
        }
        copy
    };
    Ok(wrap_opt(cx, copy))
}

fn d_adopt_node(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let d = this_document(cx, this)?;
    let node = arg_node(cx, &args, 0, "adoptNode")?;
    if host!(cx).doc.kind(node) == NodeKind::Document {
        return Err(dom_error(cx, "NotSupportedError", "Documents cannot be adopted."));
    }
    let old_doc = host!(cx).node_document(node);
    if let Some(parent) = host!(cx).doc.parent(node) {
        remove(cx, parent, node)?;
    }
    crate::docs::adopt(host!(cx), node, d);
    crate::custom_elements::notify_adopted(cx, node, old_doc, d)?;
    Ok(args.get(cx, 0))
}

fn d_create_event(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    this_document(cx, this)?;
    let name = arg_string(cx, &args, 0)?.to_ascii_lowercase();
    let iface = match name.as_str() {
        "event" | "events" | "htmlevents" | "svgevents" => Iface::Event,
        "customevent" => Iface::CustomEvent,
        "uievent" | "uievents" => Iface::UIEvent,
        "mouseevent" | "mouseevents" => Iface::MouseEvent,
        "keyboardevent" => Iface::KeyboardEvent,
        "focusevent" => Iface::FocusEvent,
        "compositionevent" => Iface::CompositionEvent,
        "hashchangeevent" => Iface::HashChangeEvent,
        "messageevent" => Iface::MessageEvent,
        "beforeunloadevent" => Iface::BeforeUnloadEvent,
        "errorevent" => Iface::ErrorEvent,
        _ => {
            return Err(dom_error(cx, "NotSupportedError", &format!("The event interface '{name}' is not supported.")));
        }
    };
    let (slot, event) = crate::event::new_event(cx, iface, "", false, false)?;
    if let Some(h) = host_opt(cx)
        && let Some(Some(state)) = h.events.get_mut(slot as usize)
    {
        state.initialized = false;
        state.time_stamp = 0.0;
    }
    // The members a constructor would have set, at their defaults.
    let mark = cx.roots_mark();
    cx.root(event);
    let init = crate::event::init_defaults(cx, iface);
    if let (Ok(init), Some(o)) = (init, event.as_object()) {
        cx.set_host_slot(o, 0, Value::object(init));
    }
    cx.reset_roots(mark);
    Ok(event)
}

fn d_create_attribute(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let d = this_document(cx, this)?;
    let mut name = arg_string(cx, &args, 0)?;
    if !crate::util::is_valid_attribute_name(&name) {
        return Err(dom_error(cx, "InvalidCharacterError", "The name is not a valid attribute name."));
    }
    if host!(cx).is_html_document(d) {
        name.make_ascii_lowercase();
    }
    crate::collections::new_detached_attr(cx, None, None, &name, "")
}

fn d_create_attribute_ns(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    this_document(cx, this)?;
    let ns = nullable_string(cx, args.get(cx, 0), true)?;
    let qualified = arg_string(cx, &args, 1)?;
    let (ns, prefix, local) = match crate::util::validate_and_extract(ns, &qualified, false) {
        Ok(p) => p,
        Err(name) => return Err(dom_error(cx, name, "The name is not valid.")),
    };
    crate::collections::new_detached_attr(cx, ns.as_deref(), prefix.as_deref(), &local, "")
}

fn d_write(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let doc = this_document(cx, this)?;
    let newline = args.captured(cx, 0).as_boolean().unwrap_or(false);
    let mut text = String::new();
    for i in 0..args.len() {
        text.push_str(&arg_string(cx, &args, i)?);
    }
    if newline {
        text.push('\n');
    }
    let h = host!(cx);
    if !h.is_html_document(doc) {
        return Err(dom_error(cx, "InvalidStateError", "document.write is not allowed in XML documents."));
    }
    let parser_active = doc == h.doc.root() && h.write_buffer.is_some();
    if doc == h.doc.root() && !parser_active && (h.parsing || h.ready_state == crate::host::ReadyState::Loading) {
        // An async script while the page is parsed: no insertion point.
        h.log(
            crate::ConsoleLevel::Warn,
            "document.write from a script the parser did not insert is ignored".to_string(),
        );
        return Ok(Value::UNDEFINED);
    }
    if parser_active {
        if let Some(buffer) = &mut h.write_buffer {
            if h.write_total.saturating_add(text.len()) > crate::script::MAX_WRITTEN_BYTES {
                return Ok(Value::UNDEFINED);
            }
            h.write_total += text.len();
            buffer.push_str(&text);
        }
        return Ok(Value::UNDEFINED);
    }
    // No parser: the document is opened (emptied) first, and what is
    // written is parsed as the document's whole markup.
    if !h.open_writes.contains_key(&doc) {
        open_document(cx, doc)?;
    }
    let h = host!(cx);
    let Some(entry) = h.open_writes.get_mut(&doc) else {
        return Ok(Value::UNDEFINED);
    };
    if entry.0.len().saturating_add(text.len()) > crate::script::MAX_WRITTEN_BYTES {
        return Ok(Value::UNDEFINED);
    }
    entry.0.push_str(&text);
    flush_written(cx, doc)?;
    Ok(Value::UNDEFINED)
}

/// HTML "document open steps": the document's children are removed and
/// it takes what is written next (no-op while its parser runs).
fn open_document(cx: &mut Cx<'_>, doc: NodeId) -> JsResult<()> {
    {
        let h = host!(cx);
        if !h.is_html_document(doc) {
            return Err(dom_error(cx, "InvalidStateError", "Only HTML documents can be opened."));
        }
        if doc == h.doc.root() && h.write_buffer.is_some() {
            return Ok(());
        }
        if h.open_writes.contains_key(&doc) {
            return Ok(());
        }
    }
    replace_all(cx, doc, None)?;
    host!(cx).open_writes.insert(doc, (String::new(), 0));
    Ok(())
}

/// Parses what was written to the opened `doc` and makes it the
/// document's children; the scripts not run before run now.
fn flush_written(cx: &mut Cx<'_>, doc: NodeId) -> JsResult<()> {
    if host!(cx).flushing_writes {
        // A script the last flush ran wrote more: the flush goes on.
        return Ok(());
    }
    host!(cx).flushing_writes = true;
    let mut result = Ok(());
    for _ in 0..16 {
        let fragment = {
            let h = host!(cx);
            let Some((text, ran)) = h.open_writes.get(&doc).cloned() else {
                break;
            };
            let url = h.document_url(doc);
            let temp = crate::docs::parse_html_document(h, &text, url.clone(), true);
            let quirks = h.docs.get(&temp.get()).map(|d| d.quirks);
            if doc == h.doc.root() {
                if let Some(q) = quirks {
                    h.doc.set_quirks_mode(q);
                }
            } else if let (Some(q), Some(d)) = (quirks, h.docs.get_mut(&doc.get())) {
                d.quirks = q;
            }
            let fragment = h.doc.create_fragment();
            crate::docs::adopt(h, fragment, doc);
            while let Some(c) = h.doc.first_child(temp) {
                h.doc.detach(c);
                h.doc.append_child(fragment, c);
            }
            crate::docs::adopt(h, fragment, doc);
            // The scripts that ran from an earlier flush do not again;
            // the rest run as they are inserted.
            let mut seen = 0usize;
            let mut at = h.doc.first_child(fragment);
            while let Some(n) = at {
                if h.doc.is_html_element(n, atom::SCRIPT) || h.doc.is_element(n, feather_dom::Namespace::Svg, atom::SCRIPT) {
                    if seen < ran {
                        h.started.insert(n);
                    } else {
                        h.started.remove(&n);
                    }
                    seen += 1;
                }
                at = crate::util::next_in_tree(&h.doc, fragment, n);
            }
            if let Some(entry) = h.open_writes.get_mut(&doc) {
                entry.1 = seen;
            }
            (fragment, text.len())
        };
        let (fragment, length) = fragment;
        result = replace_all(cx, doc, Some(fragment));
        if result.is_err() {
            break;
        }
        // Done unless a script wrote more meanwhile.
        let more = host!(cx).open_writes.get(&doc).is_some_and(|e| e.0.len() != length);
        if !more {
            break;
        }
    }
    host!(cx).flushing_writes = false;
    result
}

fn d_open(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let doc = this_document(cx, this)?;
    // `open(url, name, features)` opens a window.
    if args.len() >= 3 {
        let window = cx.global_object();
        let open = cx.get_named(window, "open")?;
        let a: Vec<Value> = (0..3).map(|i| args.get(cx, i)).collect();
        return cx.call(open, Value::object(window), &a);
    }
    open_document(cx, doc)?;
    Ok(this)
}

fn d_close(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let doc = this_document(cx, this)?;
    if !host!(cx).is_html_document(doc) {
        return Err(dom_error(cx, "InvalidStateError", "Only HTML documents can be closed."));
    }
    host!(cx).open_writes.remove(&doc);
    Ok(Value::UNDEFINED)
}

fn d_create_range(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let d = this_document(cx, this)?;
    crate::misc::new_range_at(cx, d)
}

fn d_get_selection(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    this_document(cx, this)?;
    Ok(Value::NULL)
}


fn d_parse_html_unsafe(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let text = arg_string(cx, &args, 0)?;
    let doc = {
        let h = host!(cx);
        let url = h.url.clone();
        let doc = crate::docs::parse_html_document_with_dsd(h, &text, url, false, true);
        let mut at = h.doc.first_child(doc);
        while let Some(n) = at {
            if h.doc.is_html_element(n, atom::SCRIPT) {
                h.started.insert(n);
            }
            at = next_in_tree(&h.doc, doc, n);
        }
        doc
    };
    Ok(wrap(cx, doc))
}

static WRITE: NativeSpec = NativeSpec::function("write", 1, d_write);
static WRITELN: NativeSpec = NativeSpec::function("writeln", 1, d_write);

pub(crate) static DOCUMENT: Interface = Interface {
    ctor: Some(NativeSpec::constructor("Document", 0, crate::docs::document_ctor)),
    attrs: &[
        ro("implementation", d_implementation),
        ro("URL", d_url),
        ro("documentURI", d_url),
        ro("compatMode", d_compat_mode),
        ro("characterSet", d_character_set),
        ro("charset", d_character_set),
        ro("inputEncoding", d_character_set),
        ro("contentType", d_content_type),
        ro("doctype", d_doctype),
        ro("documentElement", d_document_element),
        ro("head", d_head),
        rw("body", d_body, d_set_body),
        rw("title", d_title, d_set_title),
        ro("readyState", d_ready_state),
        ro("currentScript", d_current_script),
        ro("defaultView", d_default_view),
        rw("location", d_location, d_set_location),
        rw("cookie", d_cookie, d_set_cookie),
        ro("referrer", d_referrer),
        ro("domain", d_domain),
        ro("lastModified", d_last_modified),
        ro("visibilityState", d_visibility_state),
        ro("hidden", d_hidden),
        ro("activeElement", d_active_element),
        ro("scrollingElement", crate::cssom::d_scrolling_element),
        rw("dir", d_dir, d_set_dir),
        ro("children", p_children),
        ro("firstElementChild", p_first_element_child),
        ro("lastElementChild", p_last_element_child),
        ro("childElementCount", p_child_element_count),
    ],
    methods: &[
        op!("getElementById", 1, get_element_by_id),
        op!("getElementsByTagName", 1, get_elements_by_tag_name),
        op!("getElementsByTagNameNS", 2, get_elements_by_tag_name_ns),
        op!("getElementsByClassName", 1, get_elements_by_class_name),
        op!("getElementsByName", 1, d_get_elements_by_name),
        op!("createElement", 1, d_create_element),
        op!("createElementNS", 2, d_create_element_ns),
        op!("createDocumentFragment", 0, d_create_fragment),
        op!("createTextNode", 1, d_create_text_node),
        op!("createCDATASection", 1, d_create_cdata),
        op!("createComment", 1, d_create_comment),
        op!("createProcessingInstruction", 2, d_create_pi),
        op!("importNode", 1, d_import_node),
        op!("adoptNode", 1, d_adopt_node),
        op!("createAttribute", 1, d_create_attribute),
        op!("createAttributeNS", 2, d_create_attribute_ns),
        op!("createEvent", 1, d_create_event),
        op!("createRange", 0, d_create_range),
        op!("createNodeIterator", 1, crate::misc::create_node_iterator),
        op!("createTreeWalker", 1, crate::misc::create_tree_walker),
        op!("querySelector", 1, p_query_selector),
        op!("querySelectorAll", 1, p_query_selector_all),
        op!("append", 0, p_append),
        op!("prepend", 0, p_prepend),
        op!("replaceChildren", 0, p_replace_children),
        op!("open", 0, d_open),
        op!("close", 0, d_close),
        op!("hasFocus", 0, d_has_focus),
        op!("getSelection", 0, d_get_selection),
        op!("elementFromPoint", 2, crate::cssom::element_from_point),
        op!("elementsFromPoint", 2, crate::cssom::elements_from_point),
    ],
    statics: &[op!("parseHTMLUnsafe", 1, d_parse_html_unsafe)],
    ..Interface::new("Document", Some(Iface::Node))
};

pub(crate) static HTML_DOCUMENT: Interface = Interface::new("HTMLDocument", Some(Iface::Document));
pub(crate) static XML_DOCUMENT: Interface = Interface::new("XMLDocument", Some(Iface::Document));

/// The pieces of `Document` that need captured values or a `NativeSpec`
/// shared by two names.
pub(crate) fn install_document_extras(cx: &mut Cx<'_>) {
    let Some(proto) = crate::binding::proto_of(cx, Iface::Document).as_object() else {
        return;
    };
    let f = cx.native_function_with(&WRITE, "write", &[Value::FALSE]);
    cx.define_value(proto, "write", Value::object(f), feather_js::ATTR_HIDDEN);
    let f = cx.native_function_with(&WRITELN, "writeln", &[Value::TRUE]);
    cx.define_value(proto, "writeln", Value::object(f), feather_js::ATTR_HIDDEN);
    static LIST: NativeSpec = NativeSpec::function("", 0, d_collection);
    for (index, name) in ["images", "links", "forms", "scripts", "embeds", "plugins", "anchors", "applets"]
        .iter()
        .enumerate()
    {
        let get = cx.native_function_with(&LIST, &format!("get {name}"), &[Value::int(index as i32)]);
        let key = cx.key(name);
        let _ = cx.define_own_property(
            proto,
            key,
            &feather_js::Descriptor {
                get: Some(Value::object(get)),
                set: Some(Value::UNDEFINED),
                enumerable: Some(true),
                configurable: Some(true),
                ..feather_js::Descriptor::default()
            },
        );
    }
}

// ----- DocumentFragment, DocumentType -----

fn fragment_ctor(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    if !args.is_construct() {
        return Err(cx.type_error("Please use the 'new' operator"));
    }
    let proto = proto_for_new(cx, &args, Iface::DocumentFragment)?;
    let node = host!(cx).doc.create_fragment();
    let v = wrap(cx, node);
    if let Some(o) = v.as_object() {
        let _ = cx.set_prototype_of(o, proto);
    }
    Ok(v)
}

pub(crate) static DOCUMENT_FRAGMENT: Interface = Interface {
    ctor: Some(NativeSpec::constructor("DocumentFragment", 0, fragment_ctor)),
    attrs: &PARENT_NODE_ATTRS,
    methods: &[
        op!("getElementById", 1, get_element_by_id),
        op!("querySelector", 1, p_query_selector),
        op!("querySelectorAll", 1, p_query_selector_all),
        op!("append", 0, p_append),
        op!("prepend", 0, p_prepend),
        op!("replaceChildren", 0, p_replace_children),
    ],
    ..Interface::new("DocumentFragment", Some(Iface::Node))
};

// ----- ShadowRoot -----

fn this_shadow_root(cx: &mut Cx<'_>, this: Value) -> JsResult<NodeId> {
    let node = this_node(cx, this)?;
    if host!(cx).doc.is_shadow_root(node) {
        Ok(node)
    } else {
        Err(cx.type_error("Illegal invocation"))
    }
}

fn sr_mode(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let sr = this_shadow_root(cx, this)?;
    let mode = match host!(cx).doc.shadow_root_data(sr).map(|d| d.mode) {
        Some(ShadowRootMode::Closed) => "closed",
        _ => "open",
    };
    Ok(cx.string(mode))
}

fn sr_host(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let sr = this_shadow_root(cx, this)?;
    let host_el = host!(cx).doc.shadow_host(sr);
    Ok(wrap_opt(cx, host_el))
}

fn sr_delegates_focus(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let sr = this_shadow_root(cx, this)?;
    Ok(Value::boolean(
        host!(cx).doc.shadow_root_data(sr).is_some_and(|d| d.delegates_focus),
    ))
}

fn sr_slot_assignment(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let sr = this_shadow_root(cx, this)?;
    let s = match host!(cx).doc.shadow_root_data(sr).map(|d| d.slot_assignment) {
        Some(SlotAssignmentMode::Manual) => "manual",
        _ => "named",
    };
    Ok(cx.string(s))
}

fn sr_clonable(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let sr = this_shadow_root(cx, this)?;
    Ok(Value::boolean(
        host!(cx).doc.shadow_root_data(sr).is_some_and(|d| d.clonable),
    ))
}

fn sr_serializable(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let sr = this_shadow_root(cx, this)?;
    Ok(Value::boolean(
        host!(cx).doc.shadow_root_data(sr).is_some_and(|d| d.serializable),
    ))
}

fn sr_active_element(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let sr = this_shadow_root(cx, this)?;
    let found = {
        let h = host!(cx);
        crate::forms::focused(h).and_then(|f| {
            if !h.doc.is_shadow_including_inclusive_ancestor(sr, f) {
                return None;
            }
            let retargeted = h.doc.retarget(f, sr);
            (retargeted != sr && h.doc.kind(retargeted) == NodeKind::Element).then_some(retargeted)
        })
    };
    Ok(wrap_opt(cx, found))
}

fn sr_get_element_by_id(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let sr = this_shadow_root(cx, this)?;
    let id = arg_string(cx, &args, 0)?;
    let found = host!(cx).doc.shadow_root_element_by_id(sr, &id);
    Ok(wrap_opt(cx, found))
}

fn sr_set_inner_html(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let sr = this_shadow_root(cx, this)?;
    let markup = nullable_string(cx, args.get(cx, 0), false)?.unwrap_or_default();
    let context = {
        let h = host!(cx);
        h.doc
            .shadow_host(sr)
            .unwrap_or_else(|| h.doc.create_element(Namespace::Html, atom::BODY))
    };
    let fragment = parse_fragment_with_dsd(cx, context, &markup, false)?;
    replace_all(cx, sr, Some(fragment))?;
    Ok(Value::UNDEFINED)
}

fn sr_get_html(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let sr = this_shadow_root(cx, this)?;
    get_html_impl(cx, sr, &args)
}

fn sr_set_html_unsafe(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let sr = this_shadow_root(cx, this)?;
    let markup = nullable_string(cx, args.get(cx, 0), false)?.unwrap_or_default();
    let context = {
        let h = host!(cx);
        h.doc
            .shadow_host(sr)
            .unwrap_or_else(|| h.doc.create_element(Namespace::Html, atom::BODY))
    };
    let fragment = parse_fragment_with_dsd(cx, context, &markup, true)?;
    replace_all(cx, sr, Some(fragment))?;
    Ok(Value::UNDEFINED)
}

pub(crate) static SHADOW_ROOT: Interface = Interface {
    attrs: &[
        ro("mode", sr_mode),
        ro("host", sr_host),
        ro("delegatesFocus", sr_delegates_focus),
        ro("slotAssignment", sr_slot_assignment),
        ro("clonable", sr_clonable),
        ro("serializable", sr_serializable),
        ro("activeElement", sr_active_element),
        rw("innerHTML", e_inner_html, sr_set_inner_html),
    ],
    methods: &[
        op!("getElementById", 1, sr_get_element_by_id),
        op!("getHTML", 0, sr_get_html),
        op!("setHTMLUnsafe", 1, sr_set_html_unsafe),
    ],
    ..Interface::new("ShadowRoot", Some(Iface::DocumentFragment))
};

fn dt_part(cx: &mut Cx<'_>, this: Value, which: u8) -> JsResult<Value> {
    let node = this_node(cx, this)?;
    let text = {
        let h = host!(cx);
        h.doc.doctype(node).map(|d| match which {
            0 => d.name.to_string(),
            1 => d.public_id.to_string(),
            _ => d.system_id.to_string(),
        })
    };
    Ok(cx.string(text.as_deref().unwrap_or("")))
}

fn dt_name(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    dt_part(cx, this, 0)
}
fn dt_public(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    dt_part(cx, this, 1)
}
fn dt_system(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    dt_part(cx, this, 2)
}

static CHILD_NODE_METHODS: [NativeSpec; 4] = [
    op!("before", 0, c_before),
    op!("after", 0, c_after),
    op!("replaceWith", 0, c_replace_with),
    op!("remove", 0, c_remove),
];

pub(crate) static DOCUMENT_TYPE: Interface = Interface {
    attrs: &[
        ro("name", dt_name),
        ro("publicId", dt_public),
        ro("systemId", dt_system),
    ],
    methods: &CHILD_NODE_METHODS,
    ..Interface::new("DocumentType", Some(Iface::Node))
};

// ----- CharacterData, Text, Comment, ProcessingInstruction -----

fn this_data(cx: &mut Cx<'_>, this: Value) -> JsResult<(NodeId, String)> {
    let node = this_node(cx, this)?;
    let data = {
        let h = host!(cx);
        character_data(&h.doc, node).map(str::to_string)
    };
    match data {
        Some(d) => Ok((node, d)),
        None => Err(cx.type_error("Illegal invocation")),
    }
}

fn cd_data(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let (_, data) = this_data(cx, this)?;
    Ok(cx.string(&data))
}

fn cd_set_data(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let (node, _) = this_data(cx, this)?;
    let value = nullable_string(cx, args.get(cx, 0), false)?.unwrap_or_default();
    set_data(cx, node, &value)?;
    Ok(Value::UNDEFINED)
}

fn cd_length(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let (_, data) = this_data(cx, this)?;
    Ok(Value::number(utf16_len(&data) as f64))
}

/// "Replace data" (DOM 4.10) in UTF-16 units.
fn replace_data(cx: &mut Cx<'_>, node: NodeId, offset: u32, count: u32, data: &str) -> JsResult<()> {
    match mutate(cx, |obs, doc, hooks| obs.replace_data_hooked(doc, node, offset, count, data, hooks)) {
        Some(Err(e)) => Err(char_error(cx, e)),
        _ => Ok(()),
    }
}

fn cd_substring(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let (_, data) = this_data(cx, this)?;
    let offset = cx.to_uint32(args.get(cx, 0))? as usize;
    let count = cx.to_uint32(args.get(cx, 1))? as usize;
    let units = crate::util::units(&data);
    if offset > units.len() {
        return Err(dom_error(cx, "IndexSizeError", "The offset is out of range."));
    }
    let end = offset.saturating_add(count).min(units.len());
    Ok(cx.string_from_units(&units[offset..end]))
}

fn cd_append(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let (node, data) = this_data(cx, this)?;
    let text = arg_string(cx, &args, 0)?;
    replace_data(cx, node, utf16_len(&data) as u32, 0, &text)?;
    Ok(Value::UNDEFINED)
}

fn cd_insert(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let (node, _) = this_data(cx, this)?;
    let offset = cx.to_uint32(args.get(cx, 0))?;
    let text = arg_string(cx, &args, 1)?;
    replace_data(cx, node, offset, 0, &text)?;
    Ok(Value::UNDEFINED)
}

fn cd_delete(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let (node, _) = this_data(cx, this)?;
    let offset = cx.to_uint32(args.get(cx, 0))?;
    let count = cx.to_uint32(args.get(cx, 1))?;
    replace_data(cx, node, offset, count, "")?;
    Ok(Value::UNDEFINED)
}

fn cd_replace(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let (node, _) = this_data(cx, this)?;
    let offset = cx.to_uint32(args.get(cx, 0))?;
    let count = cx.to_uint32(args.get(cx, 1))?;
    let text = arg_string(cx, &args, 2)?;
    replace_data(cx, node, offset, count, &text)?;
    Ok(Value::UNDEFINED)
}

pub(crate) static CHARACTER_DATA: Interface = Interface {
    attrs: &[
        rw("data", cd_data, cd_set_data),
        ro("length", cd_length),
        ro("previousElementSibling", c_previous_element_sibling),
        ro("nextElementSibling", c_next_element_sibling),
    ],
    methods: &[
        op!("substringData", 2, cd_substring),
        op!("appendData", 1, cd_append),
        op!("insertData", 2, cd_insert),
        op!("deleteData", 2, cd_delete),
        op!("replaceData", 3, cd_replace),
        op!("before", 0, c_before),
        op!("after", 0, c_after),
        op!("replaceWith", 0, c_replace_with),
        op!("remove", 0, c_remove),
    ],
    ..Interface::new("CharacterData", Some(Iface::Node))
};

fn text_ctor(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    if !args.is_construct() {
        return Err(cx.type_error("Please use the 'new' operator"));
    }
    let comment = args.captured(cx, 0).as_int() == Some(Iface::Comment as i32);
    let data = if args.get(cx, 0).is_undefined() {
        String::new()
    } else {
        arg_string(cx, &args, 0)?
    };
    let iface = if comment { Iface::Comment } else { Iface::Text };
    let proto = proto_for_new(cx, &args, iface)?;
    let node = {
        let h = host!(cx);
        if comment { h.doc.create_comment(&data) } else { h.doc.create_text(&data) }
    };
    let v = wrap(cx, node);
    if let Some(o) = v.as_object() {
        let _ = cx.set_prototype_of(o, proto);
    }
    Ok(v)
}

fn t_split_text(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let (node, _) = this_data(cx, this)?;
    let offset = cx.to_uint32(args.get(cx, 0))?;
    let result = mutate(cx, |obs, doc, hooks| obs.split_text(doc, node, offset, hooks));
    match result {
        Some(Ok(new_node)) => Ok(wrap(cx, new_node)),
        Some(Err(e)) => Err(char_error(cx, e)),
        None => Ok(Value::NULL),
    }
}

fn t_whole_text(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let node = this_node(cx, this)?;
    let text = {
        let doc = &host!(cx).doc;
        let mut start = node;
        while let Some(p) = doc.prev_sibling(start) {
            if doc.kind(p) != NodeKind::Text {
                break;
            }
            start = p;
        }
        let mut out = String::new();
        let mut at = Some(start);
        while let Some(n) = at {
            if doc.kind(n) != NodeKind::Text {
                break;
            }
            out.push_str(doc.text(n).unwrap_or(""));
            at = doc.next_sibling(n);
        }
        out
    };
    Ok(cx.string(&text))
}

fn t_assigned_slot(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let node = this_node(cx, this)?;
    let slot = host!(cx).doc.find_slot(node, true);
    Ok(wrap_opt(cx, slot))
}

pub(crate) static TEXT: Interface = Interface {
    ctor: Some(NativeSpec::constructor("Text", 0, text_ctor)),
    attrs: &[ro("wholeText", t_whole_text), ro("assignedSlot", t_assigned_slot)],
    methods: &[op!("splitText", 1, t_split_text)],
    ..Interface::new("Text", Some(Iface::CharacterData))
};

pub(crate) static CDATA_SECTION: Interface = Interface::new("CDATASection", Some(Iface::Text));

pub(crate) static COMMENT: Interface = Interface {
    ctor: Some(NativeSpec::constructor("Comment", 0, text_ctor)),
    ..Interface::new("Comment", Some(Iface::CharacterData))
};

fn pi_target(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let node = this_node(cx, this)?;
    let t = host!(cx)
        .doc
        .processing_instruction(node)
        .map(|p| p.target.to_string())
        .unwrap_or_default();
    Ok(cx.string(&t))
}

pub(crate) static PROCESSING_INSTRUCTION: Interface = Interface {
    attrs: &[ro("target", pi_target)],
    ..Interface::new("ProcessingInstruction", Some(Iface::CharacterData))
};

// ----- Element -----

fn e_namespace_uri(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let element = this_element(cx, this)?;
    let ns = host!(cx).doc.namespace_uri(element).map(str::to_string);
    Ok(string_or_null(cx, ns.as_deref()))
}

fn e_prefix(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let element = this_element(cx, this)?;
    let p = host!(cx)
        .doc
        .element_prefix(element)
        .filter(|p| !p.is_empty())
        .map(str::to_string);
    Ok(string_or_null(cx, p.as_deref()))
}

fn e_local_name(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let element = this_element(cx, this)?;
    let name = {
        let doc = &host!(cx).doc;
        doc.element_name(element).map(|n| doc.atom_str(n.local).to_string()).unwrap_or_default()
    };
    Ok(cx.string(&name))
}

fn e_tag_name(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let element = this_element(cx, this)?;
    let name = qualified_name(host!(cx), element);
    Ok(cx.string(&name))
}

/// The name an attribute method looks for: lowercased for an HTML
/// element in an HTML document.
fn attr_lookup_name(h: &HostState, element: NodeId, name: &str) -> String {
    if is_html_in_html(h, element) {
        name.to_ascii_lowercase()
    } else {
        name.to_string()
    }
}

/// The first attribute whose qualified name is `name`.
pub(crate) fn find_attribute(doc: &Document, element: NodeId, name: &str) -> Option<usize> {
    doc.attributes(element).iter().position(|a| {
        let local = doc.atom_str(a.name);
        match doc.attr_prefix(a).filter(|p| !p.is_empty()) {
            Some(p) => name.len() == p.len() + 1 + local.len() && name.starts_with(p) && name[p.len() + 1..] == *local && name.as_bytes()[p.len()] == b':',
            None => local == name,
        }
    })
}

fn e_get_attribute(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let element = this_element(cx, this)?;
    let name = arg_string(cx, &args, 0)?;
    let value = {
        let h = host!(cx);
        let name = attr_lookup_name(h, element, &name);
        find_attribute(&h.doc, element, &name)
            .map(|i| h.doc.attr_value(&h.doc.attributes(element)[i]).to_string())
    };
    Ok(string_or_null(cx, value.as_deref()))
}

fn e_get_attribute_ns(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let element = this_element(cx, this)?;
    let ns = nullable_string(cx, args.get(cx, 0), true)?.filter(|n| !n.is_empty());
    let local = arg_string(cx, &args, 1)?;
    let value = {
        let doc = &host!(cx).doc;
        doc.attributes(element)
            .iter()
            .find(|a| doc.atom_str(a.name) == local && doc.attr_namespace_uri(a) == ns.as_deref())
            .map(|a| doc.attr_value(a).to_string())
    };
    Ok(string_or_null(cx, value.as_deref()))
}

/// `setAttribute` for a name already checked.
pub(crate) fn set_attribute(h: &mut HostState, element: NodeId, name: &str, value: &str) {
    if let Some(index) = find_attribute(&h.doc, element, name) {
        let attr = h.doc.attributes(element)[index];
        if attr.ns == feather_dom::AttrNamespace::None && attr.prefix == feather_dom::AttrPrefix::None {
            h.observers.set_attribute(&mut h.doc, element, attr.name, value);
            return;
        }
    }
    let atom = h.doc.intern(name);
    h.observers.set_attribute(&mut h.doc, element, atom, value);
}

fn e_set_attribute(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let element = this_element(cx, this)?;
    let name = arg_string(cx, &args, 0)?;
    let value = arg_string(cx, &args, 1)?;
    if !crate::util::is_valid_attribute_name(&name) {
        return Err(dom_error(cx, "InvalidCharacterError", &format!("'{name}' is not a valid attribute name.")));
    }
    let (lookup_name, old_val, slot_snap) = {
        let h = host!(cx);
        let lookup_name = attr_lookup_name(h, element, &name);
        let slot_snap = snapshot_slots_for_attr_change(&h.doc, element, &lookup_name);
        let old_val = find_attribute(&h.doc, element, &lookup_name)
            .map(|i| h.doc.attr_value(&h.doc.attributes(element)[i]).to_string());
        set_attribute(h, element, &lookup_name, &value);
        (lookup_name, old_val, slot_snap)
    };
    after_attribute_change(
        cx,
        element,
        &lookup_name,
        old_val.as_deref(),
        Some(&value),
        slot_snap,
    )?;
    Ok(Value::UNDEFINED)
}

fn e_set_attribute_ns(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let element = this_element(cx, this)?;
    let ns = nullable_string(cx, args.get(cx, 0), true)?;
    let qualified = arg_string(cx, &args, 1)?;
    let value = arg_string(cx, &args, 2)?;
    let (ns, prefix, local) = match crate::util::validate_and_extract(ns, &qualified, false) {
        Ok(p) => p,
        Err(name) => return Err(dom_error(cx, name, "The qualified name is not valid.")),
    };
    let null_ns_change = {
        let h = host!(cx);
        match ns {
            None => {
                let slot_snap = snapshot_slots_for_attr_change(&h.doc, element, &local);
                let old_val = find_attribute(&h.doc, element, &local)
                    .map(|i| h.doc.attr_value(&h.doc.attributes(element)[i]).to_string());
                set_attribute(h, element, &local, &value);
                Some((old_val, slot_snap))
            }
            Some(ns) => {
                let atom = h.doc.intern(&local);
                // Replace an existing attribute of the same namespace and
                // local name; feather-dom keeps such attributes in order.
                let existing = h.doc.attributes(element).iter().position(|a| {
                    a.name == atom && h.doc.attr_namespace_uri(a) == Some(ns.as_str())
                });
                if existing.is_none() {
                    h.doc.push_attribute_ns(element, &ns, prefix.as_deref().unwrap_or(""), atom, &value);
                    h.observers.queue_attribute(&h.doc, element, &local, Some(&ns), None);
                } else {
                    h.log(crate::ConsoleLevel::Warn, "setAttributeNS cannot change an existing namespaced attribute yet".into());
                }
                None
            }
        }
    };
    if let Some((old_val, slot_snap)) = null_ns_change {
        after_attribute_change(cx, element, &local, old_val.as_deref(), Some(&value), slot_snap)?;
    } else {
        crate::misc::schedule_mutation_observers(cx);
    }
    Ok(Value::UNDEFINED)
}

pub(crate) fn remove_attribute_named(h: &mut HostState, element: NodeId, name: &str) -> bool {
    let Some(index) = find_attribute(&h.doc, element, name) else {
        return false;
    };
    let attr = h.doc.attributes(element)[index];
    if attr.ns == feather_dom::AttrNamespace::None {
        h.observers.remove_attribute(&mut h.doc, element, attr.name)
    } else {
        false
    }
}

fn e_remove_attribute(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let element = this_element(cx, this)?;
    let name = arg_string(cx, &args, 0)?;
    let (lookup_name, old_val, removed, slot_snap) = {
        let h = host!(cx);
        let lookup_name = attr_lookup_name(h, element, &name);
        let slot_snap = snapshot_slots_for_attr_change(&h.doc, element, &lookup_name);
        let old_val = find_attribute(&h.doc, element, &lookup_name)
            .map(|i| h.doc.attr_value(&h.doc.attributes(element)[i]).to_string());
        let removed = remove_attribute_named(h, element, &lookup_name);
        (lookup_name, old_val, removed, slot_snap)
    };
    if removed {
        after_attribute_change(cx, element, &lookup_name, old_val.as_deref(), None, slot_snap)?;
    } else {
        crate::misc::schedule_mutation_observers(cx);
    }
    Ok(Value::UNDEFINED)
}

fn e_remove_attribute_ns(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let element = this_element(cx, this)?;
    let ns = nullable_string(cx, args.get(cx, 0), true)?.filter(|n| !n.is_empty());
    let local = arg_string(cx, &args, 1)?;
    let removed = {
        let h = host!(cx);
        if ns.is_none() {
            let slot_snap = snapshot_slots_for_attr_change(&h.doc, element, &local);
            let atom = h.doc.intern(&local);
            let old_val = h.doc.attribute(element, atom).map(str::to_string);
            let did = h.observers.remove_attribute(&mut h.doc, element, atom);
            did.then_some((old_val, slot_snap))
        } else {
            None
        }
    };
    if let Some((old_val, slot_snap)) = removed {
        after_attribute_change(cx, element, &local, old_val.as_deref(), None, slot_snap)?;
    } else {
        crate::misc::schedule_mutation_observers(cx);
    }
    Ok(Value::UNDEFINED)
}

fn e_toggle_attribute(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let element = this_element(cx, this)?;
    let name = arg_string(cx, &args, 0)?;
    if !crate::util::is_valid_attribute_name(&name) {
        return Err(dom_error(cx, "InvalidCharacterError", &format!("'{name}' is not a valid attribute name.")));
    }
    let force = args.get(cx, 1);
    let force = if force.is_undefined() { None } else { Some(cx.to_boolean(force)) };
    let (lookup_name, result, change) = {
        let h = host!(cx);
        let lookup_name = attr_lookup_name(h, element, &name);
        let slot_snap = snapshot_slots_for_attr_change(&h.doc, element, &lookup_name);
        let existing = find_attribute(&h.doc, element, &lookup_name)
            .map(|i| h.doc.attr_value(&h.doc.attributes(element)[i]).to_string());
        let present = existing.is_some();
        match (present, force) {
            (false, None | Some(true)) => {
                set_attribute(h, element, &lookup_name, "");
                (lookup_name, true, Some((None, Some(String::new()), slot_snap)))
            }
            (true, None | Some(false)) => {
                remove_attribute_named(h, element, &lookup_name);
                (lookup_name, false, Some((existing, None, slot_snap)))
            }
            (p, _) => (lookup_name, p, None),
        }
    };
    if let Some((old_val, new_val, slot_snap)) = change {
        after_attribute_change(
            cx,
            element,
            &lookup_name,
            old_val.as_deref(),
            new_val.as_deref(),
            slot_snap,
        )?;
    } else {
        crate::misc::schedule_mutation_observers(cx);
    }
    Ok(Value::boolean(result))
}

fn e_has_attribute(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let element = this_element(cx, this)?;
    let name = arg_string(cx, &args, 0)?;
    let h = host!(cx);
    let name = attr_lookup_name(h, element, &name);
    Ok(Value::boolean(find_attribute(&h.doc, element, &name).is_some()))
}

fn e_has_attribute_ns(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let element = this_element(cx, this)?;
    let ns = nullable_string(cx, args.get(cx, 0), true)?.filter(|n| !n.is_empty());
    let local = arg_string(cx, &args, 1)?;
    let doc = &host!(cx).doc;
    Ok(Value::boolean(doc.attributes(element).iter().any(|a| {
        doc.atom_str(a.name) == local && doc.attr_namespace_uri(a) == ns.as_deref()
    })))
}

fn e_has_attributes(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let element = this_element(cx, this)?;
    Ok(Value::boolean(!host!(cx).doc.attributes(element).is_empty()))
}

/// Qualified names of the attributes of `element`, in order.
pub(crate) fn attribute_names(doc: &Document, element: NodeId) -> Vec<String> {
    doc.attributes(element)
        .iter()
        .map(|a| {
            let local = doc.atom_str(a.name);
            match doc.attr_prefix(a).filter(|p| !p.is_empty()) {
                Some(p) => format!("{p}:{local}"),
                None => local.to_string(),
            }
        })
        .collect()
}

fn e_get_attribute_names(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let element = this_element(cx, this)?;
    let names = attribute_names(&host!(cx).doc, element);
    let values: Vec<Value> = names.iter().map(|n| cx.string(n)).collect();
    Ok(Value::object(cx.array_from(&values)))
}

fn e_id(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let element = this_element(cx, this)?;
    let v = host!(cx).doc.attribute(element, atom::ID).unwrap_or("").to_string();
    Ok(cx.string(&v))
}

fn e_set_id(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let element = this_element(cx, this)?;
    let value = arg_string(cx, &args, 0)?;
    let old_val = {
        let h = host!(cx);
        let old = h.doc.attribute(element, atom::ID).map(str::to_string);
        h.observers.set_attribute(&mut h.doc, element, atom::ID, &value);
        old
    };
    after_attribute_change(cx, element, "id", old_val.as_deref(), Some(&value), Vec::new())?;
    Ok(Value::UNDEFINED)
}

fn e_class_name(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let element = this_element(cx, this)?;
    let v = host!(cx).doc.attribute(element, atom::CLASS).unwrap_or("").to_string();
    Ok(cx.string(&v))
}

fn e_set_class_name(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let element = this_element(cx, this)?;
    let value = arg_string(cx, &args, 0)?;
    let old_val = {
        let h = host!(cx);
        let old = h.doc.attribute(element, atom::CLASS).map(str::to_string);
        h.observers.set_attribute(&mut h.doc, element, atom::CLASS, &value);
        old
    };
    after_attribute_change(cx, element, "class", old_val.as_deref(), Some(&value), Vec::new())?;
    Ok(Value::UNDEFINED)
}

fn e_class_list(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let element = this_element(cx, this)?;
    collections::token_list(cx, element, "class")
}

fn e_set_class_list(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    e_set_class_name(cx, this, args)
}

fn e_attributes(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let element = this_element(cx, this)?;
    collections::live(cx, CollectionKind::Attributes, element, 0, Iface::NamedNodeMap)
}

fn e_get_attribute_node(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let element = this_element(cx, this)?;
    let name = arg_string(cx, &args, 0)?;
    let found = {
        let h = host!(cx);
        let name = attr_lookup_name(h, element, &name);
        find_attribute(&h.doc, element, &name)
    };
    match found {
        Some(index) => collections::attr_wrapper(cx, element, index),
        None => Ok(Value::NULL),
    }
}

fn e_get_attribute_node_ns(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let element = this_element(cx, this)?;
    let ns = nullable_string(cx, args.get(cx, 0), true)?.filter(|n| !n.is_empty());
    let local = arg_string(cx, &args, 1)?;
    let found = {
        let doc = &host!(cx).doc;
        doc.attributes(element)
            .iter()
            .position(|a| doc.atom_str(a.name) == local && doc.attr_namespace_uri(a) == ns.as_deref())
    };
    match found {
        Some(index) => collections::attr_wrapper(cx, element, index),
        None => Ok(Value::NULL),
    }
}

fn e_set_attribute_node(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let element = this_element(cx, this)?;
    let attr = args.get(cx, 0);
    collections::set_attribute_node(cx, element, attr)
}

fn e_remove_attribute_node(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let element = this_element(cx, this)?;
    let attr = args.get(cx, 0);
    collections::remove_attribute_node(cx, element, attr)
}

fn e_inner_html(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let node = this_node(cx, this)?;
    let text = {
        let h = host!(cx);
        if h.in_html_document(node) {
            let target = h.doc.template_contents(node).unwrap_or(node);
            feather_webcore::serialize_children(&h.doc, target).unwrap_or_default()
        } else {
            crate::docs::xml_serialize(h, node, true).unwrap_or_default()
        }
    };
    Ok(cx.string(&text))
}

/// The fragment parsing algorithm for `context`, with explicit control over
/// declarative shadow roots and scripts marked as already started.
pub(crate) fn parse_fragment_with_dsd(
    cx: &mut Cx<'_>,
    context: NodeId,
    markup: &str,
    declarative_shadow_roots: bool,
) -> JsResult<NodeId> {
    let h = host!(cx);
    let owner = h.node_document(context);
    let fragment = if !h.is_html_document(owner) {
        let parsed = crate::docs::parse_xml_fragment(h, context, markup, owner);
        match parsed {
            Some(f) => f,
            None => {
                return Err(dom_error(cx, "SyntaxError", "The markup is not well-formed."));
            }
        }
    } else {
        let options = ParseOptions {
            scripting: true,
            ..ParseOptions::default()
        }
        .with_declarative_shadow_roots(declarative_shadow_roots);
        let fragment = feather_html::parse_fragment_into(&mut h.doc, context, markup, &options).0;
        crate::docs::adopt(h, fragment, owner);
        fragment
    };
    let mut at = h.doc.first_child(fragment);
    while let Some(n) = at {
        if h.doc.is_html_element(n, atom::SCRIPT) {
            h.started.insert(n);
        }
        at = next_in_tree(&h.doc, fragment, n);
    }
    Ok(fragment)
}

/// The fragment parsing algorithm for `context`, with scripts marked as
/// already started so they never run and declarative shadow roots disabled.
pub(crate) fn parse_fragment(cx: &mut Cx<'_>, context: NodeId, markup: &str) -> JsResult<NodeId> {
    parse_fragment_with_dsd(cx, context, markup, false)
}

fn e_set_inner_html(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let node = this_node(cx, this)?;
    let markup = nullable_string(cx, args.get(cx, 0), false)?.unwrap_or_default();
    let (context, target) = {
        let h = host!(cx);
        let target = h.doc.template_contents(node).unwrap_or(node);
        let context = if h.doc.kind(node) == NodeKind::Element {
            node
        } else {
            h.doc.create_element(Namespace::Html, atom::BODY)
        };
        (context, target)
    };
    let fragment = parse_fragment(cx, context, &markup)?;
    replace_all(cx, target, Some(fragment))?;
    Ok(Value::UNDEFINED)
}

fn e_outer_html(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let node = this_node(cx, this)?;
    let text = {
        let h = host!(cx);
        if h.in_html_document(node) {
            feather_webcore::serialize_node(&h.doc, node).unwrap_or_default()
        } else {
            crate::docs::xml_serialize(h, node, false).unwrap_or_default()
        }
    };
    Ok(cx.string(&text))
}

fn e_set_outer_html(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let node = this_element(cx, this)?;
    let markup = nullable_string(cx, args.get(cx, 0), false)?.unwrap_or_default();
    let parent = host!(cx).doc.parent(node);
    let Some(parent) = parent else {
        return Ok(Value::UNDEFINED);
    };
    let context = {
        let h = host!(cx);
        match h.doc.kind(parent) {
            NodeKind::Document => {
                return Err(dom_error(cx, "NoModificationAllowedError", "The element's parent is the document."));
            }
            NodeKind::DocumentFragment => h.doc.create_element(Namespace::Html, atom::BODY),
            _ => parent,
        }
    };
    let fragment = parse_fragment(cx, context, &markup)?;
    replace_child_and_notify(cx, parent, fragment, node)?;
    Ok(Value::UNDEFINED)
}

/// Where `insertAdjacent*` puts things: (parent, reference child).
fn adjacent(cx: &mut Cx<'_>, element: NodeId, position: &str) -> JsResult<Option<(NodeId, Option<NodeId>)>> {
    let doc = &host!(cx).doc;
    let place = match position.to_ascii_lowercase().as_str() {
        "beforebegin" => doc.parent(element).map(|p| (p, Some(element))),
        "afterbegin" => Some((element, doc.first_child(element))),
        "beforeend" => Some((element, None)),
        "afterend" => doc.parent(element).map(|p| (p, doc.next_sibling(element))),
        _ => {
            return Err(dom_error(cx, "SyntaxError", &format!("'{position}' is not a valid position.")));
        }
    };
    Ok(place)
}

fn e_insert_adjacent_element(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let element = this_element(cx, this)?;
    let position = arg_string(cx, &args, 0)?;
    let node = arg_node(cx, &args, 1, "insertAdjacentElement")?;
    let is_element = host!(cx).doc.kind(node) == NodeKind::Element;
    if !is_element {
        return Err(cx.type_error("parameter 2 is not of type 'Element'."));
    }
    match adjacent(cx, element, &position)? {
        Some((parent, reference)) => {
            if host!(cx).doc.kind(parent) == NodeKind::Document {
                return Err(dom_error(cx, "HierarchyRequestError", "Cannot insert next to the document element."));
            }
            insert(cx, parent, node, reference)?;
            Ok(args.get(cx, 1))
        }
        None => Ok(Value::NULL),
    }
}

fn e_insert_adjacent_text(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let element = this_element(cx, this)?;
    let position = arg_string(cx, &args, 0)?;
    let data = arg_string(cx, &args, 1)?;
    if let Some((parent, reference)) = adjacent(cx, element, &position)? {
        let text = host!(cx).doc.create_text(&data);
        insert(cx, parent, text, reference)?;
    }
    Ok(Value::UNDEFINED)
}

fn e_insert_adjacent_html(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let element = this_element(cx, this)?;
    let position = arg_string(cx, &args, 0)?;
    let markup = arg_string(cx, &args, 1)?;
    let Some((parent, reference)) = adjacent(cx, element, &position)? else {
        return Err(dom_error(cx, "NoModificationAllowedError", "The element has no parent."));
    };
    let context = {
        let h = host!(cx);
        match h.doc.kind(parent) {
            NodeKind::Document => {
                return Err(dom_error(cx, "NoModificationAllowedError", "Cannot insert next to the document element."));
            }
            NodeKind::DocumentFragment => h.doc.create_element(Namespace::Html, atom::BODY),
            _ => parent,
        }
    };
    let fragment = parse_fragment(cx, context, &markup)?;
    insert(cx, parent, fragment, reference)?;
    Ok(Value::UNDEFINED)
}






fn get_html_impl(cx: &mut Cx<'_>, node: NodeId, args: &Args) -> JsResult<Value> {
    let mut serializable = false;
    let mut explicit_roots: Vec<NodeId> = Vec::new();
    let opts = args.get(cx, 0);
    if !opts.is_undefined() && !opts.is_null() {
        let Some(obj) = opts.as_object() else {
            return Err(cx.type_error(
                "Failed to execute 'getHTML': The provided value is not of type 'GetHTMLOptions'.",
            ));
        };
        let ser = cx.get_named(obj, "serializableShadowRoots")?;
        serializable = cx.to_boolean(ser);
        let roots_val = cx.get_named(obj, "shadowRoots")?;
        if !roots_val.is_undefined() {
            let mark = cx.roots_mark();
            cx.root(roots_val);
            let array_ctor = cx.intrinsic(feather_js::Intrinsic::Array);
            let from_fn = cx.get_named(array_ctor, "from")?;
            let arr = cx.call(from_fn, Value::object(array_ctor), &[roots_val])?;
            cx.root(arr);
            let items = cx.list_from_array_like(arr)?;
            for item in items {
                let Some(sr) = node_of(cx, item) else {
                    cx.reset_roots(mark);
                    return Err(cx.type_error(
                        "Failed to execute 'getHTML': shadowRoots must contain only ShadowRoot objects.",
                    ));
                };
                if !host!(cx).doc.is_shadow_root(sr) {
                    cx.reset_roots(mark);
                    return Err(cx.type_error(
                        "Failed to execute 'getHTML': shadowRoots must contain only ShadowRoot objects.",
                    ));
                }
                explicit_roots.push(sr);
            }
            cx.reset_roots(mark);
        }
    }
    let text = {
        let h = host!(cx);
        let target = h.doc.template_contents(node).unwrap_or(node);
        feather_webcore::serialize_children_with_shadow_options(
            &h.doc,
            target,
            SerializeOptions::default(),
            serializable,
            &explicit_roots,
        )
        .unwrap_or_default()
    };
    Ok(cx.string(&text))
}

fn e_get_html(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let element = this_element(cx, this)?;
    get_html_impl(cx, element, &args)
}

fn e_set_html_unsafe(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let element = this_element(cx, this)?;
    let markup = nullable_string(cx, args.get(cx, 0), false)?.unwrap_or_default();
    let target = host!(cx).doc.template_contents(element).unwrap_or(element);
    let fragment = parse_fragment_with_dsd(cx, element, &markup, true)?;
    replace_all(cx, target, Some(fragment))?;
    Ok(Value::UNDEFINED)
}

fn e_shadow_root(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let element = this_element(cx, this)?;
    let sr = host!(cx).doc.open_shadow_root(element);
    Ok(wrap_opt(cx, sr))
}

fn e_attach_shadow(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let element = this_element(cx, this)?;
    let init_val = args.get(cx, 0);
    let Some(init_obj) = init_val.as_object() else {
        return Err(cx.type_error(
            "Failed to execute 'attachShadow' on 'Element': parameter 1 is not of type 'ShadowRootInit'.",
        ));
    };
    let mode_val = cx.get_named(init_obj, "mode")?;
    if mode_val.is_undefined() {
        return Err(cx.type_error(
            "Failed to execute 'attachShadow' on 'Element': Failed to read the 'mode' property from 'ShadowRootInit': Required member is undefined.",
        ));
    }
    let mode_str = cx.to_rust_string(mode_val)?;
    let mode = match mode_str.as_str() {
        "open" => ShadowRootMode::Open,
        "closed" => ShadowRootMode::Closed,
        _ => {
            return Err(cx.type_error(&format!(
                "Failed to execute 'attachShadow' on 'Element': The provided value '{mode_str}' is not a valid enum value of type ShadowRootMode."
            )));
        }
    };
    let df_val = cx.get_named(init_obj, "delegatesFocus")?;
    let delegates_focus = cx.to_boolean(df_val);
    let sa_val = cx.get_named(init_obj, "slotAssignment")?;
    let slot_assignment = if sa_val.is_undefined() {
        SlotAssignmentMode::Named
    } else {
        let sa_str = cx.to_rust_string(sa_val)?;
        match sa_str.as_str() {
            "named" => SlotAssignmentMode::Named,
            "manual" => SlotAssignmentMode::Manual,
            _ => {
                return Err(cx.type_error(&format!(
                    "Failed to execute 'attachShadow' on 'Element': The provided value '{sa_str}' is not a valid enum value of type SlotAssignmentMode."
                )));
            }
        }
    };
    let clonable_v = cx.get_named(init_obj, "clonable")?;
    let clonable = cx.to_boolean(clonable_v);
    let serializable_v = cx.get_named(init_obj, "serializable")?;
    let serializable = cx.to_boolean(serializable_v);
    let init = ShadowRootInit {
        mode,
        delegates_focus,
        slot_assignment,
        clonable,
        serializable,
    };
    let result = {
        let h = host!(cx);
        let owner = h.node_document(element);
        let res = h.doc.attach_shadow(element, init);
        if let Ok(sr) = res {
            owned_by(h, sr, owner);
        }
        res
    };
    match result {
        Ok(sr) => Ok(wrap(cx, sr)),
        Err(ShadowError::InvalidHostName) => Err(dom_error(
            cx,
            "NotSupportedError",
            "Failed to execute 'attachShadow' on 'Element': This element does not support attachShadow.",
        )),
        Err(ShadowError::AlreadyHasShadowRoot) => Err(dom_error(
            cx,
            "NotSupportedError",
            "Failed to execute 'attachShadow' on 'Element': Shadow root cannot be created on a host which already hosts a shadow tree.",
        )),
        Err(ShadowError::NotElement) => Err(dom_error(
            cx,
            "NotSupportedError",
            "Failed to execute 'attachShadow' on 'Element': Target is not an element.",
        )),
    }
}

fn e_assigned_slot(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let element = this_element(cx, this)?;
    let slot = host!(cx).doc.find_slot(element, true);
    Ok(wrap_opt(cx, slot))
}

fn e_slot(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let element = this_element(cx, this)?;
    let v = {
        let h = host!(cx);
        let a = h.doc.intern("slot");
        h.doc.attribute(element, a).unwrap_or("").to_string()
    };
    Ok(cx.string(&v))
}

fn e_set_slot(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let element = this_element(cx, this)?;
    let value = arg_string(cx, &args, 0)?;
    let (old_val, slot_snap) = {
        let h = host!(cx);
        let slot_snap = snapshot_slots_for_attr_change(&h.doc, element, "slot");
        let a = h.doc.intern("slot");
        let old = h.doc.attribute(element, a).map(str::to_string);
        set_attribute(h, element, "slot", &value);
        (old, slot_snap)
    };
    after_attribute_change(cx, element, "slot", old_val.as_deref(), Some(&value), slot_snap)?;
    Ok(Value::UNDEFINED)
}

pub(crate) static ELEMENT: Interface = Interface {
    attrs: &[
        ro("namespaceURI", e_namespace_uri),
        ro("prefix", e_prefix),
        ro("localName", e_local_name),
        ro("tagName", e_tag_name),
        rw("id", e_id, e_set_id),
        rw("className", e_class_name, e_set_class_name),
        rw("classList", e_class_list, e_set_class_list),
        rw("slot", e_slot, e_set_slot),
        ro("assignedSlot", e_assigned_slot),
        ro("attributes", e_attributes),
        ro("shadowRoot", e_shadow_root),
        rw("innerHTML", e_inner_html, e_set_inner_html),
        rw("outerHTML", e_outer_html, e_set_outer_html),
        ro("children", p_children),
        ro("firstElementChild", p_first_element_child),
        ro("lastElementChild", p_last_element_child),
        ro("childElementCount", p_child_element_count),
        ro("previousElementSibling", c_previous_element_sibling),
        ro("nextElementSibling", c_next_element_sibling),
        rw("scrollTop", crate::cssom::scroll_top, crate::cssom::set_scroll_top),
        rw("scrollLeft", crate::cssom::scroll_left, crate::cssom::set_scroll_left),
        ro("scrollWidth", crate::cssom::scroll_width),
        ro("scrollHeight", crate::cssom::scroll_height),
        ro("clientTop", crate::cssom::client_top),
        ro("clientLeft", crate::cssom::client_left),
        ro("clientWidth", crate::cssom::client_width),
        ro("clientHeight", crate::cssom::client_height),
        ro("currentCSSZoom", crate::cssom::current_css_zoom),
    ],
    methods: &[
        op!("hasAttributes", 0, e_has_attributes),
        op!("getAttributeNames", 0, e_get_attribute_names),
        op!("getAttribute", 1, e_get_attribute),
        op!("getAttributeNS", 2, e_get_attribute_ns),
        op!("setAttribute", 2, e_set_attribute),
        op!("setAttributeNS", 3, e_set_attribute_ns),
        op!("removeAttribute", 1, e_remove_attribute),
        op!("removeAttributeNS", 2, e_remove_attribute_ns),
        op!("toggleAttribute", 1, e_toggle_attribute),
        op!("hasAttribute", 1, e_has_attribute),
        op!("hasAttributeNS", 2, e_has_attribute_ns),
        op!("getAttributeNode", 1, e_get_attribute_node),
        op!("getAttributeNodeNS", 2, e_get_attribute_node_ns),
        op!("setAttributeNode", 1, e_set_attribute_node),
        op!("setAttributeNodeNS", 1, e_set_attribute_node),
        op!("removeAttributeNode", 1, e_remove_attribute_node),
        op!("attachShadow", 1, e_attach_shadow),
        op!("getHTML", 0, e_get_html),
        op!("setHTMLUnsafe", 1, e_set_html_unsafe),
        op!("closest", 1, e_closest),
        op!("matches", 1, e_matches),
        op!("webkitMatchesSelector", 1, e_matches),
        op!("getElementsByTagName", 1, get_elements_by_tag_name),
        op!("getElementsByTagNameNS", 2, get_elements_by_tag_name_ns),
        op!("getElementsByClassName", 1, get_elements_by_class_name),
        op!("insertAdjacentElement", 2, e_insert_adjacent_element),
        op!("insertAdjacentText", 2, e_insert_adjacent_text),
        op!("insertAdjacentHTML", 2, e_insert_adjacent_html),
        op!("querySelector", 1, p_query_selector),
        op!("querySelectorAll", 1, p_query_selector_all),
        op!("append", 0, p_append),
        op!("prepend", 0, p_prepend),
        op!("replaceChildren", 0, p_replace_children),
        op!("before", 0, c_before),
        op!("after", 0, c_after),
        op!("replaceWith", 0, c_replace_with),
        op!("remove", 0, c_remove),
        op!("getBoundingClientRect", 0, crate::cssom::bounding_client_rect),
        op!("getClientRects", 0, crate::cssom::client_rects),
        op!("scrollIntoView", 0, crate::cssom::scroll_into_view),
        op!("scroll", 0, crate::cssom::e_scroll_to),
        op!("scrollTo", 0, crate::cssom::e_scroll_to),
        op!("scrollBy", 0, crate::cssom::e_scroll_by),
    ],
    ..Interface::new("Element", Some(Iface::Node))
};

// ----- Attr -----

fn attr_get(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let which = args.captured(cx, 0).as_int().unwrap_or(0);
    collections::attr_field(cx, this, which)
}

fn attr_set_value(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let value = arg_string(cx, &args, 0)?;
    collections::attr_set_value(cx, this, &value)
}

fn attr_specified(_cx: &mut Cx<'_>, _this: Value, _: Args) -> JsResult<Value> {
    Ok(Value::TRUE)
}

pub(crate) static ATTR: Interface = Interface {
    attrs: &[
        rw("value", collections::attr_value_get, attr_set_value),
        ro("ownerElement", collections::attr_owner),
        ro("specified", attr_specified),
    ],
    ..Interface::new("Attr", Some(Iface::Node))
};

/// `namespaceURI`, `prefix`, `localName`, `name`, `nodeName` of `Attr`,
/// reading the field the captured value names.
pub(crate) fn install_attr_fields(cx: &mut Cx<'_>) {
    static GET: NativeSpec = NativeSpec::function("", 0, attr_get);
    let Some(proto) = crate::binding::proto_of(cx, Iface::Attr).as_object() else {
        return;
    };
    for (index, name) in ["namespaceURI", "prefix", "localName", "name", "nodeName", "nodeValue", "textContent"]
        .iter()
        .enumerate()
    {
        let get = cx.native_function_with(&GET, &format!("get {name}"), &[Value::int(index as i32)]);
        static SET: NativeSpec = NativeSpec::function("", 1, attr_set_value);
        let set = if index >= 5 {
            Value::object(cx.native_function_with(&SET, &format!("set {name}"), &[]))
        } else {
            Value::UNDEFINED
        };
        let key = cx.key(name);
        let _ = cx.define_own_property(
            proto,
            key,
            &feather_js::Descriptor {
                get: Some(Value::object(get)),
                set: Some(set),
                enumerable: Some(true),
                configurable: Some(true),
                ..feather_js::Descriptor::default()
            },
        );
    }
}

