//! `MutationObserver`, `Range`, `StaticRange`, `NodeIterator`,
//! `TreeWalker`, `URL`, `URLSearchParams`, and the `AbortSignal` glue for
//! `addEventListener`.

use feather_dom::{Document, NodeId, NodeKind};
use feather_js::{Args, Cx, Intrinsic, JsResult, NativeSpec, ObjRef, Thrown, Value, WellKnown};
use feather_url::Url;
use feather_webcore::{
    MutationObserverId, MutationObserverInit, MutationRecord, RangeError, RangeId, TreeHooks,
    UrlSearchParams,
};

use crate::binding::{op, 
    Iface, Interface, host, host_opt, node_of, proto_for_new, proto_of, ro, rw,
    this_tagged, wrap, wrap_opt,
};
use crate::event::{TargetKey, report_exception, target_key, target_value};
use crate::host::{TAG_ITERATOR, TAG_OBSERVER, TAG_PARAMS, TAG_PLAIN, TAG_RANGE, TAG_URL, TAG_WALKER, word};
use crate::util::{arg_string, dom_error, is_inclusive_ancestor, next_in_tree, previous_in_tree};

// ----- MutationObserver -----

/// Queues the "notify mutation observers" microtask if records are waiting.
pub(crate) fn schedule_mutation_observers(cx: &mut Cx<'_>) {
    let (wanted, helper) = match host_opt(cx) {
        Some(h) => (
            h.observers.take_microtask_request(),
            h.realm.helpers.first().copied().unwrap_or(Value::UNDEFINED),
        ),
        None => return,
    };
    if wanted && cx.is_callable(helper) {
        let _ = cx.enqueue_microtask(helper, &[]);
    }
}

static NOTIFY: NativeSpec = NativeSpec::function("notifyMutationObservers", 0, notify_observers);

pub(crate) fn make_notify_helper(cx: &mut Cx<'_>) -> Value {
    Value::object(cx.native_function_with(&NOTIFY, "notifyMutationObservers", &[]))
}

fn notify_observers(cx: &mut Cx<'_>, _this: Value, _args: Args) -> JsResult<Value> {
    let mut round = match host_opt(cx) {
        Some(h) => h.observers.begin_notify(),
        None => return Ok(Value::UNDEFINED),
    };
    loop {
        let delivery = match host_opt(cx) {
            Some(h) => h.observers.next_delivery(&mut round),
            None => None,
        };
        let Some(delivery) = delivery else {
            break;
        };
        let wrapper = host_opt(cx).and_then(|h| h.observer_wrappers.get(&delivery.observer.get()).copied());
        let Some(wrapper) = wrapper else {
            continue;
        };
        let callback = cx.host_slot(wrapper, 0);
        let mark = cx.roots_mark();
        let records = records_array(cx, delivery.records)?;
        cx.root(records);
        let this = Value::object(wrapper);
        match cx.call(callback, this, &[records, this]) {
            Ok(_) => {}
            Err(Thrown::Exception) => {
                let e = cx.take_exception();
                report_exception(cx, e);
            }
            Err(t) => {
                cx.reset_roots(mark);
                return Err(t);
            }
        }
        cx.reset_roots(mark);
    }
    Ok(Value::UNDEFINED)
}

fn records_array(cx: &mut Cx<'_>, records: Vec<MutationRecord>) -> JsResult<Value> {
    let mark = cx.roots_mark();
    let mut values = Vec::with_capacity(records.len());
    for r in records {
        let v = record_object(cx, r)?;
        cx.root(v);
        values.push(v);
    }
    let a = cx.array_from(&values);
    cx.reset_roots(mark);
    Ok(Value::object(a))
}

fn record_object(cx: &mut Cx<'_>, r: MutationRecord) -> JsResult<Value> {
    let proto = proto_of(cx, Iface::MutationRecord);
    let o = cx.new_object_with_proto(proto);
    let mark = cx.roots_mark();
    cx.root(Value::object(o));
    let attrs = feather_js::ATTR_ENUMERABLE | feather_js::ATTR_CONFIGURABLE;
    let kind = cx.string(r.kind.as_str());
    cx.define_value(o, "type", kind, attrs);
    let target = wrap(cx, r.target);
    cx.define_value(o, "target", target, attrs);
    let added = crate::collections::new_static(cx, r.added_nodes, Iface::NodeList)?;
    cx.define_value(o, "addedNodes", added, attrs);
    let removed = crate::collections::new_static(cx, r.removed_nodes, Iface::NodeList)?;
    cx.define_value(o, "removedNodes", removed, attrs);
    let prev = wrap_opt(cx, r.previous_sibling);
    cx.define_value(o, "previousSibling", prev, attrs);
    let next = wrap_opt(cx, r.next_sibling);
    cx.define_value(o, "nextSibling", next, attrs);
    for (name, value) in [
        ("attributeName", r.attribute_name),
        ("attributeNamespace", r.attribute_namespace),
        ("oldValue", r.old_value),
    ] {
        let v = match value {
            Some(s) => cx.string(&s),
            None => Value::NULL,
        };
        cx.define_value(o, name, v, attrs);
    }
    cx.reset_roots(mark);
    Ok(Value::object(o))
}

fn mo_ctor(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    if !args.is_construct() {
        return Err(cx.type_error("Please use the 'new' operator"));
    }
    let callback = args.get(cx, 0);
    if !cx.is_callable(callback) {
        return Err(cx.type_error("Failed to construct 'MutationObserver': parameter 1 is not a function."));
    }
    let proto = proto_for_new(cx, &args, Iface::MutationObserver)?;
    let id = {
        let h = host!(cx);
        match h.observers.create_observer() {
            Ok(id) => id,
            Err(_) => return Err(cx.range_error("too many mutation observers")),
        }
    };
    let slot = {
        let h = host!(cx);
        h.observer_ids.push(id);
        (h.observer_ids.len() - 1) as u32
    };
    let object = cx.new_host_object(proto, word(TAG_OBSERVER, slot), &[callback]);
    host!(cx).observer_wrappers.insert(id.get(), object);
    Ok(Value::object(object))
}

fn this_observer(cx: &mut Cx<'_>, this: Value) -> JsResult<MutationObserverId> {
    let slot = this_tagged(cx, this, TAG_OBSERVER)?;
    match host!(cx).observer_ids.get(slot as usize).copied() {
        Some(id) => Ok(id),
        None => Err(cx.type_error("Illegal invocation")),
    }
}

fn opt_bool(cx: &mut Cx<'_>, o: ObjRef, name: &str) -> JsResult<Option<bool>> {
    let v = cx.get_named(o, name)?;
    Ok(if v.is_undefined() { None } else { Some(cx.to_boolean(v)) })
}

fn mo_observe(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let id = this_observer(cx, this)?;
    let target_value_ = args.get(cx, 0);
    let Some(target) = node_of(cx, target_value_) else {
        return Err(cx.type_error("Failed to execute 'observe' on 'MutationObserver': parameter 1 is not of type 'Node'."));
    };
    let options = args.get(cx, 1);
    let mut init = MutationObserverInit::default();
    if let Some(o) = options.as_object() {
        init.child_list = opt_bool(cx, o, "childList")?.unwrap_or(false);
        init.attributes = opt_bool(cx, o, "attributes")?;
        init.character_data = opt_bool(cx, o, "characterData")?;
        init.subtree = opt_bool(cx, o, "subtree")?.unwrap_or(false);
        init.attribute_old_value = opt_bool(cx, o, "attributeOldValue")?;
        init.character_data_old_value = opt_bool(cx, o, "characterDataOldValue")?;
        let filter = cx.get_named(o, "attributeFilter")?;
        if !filter.is_undefined() {
            let list = cx.list_from_array_like(filter)?;
            let mut names = Vec::with_capacity(list.len());
            for v in list {
                names.push(cx.to_rust_string(v)?);
            }
            init.attribute_filter = Some(names);
        }
    }
    let result = host!(cx).observers.observe(id, target, init);
    match result {
        Ok(()) => Ok(Value::UNDEFINED),
        Err(e) => Err(cx.type_error(&format!("Failed to execute 'observe' on 'MutationObserver': {e}"))),
    }
}

fn mo_disconnect(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let id = this_observer(cx, this)?;
    host!(cx).observers.disconnect(id);
    Ok(Value::UNDEFINED)
}

fn mo_take_records(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let id = this_observer(cx, this)?;
    let records = host!(cx).observers.take_records(id);
    records_array(cx, records)
}

pub(crate) static MUTATION_OBSERVER: Interface = Interface {
    ctor: Some(NativeSpec::constructor("MutationObserver", 1, mo_ctor)),
    methods: &[
        op!("observe", 1, mo_observe),
        op!("disconnect", 0, mo_disconnect),
        op!("takeRecords", 0, mo_take_records),
    ],
    ..Interface::new("MutationObserver", None)
};

pub(crate) static MUTATION_RECORD: Interface = Interface::new("MutationRecord", None);

// ----- Range -----

pub(crate) fn range_error(cx: &mut Cx<'_>, e: RangeError) -> Thrown {
    let (name, message) = match e {
        RangeError::InvalidNodeType => ("InvalidNodeTypeError", "The node is of an invalid type."),
        RangeError::IndexSize => ("IndexSizeError", "The offset is larger than the node's length."),
        RangeError::NotSupported => ("NotSupportedError", "The operation is not supported."),
        RangeError::WrongDocument => ("WrongDocumentError", "The nodes are in different documents."),
        RangeError::HierarchyRequest => ("HierarchyRequestError", "The operation would yield an incorrect node tree."),
        RangeError::InvalidState => ("InvalidStateError", "The range is in an invalid state."),
        RangeError::NotFound => ("NotFoundError", "The node was not found."),
        RangeError::OutOfMemory => return cx.range_error("out of memory"),
    };
    dom_error(cx, name, message)
}

fn wrap_range(cx: &mut Cx<'_>, id: RangeId, proto: Value) -> JsResult<Value> {
    let slot = {
        let h = host!(cx);
        h.range_slots.push(Some((id, None)));
        (h.range_slots.len() - 1) as u32
    };
    let object = cx.new_host_object(proto, word(TAG_RANGE, slot), &[]);
    if let Some(h) = host_opt(cx)
        && let Some(Some(entry)) = h.range_slots.get_mut(slot as usize)
    {
        entry.1 = Some(object);
    }
    Ok(Value::object(object))
}

/// `document.createRange()` of document `d`: collapsed at (d, 0).
pub(crate) fn new_range_at(cx: &mut Cx<'_>, d: NodeId) -> JsResult<Value> {
    let id = {
        let h = host!(cx);
        if d == h.doc.root() {
            h.ranges.create(&h.doc)
        } else {
            match feather_webcore::Range::collapsed_at(&h.doc, d, 0) {
                Ok(r) => h.ranges.insert(r),
                Err(_) => h.ranges.create(&h.doc),
            }
        }
    };
    let proto = proto_of(cx, Iface::Range);
    wrap_range(cx, id, proto)
}

fn range_ctor(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    if !args.is_construct() {
        return Err(cx.type_error("Please use the 'new' operator"));
    }
    let proto = proto_for_new(cx, &args, Iface::Range)?;
    let id = {
        let h = host!(cx);
        h.ranges.create(&h.doc)
    };
    wrap_range(cx, id, proto)
}

fn this_range(cx: &mut Cx<'_>, this: Value) -> JsResult<RangeId> {
    let slot = this_tagged(cx, this, TAG_RANGE)?;
    match host!(cx).range_slots.get(slot as usize).copied().flatten() {
        Some((id, _)) => Ok(id),
        None => Err(cx.type_error("Illegal invocation")),
    }
}

fn read_range<R>(cx: &mut Cx<'_>, this: Value, f: impl FnOnce(&feather_webcore::Range, &Document) -> R) -> JsResult<R> {
    let id = this_range(cx, this)?;
    let h = host!(cx);
    match h.ranges.get(id) {
        Some(r) => Ok(f(r, &h.doc)),
        None => Err(cx.type_error("Illegal invocation")),
    }
}

fn r_start_container(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let n = read_range(cx, this, |r, _| r.start_container())?;
    Ok(wrap(cx, n))
}
fn r_start_offset(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    Ok(Value::from_u32(read_range(cx, this, |r, _| r.start_offset())?))
}
fn r_end_container(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let n = read_range(cx, this, |r, _| r.end_container())?;
    Ok(wrap(cx, n))
}
fn r_end_offset(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    Ok(Value::from_u32(read_range(cx, this, |r, _| r.end_offset())?))
}
fn r_collapsed(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    Ok(Value::boolean(read_range(cx, this, |r, _| r.collapsed())?))
}
fn r_common(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let n = read_range(cx, this, |r, d| r.common_ancestor_container(d))?;
    Ok(wrap(cx, n))
}

fn arg_node(cx: &mut Cx<'_>, args: &Args, i: usize) -> JsResult<NodeId> {
    crate::dom::arg_node(cx, args, i, "Range")
}

/// Runs `op` on the range with the document; maps a `RangeError`.
fn edit_range(
    cx: &mut Cx<'_>,
    this: Value,
    op: impl FnOnce(&mut feather_webcore::Range, &Document) -> Result<(), RangeError>,
) -> JsResult<Value> {
    let id = this_range(cx, this)?;
    let result = {
        let h = host!(cx);
        match h.ranges.get_mut(id) {
            Some(r) => op(r, &h.doc),
            None => Ok(()),
        }
    };
    match result {
        Ok(()) => Ok(Value::UNDEFINED),
        Err(e) => Err(range_error(cx, e)),
    }
}

fn r_set_start(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let node = arg_node(cx, &args, 0)?;
    let offset = cx.to_uint32(args.get(cx, 1))?;
    edit_range(cx, this, |r, d| r.set_start(d, node, offset))
}
fn r_set_end(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let node = arg_node(cx, &args, 0)?;
    let offset = cx.to_uint32(args.get(cx, 1))?;
    edit_range(cx, this, |r, d| r.set_end(d, node, offset))
}
fn r_set_start_before(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let node = arg_node(cx, &args, 0)?;
    edit_range(cx, this, |r, d| r.set_start_before(d, node))
}
fn r_set_start_after(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let node = arg_node(cx, &args, 0)?;
    edit_range(cx, this, |r, d| r.set_start_after(d, node))
}
fn r_set_end_before(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let node = arg_node(cx, &args, 0)?;
    edit_range(cx, this, |r, d| r.set_end_before(d, node))
}
fn r_set_end_after(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let node = arg_node(cx, &args, 0)?;
    edit_range(cx, this, |r, d| r.set_end_after(d, node))
}
fn r_collapse(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let to_start = cx.to_boolean(args.get(cx, 0));
    edit_range(cx, this, |r, _| {
        r.collapse(to_start);
        Ok(())
    })
}
fn r_select_node(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let node = arg_node(cx, &args, 0)?;
    edit_range(cx, this, |r, d| r.select_node(d, node))
}
fn r_select_node_contents(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let node = arg_node(cx, &args, 0)?;
    edit_range(cx, this, |r, d| r.select_node_contents(d, node))
}

fn r_compare_boundary_points(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let how = cx.to_uint32(args.get(cx, 0))? as u16;
    let source_value = args.get(cx, 1);
    let source = match this_range(cx, source_value) {
        Ok(s) => s,
        Err(_) => {
            let _ = cx.take_exception();
            return Err(cx.type_error("parameter 2 is not of type 'Range'."));
        }
    };
    let id = this_range(cx, this)?;
    if how > 3 {
        return Err(dom_error(cx, "NotSupportedError", "The comparison method is not supported."));
    }
    let result = {
        let h = host!(cx);
        match (h.ranges.get(id), h.ranges.get(source)) {
            (Some(a), Some(b)) => {
                if a.root(&h.doc) != b.root(&h.doc) {
                    Err(RangeError::WrongDocument)
                } else {
                    a.compare_boundary_points(&h.doc, how, b)
                }
            }
            _ => Ok(0),
        }
    };
    match result {
        Ok(n) => Ok(Value::int(i32::from(n))),
        Err(e) => Err(range_error(cx, e)),
    }
}

fn r_is_point_in_range(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let node = arg_node(cx, &args, 0)?;
    let offset = cx.to_uint32(args.get(cx, 1))?;
    let result = read_range(cx, this, |r, d| r.is_point_in_range(d, node, offset))?;
    match result {
        Ok(b) => Ok(Value::boolean(b)),
        Err(e) => Err(range_error(cx, e)),
    }
}

fn r_compare_point(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let node = arg_node(cx, &args, 0)?;
    let offset = cx.to_uint32(args.get(cx, 1))?;
    let result = read_range(cx, this, |r, d| r.compare_point(d, node, offset))?;
    match result {
        Ok(n) => Ok(Value::int(i32::from(n))),
        Err(e) => Err(range_error(cx, e)),
    }
}

fn r_intersects_node(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let node = arg_node(cx, &args, 0)?;
    Ok(Value::boolean(read_range(cx, this, |r, d| r.intersects_node(d, node))?))
}

fn r_to_string(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let result = read_range(cx, this, |r, d| r.to_string(d))?;
    match result {
        Ok(s) => Ok(cx.string(&s)),
        Err(e) => Err(range_error(cx, e)),
    }
}

fn r_clone_range(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let copy = read_range(cx, this, |r, _| *r)?;
    let id = host!(cx).ranges.insert(copy);
    let proto = proto_of(cx, Iface::Range);
    wrap_range(cx, id, proto)
}

fn r_detach(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    this_range(cx, this)?;
    Ok(Value::UNDEFINED)
}

fn r_delete_contents(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let id = this_range(cx, this)?;
    let result = {
        let h = host!(cx);
        let (doc, observers, iterators) = (&mut h.doc, &mut h.observers, &mut h.iterators);
        h.ranges
            .with_range(id, iterators, |range, hooks| range.delete_contents_with(doc, observers, hooks))
    };
    schedule_mutation_observers(cx);
    match result {
        Some(Err(e)) => Err(range_error(cx, e)),
        _ => Ok(Value::UNDEFINED),
    }
}

fn r_extract_contents(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let id = this_range(cx, this)?;
    let result = {
        let h = host!(cx);
        let (doc, observers, iterators) = (&mut h.doc, &mut h.observers, &mut h.iterators);
        h.ranges
            .with_range(id, iterators, |range, hooks| range.extract_contents_with(doc, observers, hooks))
    };
    schedule_mutation_observers(cx);
    match result {
        Some(Ok(f)) => Ok(wrap(cx, f)),
        Some(Err(e)) => Err(range_error(cx, e)),
        None => Ok(Value::NULL),
    }
}

fn r_clone_contents(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let id = this_range(cx, this)?;
    let result = {
        let h = host!(cx);
        match h.ranges.get(id).copied() {
            Some(r) => Some(r.clone_contents(&mut h.doc)),
            None => None,
        }
    };
    match result {
        Some(Ok(f)) => Ok(wrap(cx, f)),
        Some(Err(e)) => Err(range_error(cx, e)),
        None => Ok(Value::NULL),
    }
}

fn r_insert_node(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let id = this_range(cx, this)?;
    let node = arg_node(cx, &args, 0)?;
    let nodes: Vec<NodeId> = {
        let doc = &host!(cx).doc;
        if doc.kind(node) == NodeKind::DocumentFragment {
            doc.children(node).collect()
        } else {
            vec![node]
        }
    };
    let result = {
        let h = host!(cx);
        let (doc, observers, iterators) = (&mut h.doc, &mut h.observers, &mut h.iterators);
        h.ranges
            .with_range(id, iterators, |range, hooks| range.insert_node_with(doc, observers, hooks, node))
    };
    schedule_mutation_observers(cx);
    match result {
        Some(Err(e)) => Err(range_error(cx, e)),
        _ => {
            crate::script::after_insert(cx, &nodes)?;
            Ok(Value::UNDEFINED)
        }
    }
}

fn r_surround_contents(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let id = this_range(cx, this)?;
    let node = arg_node(cx, &args, 0)?;
    let result = {
        let h = host!(cx);
        let (doc, observers, iterators) = (&mut h.doc, &mut h.observers, &mut h.iterators);
        h.ranges.with_range(id, iterators, |range, hooks| {
            range.surround_contents_with(doc, observers, hooks, node)
        })
    };
    schedule_mutation_observers(cx);
    match result {
        Some(Err(e)) => Err(range_error(cx, e)),
        _ => Ok(Value::UNDEFINED),
    }
}

fn r_contextual_fragment(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let start = read_range(cx, this, |r, _| r.start_container())?;
    let markup = arg_string(cx, &args, 0)?;
    let context = {
        let h = host!(cx);
        match h.doc.kind(start) {
            NodeKind::Element => start,
            NodeKind::Text | NodeKind::Comment | NodeKind::ProcessingInstruction => h
                .doc
                .parent(start)
                .filter(|&p| h.doc.kind(p) == NodeKind::Element)
                .unwrap_or_else(|| h.doc.create_element(feather_dom::Namespace::Html, feather_dom::atom::BODY)),
            _ => h.doc.create_element(feather_dom::Namespace::Html, feather_dom::atom::BODY),
        }
    };
    let fragment = crate::dom::parse_fragment(cx, context, &markup)?;
    // Scripts in a contextual fragment may run when inserted.
    if let Some(h) = host_opt(cx) {
        let mut at = h.doc.first_child(fragment);
        while let Some(n) = at {
            h.started.remove(&n);
            at = next_in_tree(&h.doc, fragment, n);
        }
    }
    Ok(wrap(cx, fragment))
}

/// The nodes a range selects whose parents it does not (CSSOM View
/// 6.1): their boxes are the range's.
fn range_top_nodes(cx: &mut Cx<'_>, this: Value) -> JsResult<Vec<NodeId>> {
    let id = this_range(cx, this)?;
    let h = host!(cx);
    Ok(h.ranges
        .get(id)
        .and_then(|r| r.contained_top_level_nodes(&h.doc).ok())
        .unwrap_or_default())
}

fn r_rect(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let nodes = range_top_nodes(cx, this)?;
    crate::cssom::nodes_bounding_rect(cx, &nodes)
}

fn r_rects(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let nodes = range_top_nodes(cx, this)?;
    crate::cssom::nodes_client_rects(cx, &nodes)
}

pub(crate) static ABSTRACT_RANGE: Interface = Interface::new("AbstractRange", None);

static RANGE_ATTRS: &[crate::binding::Attr] = &[
    ro("startContainer", r_start_container),
    ro("startOffset", r_start_offset),
    ro("endContainer", r_end_container),
    ro("endOffset", r_end_offset),
    ro("collapsed", r_collapsed),
    ro("commonAncestorContainer", r_common),
];

pub(crate) static RANGE: Interface = Interface {
    ctor: Some(NativeSpec::constructor("Range", 0, range_ctor)),
    attrs: RANGE_ATTRS,
    methods: &[
        op!("setStart", 2, r_set_start),
        op!("setEnd", 2, r_set_end),
        op!("setStartBefore", 1, r_set_start_before),
        op!("setStartAfter", 1, r_set_start_after),
        op!("setEndBefore", 1, r_set_end_before),
        op!("setEndAfter", 1, r_set_end_after),
        op!("collapse", 0, r_collapse),
        op!("selectNode", 1, r_select_node),
        op!("selectNodeContents", 1, r_select_node_contents),
        op!("compareBoundaryPoints", 2, r_compare_boundary_points),
        op!("deleteContents", 0, r_delete_contents),
        op!("extractContents", 0, r_extract_contents),
        op!("cloneContents", 0, r_clone_contents),
        op!("insertNode", 1, r_insert_node),
        op!("surroundContents", 1, r_surround_contents),
        op!("cloneRange", 0, r_clone_range),
        op!("detach", 0, r_detach),
        op!("isPointInRange", 2, r_is_point_in_range),
        op!("comparePoint", 2, r_compare_point),
        op!("intersectsNode", 1, r_intersects_node),
        op!("toString", 0, r_to_string),
        op!("createContextualFragment", 1, r_contextual_fragment),
        op!("getBoundingClientRect", 0, r_rect),
        op!("getClientRects", 0, r_rects),
    ],
    consts: &[
        ("START_TO_START", 0.0),
        ("START_TO_END", 1.0),
        ("END_TO_END", 2.0),
        ("END_TO_START", 3.0),
    ],
    ..Interface::new("Range", Some(Iface::AbstractRange))
};

// ----- StaticRange -----

fn static_range_ctor(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    if !args.is_construct() {
        return Err(cx.type_error("Please use the 'new' operator"));
    }
    let init = args.get(cx, 0);
    let Some(o) = init.as_object() else {
        return Err(cx.type_error("Failed to construct 'StaticRange': parameter 1 is not of type 'StaticRangeInit'."));
    };
    let mut parts = [Value::UNDEFINED; 4];
    for (i, name) in ["startContainer", "startOffset", "endContainer", "endOffset"].iter().enumerate() {
        let v = cx.get_named(o, name)?;
        if v.is_undefined() {
            return Err(cx.type_error(&format!("Failed to construct 'StaticRange': required member {name} is undefined.")));
        }
        parts[i] = v;
    }
    for i in [0, 2] {
        let Some(n) = node_of(cx, parts[i]) else {
            return Err(cx.type_error("Failed to construct 'StaticRange': the container is not a Node."));
        };
        if host!(cx).doc.kind(n) == NodeKind::Doctype {
            return Err(dom_error(cx, "InvalidNodeTypeError", "The container is a DocumentType."));
        }
    }
    for i in [1, 3] {
        parts[i] = Value::from_u32(cx.to_uint32(parts[i])?);
    }
    let proto = proto_for_new(cx, &args, Iface::StaticRange)?;
    let object = cx.new_host_object(proto, word(TAG_PLAIN, 1), &parts);
    Ok(Value::object(object))
}

fn sr_part(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let which = args.captured(cx, 0).as_int().unwrap_or(0);
    let Some(o) = this.as_object().filter(|_| cx.host_data(this) == Some(word(TAG_PLAIN, 1))) else {
        return Err(cx.type_error("Illegal invocation"));
    };
    if which == 4 {
        let a = cx.host_slot(o, 0);
        let b = cx.host_slot(o, 1);
        let c = cx.host_slot(o, 2);
        let d = cx.host_slot(o, 3);
        return Ok(Value::boolean(a == c && b.as_number() == d.as_number()));
    }
    Ok(cx.host_slot(o, which as usize))
}

pub(crate) static STATIC_RANGE: Interface = Interface {
    ctor: Some(NativeSpec::constructor("StaticRange", 1, static_range_ctor)),
    ..Interface::new("StaticRange", Some(Iface::AbstractRange))
};

pub(crate) fn install_static_range(cx: &mut Cx<'_>) {
    static GET: NativeSpec = NativeSpec::function("", 0, sr_part);
    let Some(proto) = proto_of(cx, Iface::StaticRange).as_object() else {
        return;
    };
    for (i, name) in ["startContainer", "startOffset", "endContainer", "endOffset", "collapsed"]
        .iter()
        .enumerate()
    {
        let get = cx.native_function_with(&GET, &format!("get {name}"), &[Value::int(i as i32)]);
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

// ----- NodeIterator and TreeWalker -----

/// A node iterator's or tree walker's state.
#[derive(Clone)]
pub(crate) struct Traverser {
    pub wrapper: Option<ObjRef>,
    pub root: NodeId,
    pub what_to_show: u32,
    /// The walker's current node, or the iterator's reference node.
    pub current: NodeId,
    pub pointer_before: bool,
    pub iterator: bool,
    pub active: bool,
}

/// Every traverser; node iterators also adjust to removals.
#[derive(Default)]
pub(crate) struct Traversers {
    pub list: Vec<Option<Traverser>>,
    pub free: Vec<u32>,
}

impl Traversers {
    fn add(&mut self, t: Traverser) -> u32 {
        if let Some(slot) = self.free.pop() {
            self.list[slot as usize] = Some(t);
            slot
        } else {
            self.list.push(Some(t));
            (self.list.len() - 1) as u32
        }
    }
}

impl TreeHooks for Traversers {
    fn wants_tree_updates(&self) -> bool {
        self.list.iter().flatten().any(|t| t.iterator)
    }

    fn before_remove(&mut self, doc: &Document, _parent: NodeId, _index: u32, node: NodeId) {
        for t in self.list.iter_mut().flatten() {
            if !t.iterator || node == t.root || !is_inclusive_ancestor(doc, node, t.current) {
                continue;
            }
            if t.pointer_before {
                // The first following node inside root but outside node.
                let mut next = None;
                let mut at = node;
                loop {
                    if at == t.root {
                        break;
                    }
                    if let Some(s) = doc.next_sibling(at) {
                        next = Some(s);
                        break;
                    }
                    match doc.parent(at) {
                        Some(p) => at = p,
                        None => break,
                    }
                }
                if let Some(n) = next.filter(|&n| is_inclusive_ancestor(doc, t.root, n)) {
                    t.current = n;
                    continue;
                }
                t.pointer_before = false;
            }
            t.current = match doc.prev_sibling(node) {
                None => doc.parent(node).unwrap_or(t.root),
                Some(mut last) => {
                    while let Some(c) = doc.last_child(last) {
                        last = c;
                    }
                    last
                }
            };
        }
    }
}

const ACCEPT: u32 = 1;
const REJECT: u32 = 2;
const SKIP: u32 = 3;

fn this_traverser(cx: &mut Cx<'_>, this: Value, iterator: bool) -> JsResult<u32> {
    this_tagged(cx, this, if iterator { TAG_ITERATOR } else { TAG_WALKER })
}

fn traverser(cx: &mut Cx<'_>, slot: u32) -> JsResult<Traverser> {
    match host!(cx).iterators.list.get(slot as usize).cloned().flatten() {
        Some(t) => Ok(t),
        None => Err(cx.type_error("Illegal invocation")),
    }
}

fn update(cx: &mut Cx<'_>, slot: u32, f: impl FnOnce(&mut Traverser)) {
    if let Some(h) = host_opt(cx)
        && let Some(Some(t)) = h.iterators.list.get_mut(slot as usize)
    {
        f(t);
    }
}

/// DOM "filter": the node's verdict.
fn filter_node(cx: &mut Cx<'_>, slot: u32, node: NodeId) -> JsResult<u32> {
    let t = traverser(cx, slot)?;
    if t.active {
        return Err(dom_error(cx, "InvalidStateError", "The filter is already running."));
    }
    let n = {
        let h = host!(cx);
        match h.doc.kind(node) {
            NodeKind::Element => 1,
            NodeKind::Text => 3,
            NodeKind::ProcessingInstruction => 7,
            NodeKind::Comment => 8,
            NodeKind::Document => 9,
            NodeKind::Doctype => 10,
            NodeKind::DocumentFragment => 11,
        }
    };
    if t.what_to_show & (1u32 << (n - 1)) == 0 {
        return Ok(SKIP);
    }
    let filter = t.wrapper.map_or(Value::NULL, |w| cx.host_slot(w, 0));
    if filter.is_nullish() {
        return Ok(ACCEPT);
    }
    update(cx, slot, |t| t.active = true);
    let node_value = wrap(cx, node);
    let result = if cx.is_callable(filter) {
        cx.call(filter, Value::UNDEFINED, &[node_value])
    } else if let Some(o) = filter.as_object() {
        match cx.get_named(o, "acceptNode") {
            Ok(f) if cx.is_callable(f) => cx.call(f, filter, &[node_value]),
            Ok(_) => Err(cx.type_error("acceptNode is not a function")),
            Err(e) => Err(e),
        }
    } else {
        Ok(Value::int(1))
    };
    update(cx, slot, |t| t.active = false);
    let v = result?;
    Ok(cx.to_uint32(v)? & 0xFFFF)
}

fn make_traverser(cx: &mut Cx<'_>, args: &Args, iterator: bool) -> JsResult<Value> {
    let root = crate::dom::arg_node(cx, args, 0, if iterator { "createNodeIterator" } else { "createTreeWalker" })?;
    let show = args.get(cx, 1);
    let what_to_show = if show.is_undefined() { u32::MAX } else { cx.to_uint32(show)? };
    let filter = args.get(cx, 2);
    let filter = if filter.is_undefined() { Value::NULL } else { filter };
    let slot = host!(cx).iterators.add(Traverser {
        wrapper: None,
        root,
        what_to_show,
        current: root,
        pointer_before: true,
        iterator,
        active: false,
    });
    let (iface, tag) = if iterator { (Iface::NodeIterator, TAG_ITERATOR) } else { (Iface::TreeWalker, TAG_WALKER) };
    let proto = proto_of(cx, iface);
    let object = cx.new_host_object(proto, word(tag, slot), &[filter]);
    update(cx, slot, |t| t.wrapper = Some(object));
    Ok(Value::object(object))
}

pub(crate) fn create_node_iterator(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    make_traverser(cx, &args, true)
}

pub(crate) fn create_tree_walker(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    make_traverser(cx, &args, false)
}

fn t_root(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let iterator = args.captured(cx, 0).as_boolean().unwrap_or(false);
    let slot = this_traverser(cx, this, iterator)?;
    let t = traverser(cx, slot)?;
    Ok(wrap(cx, t.root))
}

fn t_show(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let iterator = args.captured(cx, 0).as_boolean().unwrap_or(false);
    let slot = this_traverser(cx, this, iterator)?;
    Ok(Value::from_u32(traverser(cx, slot)?.what_to_show))
}

fn t_filter(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let iterator = args.captured(cx, 0).as_boolean().unwrap_or(false);
    let slot = this_traverser(cx, this, iterator)?;
    let t = traverser(cx, slot)?;
    Ok(t.wrapper.map_or(Value::NULL, |w| cx.host_slot(w, 0)))
}

fn ni_reference(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let slot = this_traverser(cx, this, true)?;
    let t = traverser(cx, slot)?;
    Ok(wrap(cx, t.current))
}

fn ni_pointer(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let slot = this_traverser(cx, this, true)?;
    Ok(Value::boolean(traverser(cx, slot)?.pointer_before))
}

fn ni_traverse(cx: &mut Cx<'_>, this: Value, next: bool) -> JsResult<Value> {
    let slot = this_traverser(cx, this, true)?;
    let t = traverser(cx, slot)?;
    let mut node = t.current;
    let mut before = t.pointer_before;
    loop {
        let step = {
            let doc = &host!(cx).doc;
            if next {
                if before {
                    before = false;
                    Some(node)
                } else {
                    next_in_tree(doc, t.root, node)
                }
            } else if !before {
                before = true;
                Some(node)
            } else if node == t.root {
                None
            } else {
                previous_in_tree(doc, node)
            }
        };
        let Some(n) = step else {
            return Ok(Value::NULL);
        };
        node = n;
        if filter_node(cx, slot, node)? == ACCEPT {
            break;
        }
    }
    update(cx, slot, |t| {
        t.current = node;
        t.pointer_before = before;
    });
    Ok(wrap(cx, node))
}

fn ni_next(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    ni_traverse(cx, this, true)
}

fn ni_previous(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    ni_traverse(cx, this, false)
}

fn ni_detach(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    this_traverser(cx, this, true)?;
    Ok(Value::UNDEFINED)
}

pub(crate) static NODE_ITERATOR: Interface = Interface {
    attrs: &[
        ro("referenceNode", ni_reference),
        ro("pointerBeforeReferenceNode", ni_pointer),
    ],
    methods: &[
        op!("nextNode", 0, ni_next),
        op!("previousNode", 0, ni_previous),
        op!("detach", 0, ni_detach),
    ],
    ..Interface::new("NodeIterator", None)
};

fn tw_current(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let slot = this_traverser(cx, this, false)?;
    let t = traverser(cx, slot)?;
    Ok(wrap(cx, t.current))
}

fn tw_set_current(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let slot = this_traverser(cx, this, false)?;
    let node = crate::dom::arg_node(cx, &args, 0, "currentNode")?;
    update(cx, slot, |t| t.current = node);
    Ok(Value::UNDEFINED)
}

fn set_current(cx: &mut Cx<'_>, slot: u32, node: NodeId) -> Value {
    update(cx, slot, |t| t.current = node);
    wrap(cx, node)
}

fn tw_parent(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let slot = this_traverser(cx, this, false)?;
    let t = traverser(cx, slot)?;
    let mut node = Some(t.current);
    while let Some(n) = node {
        if n == t.root {
            break;
        }
        node = host!(cx).doc.parent(n);
        if let Some(p) = node
            && filter_node(cx, slot, p)? == ACCEPT
        {
            return Ok(set_current(cx, slot, p));
        }
    }
    Ok(Value::NULL)
}

fn tw_children(cx: &mut Cx<'_>, this: Value, first: bool) -> JsResult<Value> {
    let slot = this_traverser(cx, this, false)?;
    let t = traverser(cx, slot)?;
    let mut node = {
        let doc = &host!(cx).doc;
        if first { doc.first_child(t.current) } else { doc.last_child(t.current) }
    };
    while let Some(mut n) = node {
        let result = filter_node(cx, slot, n)?;
        if result == ACCEPT {
            return Ok(set_current(cx, slot, n));
        }
        if result == SKIP {
            let child = {
                let doc = &host!(cx).doc;
                if first { doc.first_child(n) } else { doc.last_child(n) }
            };
            if let Some(c) = child {
                node = Some(c);
                continue;
            }
        }
        loop {
            let doc = &host!(cx).doc;
            let sibling = if first { doc.next_sibling(n) } else { doc.prev_sibling(n) };
            if let Some(s) = sibling {
                node = Some(s);
                break;
            }
            let parent = doc.parent(n);
            match parent {
                None => return Ok(Value::NULL),
                Some(p) if p == t.root || p == t.current => return Ok(Value::NULL),
                Some(p) => n = p,
            }
        }
    }
    Ok(Value::NULL)
}

fn tw_first_child(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    tw_children(cx, this, true)
}

fn tw_last_child(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    tw_children(cx, this, false)
}

fn tw_siblings(cx: &mut Cx<'_>, this: Value, next: bool) -> JsResult<Value> {
    let slot = this_traverser(cx, this, false)?;
    let t = traverser(cx, slot)?;
    let mut node = t.current;
    if node == t.root {
        return Ok(Value::NULL);
    }
    loop {
        let mut sibling = {
            let doc = &host!(cx).doc;
            if next { doc.next_sibling(node) } else { doc.prev_sibling(node) }
        };
        while let Some(s) = sibling {
            node = s;
            let result = filter_node(cx, slot, node)?;
            if result == ACCEPT {
                return Ok(set_current(cx, slot, node));
            }
            let doc = &host!(cx).doc;
            sibling = if next { doc.first_child(node) } else { doc.last_child(node) };
            if result == REJECT || sibling.is_none() {
                sibling = if next { doc.next_sibling(node) } else { doc.prev_sibling(node) };
            }
        }
        let parent = host!(cx).doc.parent(node);
        match parent {
            None => return Ok(Value::NULL),
            Some(p) if p == t.root => return Ok(Value::NULL),
            Some(p) => {
                node = p;
                if filter_node(cx, slot, node)? == ACCEPT {
                    return Ok(Value::NULL);
                }
            }
        }
    }
}

fn tw_next_sibling(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    tw_siblings(cx, this, true)
}

fn tw_previous_sibling(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    tw_siblings(cx, this, false)
}

fn tw_previous_node(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let slot = this_traverser(cx, this, false)?;
    let t = traverser(cx, slot)?;
    let mut node = t.current;
    while node != t.root {
        let mut sibling = host!(cx).doc.prev_sibling(node);
        while let Some(s) = sibling {
            node = s;
            let mut result = filter_node(cx, slot, node)?;
            loop {
                let last = host!(cx).doc.last_child(node);
                match last {
                    Some(l) if result != REJECT => {
                        node = l;
                        result = filter_node(cx, slot, node)?;
                    }
                    _ => break,
                }
            }
            if result == ACCEPT {
                return Ok(set_current(cx, slot, node));
            }
            sibling = host!(cx).doc.prev_sibling(node);
        }
        let parent = host!(cx).doc.parent(node);
        if node == t.root {
            return Ok(Value::NULL);
        }
        let Some(p) = parent else {
            return Ok(Value::NULL);
        };
        node = p;
        if filter_node(cx, slot, node)? == ACCEPT {
            return Ok(set_current(cx, slot, node));
        }
    }
    Ok(Value::NULL)
}

fn tw_next_node(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let slot = this_traverser(cx, this, false)?;
    let t = traverser(cx, slot)?;
    let mut node = t.current;
    let mut result = ACCEPT;
    loop {
        loop {
            if result == REJECT {
                break;
            }
            let child = host!(cx).doc.first_child(node);
            let Some(c) = child else {
                break;
            };
            node = c;
            result = filter_node(cx, slot, node)?;
            if result == ACCEPT {
                return Ok(set_current(cx, slot, node));
            }
        }
        let following = {
            let doc = &host!(cx).doc;
            let mut temp = Some(node);
            let mut found = None;
            while let Some(n) = temp {
                if n == t.root {
                    break;
                }
                if let Some(s) = doc.next_sibling(n) {
                    found = Some(s);
                    break;
                }
                temp = doc.parent(n);
            }
            found
        };
        let Some(n) = following else {
            return Ok(Value::NULL);
        };
        node = n;
        result = filter_node(cx, slot, node)?;
        if result == ACCEPT {
            return Ok(set_current(cx, slot, node));
        }
    }
}

pub(crate) static TREE_WALKER: Interface = Interface {
    attrs: &[rw("currentNode", tw_current, tw_set_current)],
    methods: &[
        op!("parentNode", 0, tw_parent),
        op!("firstChild", 0, tw_first_child),
        op!("lastChild", 0, tw_last_child),
        op!("previousSibling", 0, tw_previous_sibling),
        op!("nextSibling", 0, tw_next_sibling),
        op!("previousNode", 0, tw_previous_node),
        op!("nextNode", 0, tw_next_node),
    ],
    ..Interface::new("TreeWalker", None)
};

pub(crate) static NODE_FILTER: Interface = Interface {
    consts: &[
        ("FILTER_ACCEPT", 1.0),
        ("FILTER_REJECT", 2.0),
        ("FILTER_SKIP", 3.0),
        ("SHOW_ALL", 4294967295.0),
        ("SHOW_ELEMENT", 1.0),
        ("SHOW_ATTRIBUTE", 2.0),
        ("SHOW_TEXT", 4.0),
        ("SHOW_CDATA_SECTION", 8.0),
        ("SHOW_ENTITY_REFERENCE", 16.0),
        ("SHOW_ENTITY", 32.0),
        ("SHOW_PROCESSING_INSTRUCTION", 64.0),
        ("SHOW_COMMENT", 128.0),
        ("SHOW_DOCUMENT", 256.0),
        ("SHOW_DOCUMENT_TYPE", 512.0),
        ("SHOW_DOCUMENT_FRAGMENT", 1024.0),
        ("SHOW_NOTATION", 2048.0),
    ],
    ..Interface::new("NodeFilter", None)
};

/// The shared getters of both traversers (`root`, `whatToShow`, `filter`).
pub(crate) fn install_traversers(cx: &mut Cx<'_>) {
    static ROOT: NativeSpec = NativeSpec::function("", 0, t_root);
    static SHOW: NativeSpec = NativeSpec::function("", 0, t_show);
    static FILTER: NativeSpec = NativeSpec::function("", 0, t_filter);
    for (iface, iterator) in [(Iface::NodeIterator, true), (Iface::TreeWalker, false)] {
        let Some(proto) = proto_of(cx, iface).as_object() else {
            continue;
        };
        for (name, spec) in [("root", &ROOT), ("whatToShow", &SHOW), ("filter", &FILTER)] {
            let get = cx.native_function_with(spec, &format!("get {name}"), &[Value::boolean(iterator)]);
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
}

// ----- AbortSignal glue (AbortSignal itself is in the prelude) -----

pub(crate) fn signal_aborted(cx: &mut Cx<'_>, signal: Value) -> JsResult<bool> {
    let Some(o) = signal.as_object() else {
        return Err(cx.type_error("Failed to read the 'signal' property: it is not an AbortSignal."));
    };
    let v = cx.get_named(o, "aborted")?;
    Ok(cx.to_boolean(v))
}

fn abort_remove(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let target = args.captured(cx, 0);
    let kind = args.captured(cx, 1);
    let callback = args.captured(cx, 2);
    let capture = args.captured(cx, 3).as_boolean().unwrap_or(false);
    let kind = cx.to_rust_string(kind)?;
    if let Some(key) = target_key(cx, target) {
        crate::event::remove_listener(cx, key, &kind, callback, capture);
    }
    Ok(Value::UNDEFINED)
}

static ABORT_REMOVE: NativeSpec = NativeSpec::function("", 0, abort_remove);

pub(crate) fn signal_remove_on_abort(
    cx: &mut Cx<'_>,
    signal: Value,
    key: TargetKey,
    kind: &str,
    callback: Value,
    capture: bool,
) -> JsResult<()> {
    let Some(o) = signal.as_object() else {
        return Ok(());
    };
    let mark = cx.roots_mark();
    let target = target_value(cx, key);
    cx.root(target);
    let kind_value = cx.string(kind);
    cx.root(kind_value);
    let f = cx.native_function_with(&ABORT_REMOVE, "", &[target, kind_value, callback, Value::boolean(capture)]);
    cx.root(Value::object(f));
    let add = cx.get_named(o, "addEventListener")?;
    let abort = cx.string("abort");
    let result = cx.call(add, signal, &[abort, Value::object(f)]);
    cx.reset_roots(mark);
    result.map(|_| ())
}

// ----- URL and URLSearchParams -----

pub(crate) struct UrlState {
    pub url: Url,
    pub wrapper: Option<ObjRef>,
}

pub(crate) struct ParamsState {
    pub params: UrlSearchParams,
    /// The URL slot it belongs to (its wrapper is kept by this one's).
    pub url: Option<u32>,
    pub wrapper: Option<ObjRef>,
}

fn url_error(cx: &mut Cx<'_>, input: &str) -> Thrown {
    cx.type_error(&format!("Failed to construct 'URL': Invalid URL '{input}'"))
}

fn parse_with_base(cx: &mut Cx<'_>, input: &str, base: Value) -> JsResult<Option<Url>> {
    if base.is_undefined() {
        return Ok(Url::parse(input, None).ok());
    }
    let base = cx.to_rust_string(base)?;
    let Ok(base) = Url::parse(&base, None) else {
        return Ok(None);
    };
    Ok(Url::parse(input, Some(&base)).ok())
}

fn make_url(cx: &mut Cx<'_>, url: Url, proto: Value) -> JsResult<Value> {
    let slot = {
        let h = host!(cx);
        h.urls.push(Some(UrlState { url, wrapper: None }));
        (h.urls.len() - 1) as u32
    };
    let object = cx.new_host_object(proto, word(TAG_URL, slot), &[Value::UNDEFINED]);
    if let Some(h) = host_opt(cx)
        && let Some(Some(s)) = h.urls.get_mut(slot as usize)
    {
        s.wrapper = Some(object);
    }
    Ok(Value::object(object))
}

fn url_ctor(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    if !args.is_construct() {
        return Err(cx.type_error("Failed to construct 'URL': Please use the 'new' operator"));
    }
    if args.is_empty() {
        return Err(cx.type_error("Failed to construct 'URL': 1 argument required, but only 0 present."));
    }
    let input = arg_string(cx, &args, 0)?;
    let base = args.get(cx, 1);
    let Some(url) = parse_with_base(cx, &input, base)? else {
        return Err(url_error(cx, &input));
    };
    let proto = proto_for_new(cx, &args, Iface::URL)?;
    make_url(cx, url, proto)
}

fn url_can_parse(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let input = arg_string(cx, &args, 0)?;
    let base = args.get(cx, 1);
    Ok(Value::boolean(parse_with_base(cx, &input, base)?.is_some()))
}

fn url_parse(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let input = arg_string(cx, &args, 0)?;
    let base = args.get(cx, 1);
    match parse_with_base(cx, &input, base)? {
        Some(url) => {
            let proto = proto_of(cx, Iface::URL);
            make_url(cx, url, proto)
        }
        None => Ok(Value::NULL),
    }
}

fn this_url(cx: &mut Cx<'_>, this: Value) -> JsResult<u32> {
    let slot = this_tagged(cx, this, TAG_URL)?;
    if host!(cx).urls.get(slot as usize).is_some_and(Option::is_some) {
        Ok(slot)
    } else {
        Err(cx.type_error("Illegal invocation"))
    }
}

fn url_part(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let which = args.captured(cx, 0).as_int().unwrap_or(0);
    let slot = this_url(cx, this)?;
    let text = {
        let h = host!(cx);
        let Some(Some(s)) = h.urls.get(slot as usize) else {
            return Ok(Value::UNDEFINED);
        };
        let u = &s.url;
        match which {
            0 => u.href().to_string(),
            1 => u.origin(),
            2 => u.protocol().to_string(),
            3 => u.username().to_string(),
            4 => u.password().to_string(),
            5 => u.host().to_string(),
            6 => u.hostname().to_string(),
            7 => u.port().to_string(),
            8 => u.pathname().to_string(),
            9 => u.search().to_string(),
            _ => u.hash().to_string(),
        }
    };
    Ok(cx.string(&text))
}

fn url_set_part(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let which = args.captured(cx, 0).as_int().unwrap_or(0);
    let slot = this_url(cx, this)?;
    let value = arg_string(cx, &args, 0)?;
    let failed = {
        let h = host!(cx);
        let Some(Some(s)) = h.urls.get_mut(slot as usize) else {
            return Ok(Value::UNDEFINED);
        };
        let u = &mut s.url;
        match which {
            0 => u.set_href(&value).is_err(),
            2 => {
                u.set_protocol(&value);
                false
            }
            3 => {
                u.set_username(&value);
                false
            }
            4 => {
                u.set_password(&value);
                false
            }
            5 => {
                u.set_host(&value);
                false
            }
            6 => {
                u.set_hostname(&value);
                false
            }
            7 => {
                u.set_port(&value);
                false
            }
            8 => {
                u.set_pathname(&value);
                false
            }
            9 => {
                u.set_search(&value);
                false
            }
            10 => {
                u.set_hash(&value);
                false
            }
            _ => false,
        }
    };
    if failed {
        return Err(cx.type_error(&format!("Failed to set the 'href' property on 'URL': Invalid URL '{value}'")));
    }
    if which == 0 || which == 9 {
        // The query changed: its URLSearchParams follows.
        if let Some(o) = this.as_object() {
            let params = cx.host_slot(o, 0);
            if let Ok(p) = this_tagged(cx, params, TAG_PARAMS) {
                let h = host!(cx);
                let fresh = h.urls.get(slot as usize).and_then(Option::as_ref).map(|s| UrlSearchParams::from_url(&s.url));
                if let (Some(fresh), Some(Some(ps))) = (fresh, h.params.get_mut(p as usize)) {
                    ps.params = fresh;
                }
            }
        }
    }
    Ok(Value::UNDEFINED)
}

fn url_search_params(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let slot = this_url(cx, this)?;
    let Some(o) = this.as_object() else {
        return Ok(Value::UNDEFINED);
    };
    let existing = cx.host_slot(o, 0);
    if existing.is_object() {
        return Ok(existing);
    }
    let params = {
        let h = host!(cx);
        h.urls
            .get(slot as usize)
            .and_then(Option::as_ref)
            .map(|s| UrlSearchParams::from_url(&s.url))
            .unwrap_or_default()
    };
    let proto = proto_of(cx, Iface::URLSearchParams);
    let p = make_params(cx, params, Some(slot), proto, this)?;
    cx.set_host_slot(o, 0, p);
    Ok(p)
}

fn url_to_json(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let slot = this_url(cx, this)?;
    let href = host!(cx).urls.get(slot as usize).and_then(Option::as_ref).map(|s| s.url.href().to_string()).unwrap_or_default();
    Ok(cx.string(&href))
}

pub(crate) static URL: Interface = Interface {
    ctor: Some(NativeSpec::constructor("URL", 1, url_ctor)),
    attrs: &[ro("searchParams", url_search_params)],
    methods: &[op!("toJSON", 0, url_to_json), op!("toString", 0, url_to_json)],
    statics: &[op!("canParse", 1, url_can_parse), op!("parse", 1, url_parse)],
    ..Interface::new("URL", None)
};

pub(crate) fn install_url(cx: &mut Cx<'_>) {
    static GET: NativeSpec = NativeSpec::function("", 0, url_part);
    static SET: NativeSpec = NativeSpec::function("", 1, url_set_part);
    let Some(proto) = proto_of(cx, Iface::URL).as_object() else {
        return;
    };
    let names = [
        "href", "origin", "protocol", "username", "password", "host", "hostname", "port", "pathname",
        "search", "hash",
    ];
    for (i, name) in names.iter().enumerate() {
        let get = cx.native_function_with(&GET, &format!("get {name}"), &[Value::int(i as i32)]);
        let set = if i == 1 {
            Value::UNDEFINED
        } else {
            Value::object(cx.native_function_with(&SET, &format!("set {name}"), &[Value::int(i as i32)]))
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

fn make_params(cx: &mut Cx<'_>, params: UrlSearchParams, url: Option<u32>, proto: Value, url_object: Value) -> JsResult<Value> {
    let slot = {
        let h = host!(cx);
        h.params.push(Some(ParamsState { params, url, wrapper: None }));
        (h.params.len() - 1) as u32
    };
    let object = cx.new_host_object(proto, word(TAG_PARAMS, slot), &[url_object]);
    if let Some(h) = host_opt(cx)
        && let Some(Some(s)) = h.params.get_mut(slot as usize)
    {
        s.wrapper = Some(object);
    }
    Ok(Value::object(object))
}

fn params_ctor(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    if !args.is_construct() {
        return Err(cx.type_error("Failed to construct 'URLSearchParams': Please use the 'new' operator"));
    }
    let init = args.get(cx, 0);
    let mut params = UrlSearchParams::new();
    if let Some(o) = init.as_object() {
        let iter_key = WellKnown::Iterator.key();
        let method = cx.get(o, iter_key, init)?;
        if !method.is_nullish() {
            // A sequence of pairs, through Array.from.
            let array_ctor = cx.intrinsic(Intrinsic::Array);
            let from = cx.get_named(array_ctor, "from")?;
            let list = cx.call(from, Value::object(array_ctor), &[init])?;
            let mark = cx.roots_mark();
            cx.root(list);
            let pairs = cx.list_from_array_like(list)?;
            for pair in pairs {
                if !pair.is_object() {
                    cx.reset_roots(mark);
                    return Err(cx.type_error("Failed to construct 'URLSearchParams': The provided value cannot be converted to a sequence."));
                }
                let items = cx.list_from_array_like(pair)?;
                if items.len() != 2 {
                    cx.reset_roots(mark);
                    return Err(cx.type_error("Failed to construct 'URLSearchParams': Sequence initializer must only contain pair elements"));
                }
                let name = cx.to_rust_string(items[0])?;
                let value = cx.to_rust_string(items[1])?;
                params.append(&name, &value);
            }
            cx.reset_roots(mark);
        } else {
            for key in cx.own_keys(o)? {
                let Some(prop) = cx.get_own_property(o, key)? else {
                    continue;
                };
                if prop.attrs() & feather_js::ATTR_ENUMERABLE == 0 {
                    continue;
                }
                let kv = cx.key_value(key);
                if kv.is_symbol() {
                    continue;
                }
                let name = cx.to_rust_string(kv)?;
                let v = cx.get(o, key, init)?;
                let value = cx.to_rust_string(v)?;
                params.set(&name, &value);
                // A record keeps the last value of each name in order.
            }
        }
    } else if !init.is_undefined() {
        let text = cx.to_rust_string(init)?;
        params = UrlSearchParams::parse(text.strip_prefix('?').unwrap_or(&text));
    }
    let proto = proto_for_new(cx, &args, Iface::URLSearchParams)?;
    make_params(cx, params, None, proto, Value::UNDEFINED)
}

fn this_params(cx: &mut Cx<'_>, this: Value) -> JsResult<u32> {
    let slot = this_tagged(cx, this, TAG_PARAMS)?;
    if host!(cx).params.get(slot as usize).is_some_and(Option::is_some) {
        Ok(slot)
    } else {
        Err(cx.type_error("Illegal invocation"))
    }
}

fn with_params<R>(cx: &mut Cx<'_>, slot: u32, f: impl FnOnce(&mut UrlSearchParams) -> R) -> Option<R> {
    let h = host_opt(cx)?;
    let state = h.params.get_mut(slot as usize)?.as_mut()?;
    let result = f(&mut state.params);
    // The update steps: the URL's query follows the list.
    if let Some(url_slot) = state.url {
        let params = &state.params;
        if let Some(Some(u)) = h.urls.get_mut(url_slot as usize) {
            params.update_url(&mut u.url);
        }
    }
    Some(result)
}

fn read_params<R>(cx: &mut Cx<'_>, slot: u32, f: impl FnOnce(&UrlSearchParams) -> R) -> Option<R> {
    let h = host_opt(cx)?;
    let state = h.params.get(slot as usize)?.as_ref()?;
    Some(f(&state.params))
}

fn p_append(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let slot = this_params(cx, this)?;
    let name = arg_string(cx, &args, 0)?;
    let value = arg_string(cx, &args, 1)?;
    with_params(cx, slot, |p| {
        p.append(&name, &value);
    });
    Ok(Value::UNDEFINED)
}

fn p_delete(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let slot = this_params(cx, this)?;
    let name = arg_string(cx, &args, 0)?;
    let value = args.get(cx, 1);
    let value = if value.is_undefined() { None } else { Some(cx.to_rust_string(value)?) };
    with_params(cx, slot, |p| p.delete(&name, value.as_deref()));
    Ok(Value::UNDEFINED)
}

fn p_get(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let slot = this_params(cx, this)?;
    let name = arg_string(cx, &args, 0)?;
    let v = read_params(cx, slot, |p| p.get(&name).map(str::to_string)).flatten();
    Ok(crate::util::string_or_null(cx, v.as_deref()))
}

fn p_get_all(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let slot = this_params(cx, this)?;
    let name = arg_string(cx, &args, 0)?;
    let all: Vec<String> = read_params(cx, slot, |p| p.get_all(&name).into_iter().map(str::to_string).collect()).unwrap_or_default();
    let values: Vec<Value> = all.iter().map(|s| cx.string(s)).collect();
    Ok(Value::object(cx.array_from(&values)))
}

fn p_has(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let slot = this_params(cx, this)?;
    let name = arg_string(cx, &args, 0)?;
    let value = args.get(cx, 1);
    let value = if value.is_undefined() { None } else { Some(cx.to_rust_string(value)?) };
    Ok(Value::boolean(read_params(cx, slot, |p| p.has(&name, value.as_deref())).unwrap_or(false)))
}

fn p_set(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let slot = this_params(cx, this)?;
    let name = arg_string(cx, &args, 0)?;
    let value = arg_string(cx, &args, 1)?;
    with_params(cx, slot, |p| p.set(&name, &value));
    Ok(Value::UNDEFINED)
}

fn p_sort(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let slot = this_params(cx, this)?;
    with_params(cx, slot, UrlSearchParams::sort);
    Ok(Value::UNDEFINED)
}

fn p_to_string(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let slot = this_params(cx, this)?;
    let s = read_params(cx, slot, UrlSearchParams::serialize).unwrap_or_default();
    Ok(cx.string(&s))
}

fn p_size(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let slot = this_params(cx, this)?;
    Ok(Value::from_usize(read_params(cx, slot, UrlSearchParams::size).unwrap_or(0)))
}

/// `entries()` / `keys()` / `values()`: an array iterator over a snapshot.
fn p_iterate(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let which = args.captured(cx, 0).as_int().unwrap_or(0);
    let slot = this_params(cx, this)?;
    let pairs: Vec<(String, String)> = read_params(cx, slot, |p| {
        p.entries().map(|(a, b)| (a.to_string(), b.to_string())).collect()
    })
    .unwrap_or_default();
    let mark = cx.roots_mark();
    let mut values = Vec::with_capacity(pairs.len());
    for (k, v) in pairs {
        let item = match which {
            1 => cx.string(&k),
            2 => cx.string(&v),
            _ => {
                let a = cx.string(&k);
                cx.root(a);
                let b = cx.string(&v);
                cx.root(b);
                Value::object(cx.array_from(&[a, b]))
            }
        };
        cx.root(item);
        values.push(item);
    }
    let array = cx.array_from(&values);
    cx.root(Value::object(array));
    let values_fn = Value::object(cx.intrinsic(Intrinsic::ArrayProtoValues));
    let result = cx.call(values_fn, Value::object(array), &[]);
    cx.reset_roots(mark);
    result
}

fn p_for_each(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let slot = this_params(cx, this)?;
    let callback = args.get(cx, 0);
    if !cx.is_callable(callback) {
        return Err(cx.type_error("Failed to execute 'forEach' on 'URLSearchParams': parameter 1 is not a function."));
    }
    let this_arg = args.get(cx, 1);
    let mut i = 0usize;
    loop {
        let pair = read_params(cx, slot, |p| p.entries().nth(i).map(|(a, b)| (a.to_string(), b.to_string()))).flatten();
        let Some((k, v)) = pair else {
            break;
        };
        let mark = cx.roots_mark();
        let kv = cx.string(&k);
        cx.root(kv);
        let vv = cx.string(&v);
        cx.root(vv);
        let r = cx.call(callback, this_arg, &[vv, kv, this]);
        cx.reset_roots(mark);
        r?;
        i += 1;
    }
    Ok(Value::UNDEFINED)
}

pub(crate) static URL_SEARCH_PARAMS: Interface = Interface {
    ctor: Some(NativeSpec::constructor("URLSearchParams", 0, params_ctor)),
    attrs: &[ro("size", p_size)],
    methods: &[
        op!("append", 2, p_append),
        op!("delete", 1, p_delete),
        op!("get", 1, p_get),
        op!("getAll", 1, p_get_all),
        op!("has", 1, p_has),
        op!("set", 2, p_set),
        op!("sort", 0, p_sort),
        op!("toString", 0, p_to_string),
        op!("forEach", 1, p_for_each),
    ],
    ..Interface::new("URLSearchParams", None)
};

pub(crate) fn install_params(cx: &mut Cx<'_>) {
    static ITER: NativeSpec = NativeSpec::function("", 0, p_iterate);
    let Some(proto) = proto_of(cx, Iface::URLSearchParams).as_object() else {
        return;
    };
    let mut entries = Value::UNDEFINED;
    for (i, name) in ["entries", "keys", "values"].iter().enumerate() {
        let f = cx.native_function_with(&ITER, name, &[Value::int(i as i32)]);
        cx.define_value(proto, name, Value::object(f), feather_js::ATTR_HIDDEN);
        if i == 0 {
            entries = Value::object(f);
        }
    }
    let key = WellKnown::Iterator.key();
    let _ = cx.define_own_property(
        proto,
        key,
        &feather_js::Descriptor {
            value: Some(entries),
            writable: Some(true),
            enumerable: Some(false),
            configurable: Some(true),
            ..feather_js::Descriptor::default()
        },
    );
}
