//! Collections: `NodeList`, `HTMLCollection` and its kin, `NamedNodeMap`,
//! `DOMTokenList`, `DOMStringMap`, `CSSStyleDeclaration`, `Storage`, and
//! `Attr` objects.
//!
//! A collection is a host object (its state in [`HostState::collections`])
//! behind a proxy whose native handler gives it indexed and named
//! properties; methods on the prototype find the host object through the
//! proxy. Live lists are recomputed when the document's mutation epoch
//! moves, so a loop over `list[i]` costs one walk, not one per index.

use feather_dom::{Document, Namespace, NodeId, NodeKind, QuirksMode, atom};
use feather_js::{Args, Cx, Descriptor, JsResult, NativeSpec, ObjRef, PropKey, Value};

use crate::binding::{op, 
    Iface, Interface, host, host_object, host_opt, proto_of, ro, rw, this_tagged, wrap,
    wrap_opt,
};
use crate::host::{HostState, TAG_ATTR, TAG_COLLECTION, split, word};
use crate::util::{arg_string, dom_error, next_in_tree, nullable_string, string_or_null};

/// What a collection shows.
#[derive(Clone, Debug)]
pub(crate) enum CollectionKind {
    ChildNodes,
    Children,
    TagName(String),
    TagNameNs(Option<String>, String),
    ClassName(String),
    /// `getElementsByName`.
    Name(String),
    /// `document.images`, `links`, `forms`, `scripts`, `embeds`, `plugins`,
    /// `anchors`, `applets`.
    DocumentList(u8),
    Static(Vec<NodeId>),
    Attributes,
    /// The tokens of a content attribute.
    TokenList(String),
    Style,
    Dataset,
    /// `localStorage` (true) or `sessionStorage`.
    Storage(bool),
    Options,
    FormElements,
    TableRows,
    TableBodies,
    RowCells,
    SelectedOptions,
    MapAreas,
    /// `getComputedStyle(element, pseudo)` (a `cssom::Pseudo` code).
    Computed(u8),
    /// A CSS rule's declarations (`rule.style`): a block of `sheets`.
    Block(u32),
}

impl CollectionKind {
    fn code(&self) -> u8 {
        match self {
            CollectionKind::ChildNodes => 0,
            CollectionKind::Children => 1,
            CollectionKind::TagName(_) => 2,
            CollectionKind::TagNameNs(..) => 3,
            CollectionKind::ClassName(_) => 4,
            CollectionKind::Name(_) => 5,
            CollectionKind::DocumentList(_) => 6,
            CollectionKind::Static(_) => 7,
            CollectionKind::Attributes => 8,
            CollectionKind::TokenList(_) => 9,
            CollectionKind::Style => 10,
            CollectionKind::Dataset => 11,
            CollectionKind::Storage(_) => 12,
            CollectionKind::Options => 13,
            CollectionKind::FormElements => 14,
            CollectionKind::TableRows => 15,
            CollectionKind::TableBodies => 16,
            CollectionKind::RowCells => 17,
            CollectionKind::SelectedOptions => 18,
            CollectionKind::MapAreas => 19,
            CollectionKind::Computed(_) => 20,
            CollectionKind::Block(_) => 21,
        }
    }

    /// Whether the collection is an `HTMLCollection` (named properties by
    /// id and name).
    fn is_html_collection(&self) -> bool {
        matches!(
            self,
            CollectionKind::Children
                | CollectionKind::TagName(_)
                | CollectionKind::TagNameNs(..)
                | CollectionKind::ClassName(_)
                | CollectionKind::DocumentList(_)
                | CollectionKind::Options
                | CollectionKind::FormElements
                | CollectionKind::TableRows
                | CollectionKind::TableBodies
                | CollectionKind::RowCells
                | CollectionKind::SelectedOptions
                | CollectionKind::MapAreas
        )
    }
}

pub(crate) struct Collection {
    pub kind: CollectionKind,
    pub root: NodeId,
    /// The object script sees (the proxy, or the host object itself); the
    /// collection lives as long as it does.
    pub proxy: Option<ObjRef>,
    cache: Option<(u64, Vec<NodeId>)>,
}

impl Collection {
    pub(crate) fn new(kind: CollectionKind, root: NodeId) -> Collection {
        Collection {
            kind,
            root,
            proxy: None,
            cache: None,
        }
    }
}

// ----- making collections -----

/// A live collection of `kind` at `root`, the same object each time for
/// the same (kind, root, key).
pub(crate) fn live(
    cx: &mut Cx<'_>,
    kind: CollectionKind,
    root: NodeId,
    key: u32,
    iface: Iface,
) -> JsResult<Value> {
    let cache_key = (kind.code(), root.get(), key);
    let existing = {
        let h = host!(cx);
        h.collection_cache.get(&cache_key).and_then(|&slot| {
            h.collections
                .get(slot as usize)
                .and_then(Option::as_ref)
                .and_then(|c| c.proxy)
        })
    };
    if let Some(object) = existing {
        return Ok(Value::object(object));
    }
    let slot = host!(cx).add_collection(Collection::new(kind, root));
    let value = finish_new(cx, slot, iface)?;
    host!(cx).collection_cache.insert(cache_key, slot);
    Ok(value)
}

/// Makes the objects of the collection in `slot`.
pub(crate) fn finish_new(cx: &mut Cx<'_>, slot: u32, iface: Iface) -> JsResult<Value> {
    let (proxied, handler) = {
        let h = host!(cx);
        let kind = h
            .collections
            .get(slot as usize)
            .and_then(Option::as_ref)
            .map(|c| c.kind.clone());
        (
            !matches!(kind, Some(CollectionKind::Style | CollectionKind::Computed(_) | CollectionKind::Block(_)) | None),
            h.realm.collection_handler,
        )
    };
    let proto = proto_of(cx, iface);
    let target = cx.new_host_object(proto, word(TAG_COLLECTION, slot), &[]);
    let object = match (proxied, handler.as_object()) {
        (true, Some(handler)) => {
            let mark = cx.roots_mark();
            cx.root(Value::object(target));
            let p = cx.new_proxy(target, handler);
            cx.reset_roots(mark);
            p
        }
        _ => target,
    };
    if let Some(h) = host_opt(cx)
        && let Some(Some(c)) = h.collections.get_mut(slot as usize)
    {
        c.proxy = Some(object);
    }
    Ok(Value::object(object))
}

/// A static `NodeList` of `nodes`.
pub(crate) fn new_static(cx: &mut Cx<'_>, nodes: Vec<NodeId>, iface: Iface) -> JsResult<Value> {
    let root = host!(cx).doc.root();
    let slot = host!(cx).add_collection(Collection::new(CollectionKind::Static(nodes), root));
    finish_new(cx, slot, iface)
}

/// `element.classList`, `relList`, ...: the token list of `attr`.
pub(crate) fn token_list(cx: &mut Cx<'_>, element: NodeId, attr: &str) -> JsResult<Value> {
    let key = match attr {
        "class" => 0,
        "rel" => 1,
        "sandbox" => 2,
        "sizes" => 3,
        "for" => 4,
        "headers" => 5,
        "ping" => 6,
        _ => 7,
    };
    live(
        cx,
        CollectionKind::TokenList(attr.to_string()),
        element,
        key,
        Iface::DOMTokenList,
    )
}

// ----- contents -----

fn element_children(doc: &Document, node: NodeId) -> impl Iterator<Item = NodeId> + '_ {
    doc.children(node).filter(move |&c| doc.kind(c) == NodeKind::Element)
}

fn descendants(doc: &Document, root: NodeId, mut keep: impl FnMut(NodeId) -> bool) -> Vec<NodeId> {
    let mut out = Vec::new();
    let mut at = doc.first_child(root);
    while let Some(n) = at {
        if doc.kind(n) == NodeKind::Element && keep(n) {
            out.push(n);
        }
        at = next_in_tree(doc, root, n);
    }
    out
}

fn local_name(doc: &Document, element: NodeId) -> &str {
    doc.element_name(element).map_or("", |n| doc.atom_str(n.local))
}

fn is_html(doc: &Document, element: NodeId) -> bool {
    doc.known_namespace(element) == Some(Namespace::Html)
}

fn html_named(doc: &Document, element: NodeId, names: &[&str]) -> bool {
    is_html(doc, element) && names.contains(&local_name(doc, element))
}

pub(crate) fn split_tokens(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for t in text.split(['\t', '\n', '\x0C', '\r', ' ']) {
        if !t.is_empty() && !out.iter().any(|o| o == t) {
            out.push(t.to_string());
        }
    }
    out
}

fn compute(h: &HostState, kind: &CollectionKind, root: NodeId) -> Vec<NodeId> {
    let doc = &h.doc;
    match kind {
        CollectionKind::ChildNodes => doc.children(root).collect(),
        CollectionKind::Children => element_children(doc, root).collect(),
        CollectionKind::TagName(name) => {
            if name == "*" {
                return descendants(doc, root, |_| true);
            }
            let lower = name.to_ascii_lowercase();
            descendants(doc, root, |e| {
                let q = qualified(h, e);
                if is_html(doc, e) && !h.xml_document {
                    q == lower
                } else {
                    q == *name
                }
            })
        }
        CollectionKind::TagNameNs(ns, local) => descendants(doc, root, |e| {
            let ns_ok = match ns.as_deref() {
                Some("*") => true,
                other => doc.namespace_uri(e) == other,
            };
            ns_ok && (local == "*" || local_name(doc, e) == local)
        }),
        CollectionKind::ClassName(names) => {
            let wanted = split_tokens(names);
            if wanted.is_empty() {
                return Vec::new();
            }
            let quirks = doc.quirks_mode() == QuirksMode::Quirks;
            descendants(doc, root, |e| {
                let classes = split_tokens(doc.attribute(e, atom::CLASS).unwrap_or(""));
                wanted.iter().all(|w| {
                    classes
                        .iter()
                        .any(|c| if quirks { c.eq_ignore_ascii_case(w) } else { c == w })
                })
            })
        }
        CollectionKind::Name(name) => descendants(doc, root, |e| {
            is_html(doc, e) && doc.attribute(e, atom::NAME) == Some(name.as_str())
        }),
        CollectionKind::DocumentList(which) => descendants(doc, root, |e| match which {
            0 => html_named(doc, e, &["img"]),
            1 => html_named(doc, e, &["a", "area"]) && doc.has_attribute(e, atom::HREF),
            2 => html_named(doc, e, &["form"]),
            3 => html_named(doc, e, &["script"]),
            4 | 5 => html_named(doc, e, &["embed"]),
            6 => html_named(doc, e, &["a"]) && doc.has_attribute(e, atom::NAME),
            _ => false,
        }),
        CollectionKind::Static(nodes) => nodes.clone(),
        CollectionKind::Options => {
            if html_named(doc, root, &["datalist"]) {
                return descendants(doc, root, |e| html_named(doc, e, &["option"]));
            }
            feather_forms::select_options(doc, root)
        }
        CollectionKind::SelectedOptions => compute(h, &CollectionKind::Options, root)
            .into_iter()
            .filter(|&o| crate::elements::option_selected(h, o))
            .collect(),
        CollectionKind::FormElements => descendants(doc, root, |e| {
            html_named(
                doc,
                e,
                &["button", "fieldset", "input", "object", "output", "select", "textarea"],
            ) && !(local_name(doc, e) == "input"
                && doc
                    .attribute(e, atom::TYPE)
                    .is_some_and(|t| t.eq_ignore_ascii_case("image")))
        }),
        CollectionKind::TableRows => {
            let mut out = Vec::new();
            let sections: Vec<NodeId> = element_children(doc, root).collect();
            for &s in sections.iter().filter(|&&s| html_named(doc, s, &["thead"])) {
                out.extend(element_children(doc, s).filter(|&r| html_named(doc, r, &["tr"])));
            }
            for &s in &sections {
                if html_named(doc, s, &["tr"]) {
                    out.push(s);
                } else if html_named(doc, s, &["tbody"]) {
                    out.extend(element_children(doc, s).filter(|&r| html_named(doc, r, &["tr"])));
                }
            }
            for &s in sections.iter().filter(|&&s| html_named(doc, s, &["tfoot"])) {
                out.extend(element_children(doc, s).filter(|&r| html_named(doc, r, &["tr"])));
            }
            if html_named(doc, root, &["thead", "tbody", "tfoot"]) {
                return element_children(doc, root).filter(|&r| html_named(doc, r, &["tr"])).collect();
            }
            out
        }
        CollectionKind::TableBodies => element_children(doc, root)
            .filter(|&c| html_named(doc, c, &["tbody"]))
            .collect(),
        CollectionKind::RowCells => element_children(doc, root)
            .filter(|&c| html_named(doc, c, &["td", "th"]))
            .collect(),
        CollectionKind::MapAreas => descendants(doc, root, |e| html_named(doc, e, &["area"])),
        CollectionKind::Attributes
        | CollectionKind::TokenList(_)
        | CollectionKind::Style
        | CollectionKind::Computed(_)
        | CollectionKind::Block(_)
        | CollectionKind::Dataset
        | CollectionKind::Storage(_) => Vec::new(),
    }
}

fn qualified(h: &HostState, element: NodeId) -> String {
    let doc = &h.doc;
    let local = local_name(doc, element);
    match doc.element_prefix(element) {
        Some(p) if !p.is_empty() => format!("{p}:{local}"),
        _ => local.to_string(),
    }
}

/// The nodes of a node collection, recomputed if the tree changed.
fn nodes(h: &mut HostState, slot: u32) -> Vec<NodeId> {
    let epoch = h.doc.mutation_epoch();
    let Some(Some(c)) = h.collections.get(slot as usize) else {
        return Vec::new();
    };
    if let Some((e, list)) = &c.cache
        && *e == epoch
    {
        return list.clone();
    }
    let (kind, root) = (c.kind.clone(), c.root);
    let list = compute(h, &kind, root);
    if let Some(Some(c)) = h.collections.get_mut(slot as usize) {
        c.cache = Some((epoch, list.clone()));
    }
    list
}

/// The node at `index` without copying the list when it is cached.
fn node_at(h: &mut HostState, slot: u32, index: usize) -> Option<NodeId> {
    let epoch = h.doc.mutation_epoch();
    if let Some(Some(c)) = h.collections.get(slot as usize)
        && let Some((e, list)) = &c.cache
        && *e == epoch
    {
        return list.get(index).copied();
    }
    nodes(h, slot).get(index).copied()
}

fn node_count(h: &mut HostState, slot: u32) -> usize {
    let epoch = h.doc.mutation_epoch();
    if let Some(Some(c)) = h.collections.get(slot as usize)
        && let Some((e, list)) = &c.cache
        && *e == epoch
    {
        return list.len();
    }
    nodes(h, slot).len()
}

fn kind_of(h: &HostState, slot: u32) -> Option<(CollectionKind, NodeId)> {
    h.collections
        .get(slot as usize)
        .and_then(Option::as_ref)
        .map(|c| (c.kind.clone(), c.root))
}

/// The number of indexed properties.
fn length(h: &mut HostState, slot: u32) -> usize {
    match kind_of(h, slot) {
        Some((CollectionKind::Attributes, root)) => h.doc.attributes(root).len(),
        Some((CollectionKind::TokenList(attr), root)) => tokens(h, root, &attr).len(),
        Some((CollectionKind::Style, root)) => style_declarations(h, root).len(),
        Some((CollectionKind::Block(b), _)) => crate::sheets::block_decls(h, b).len(),
        Some((CollectionKind::Computed(p), root)) => {
            if h.doc.is_connected(root) {
                crate::cssom::listed(crate::cssom::Pseudo::from_code(p)).len()
            } else {
                0
            }
        }
        Some((CollectionKind::Dataset, _)) => 0,
        Some((CollectionKind::Storage(local), _)) => crate::storage::len(h, local),
        Some(_) => node_count(h, slot),
        None => 0,
    }
}

fn indexed_value(cx: &mut Cx<'_>, slot: u32, index: usize) -> JsResult<Option<Value>> {
    let kind = match kind_of(host!(cx), slot) {
        Some(k) => k,
        None => return Ok(None),
    };
    match kind {
        (CollectionKind::Attributes, root) => {
            if index < host!(cx).doc.attributes(root).len() {
                Ok(Some(attr_wrapper(cx, root, index)?))
            } else {
                Ok(None)
            }
        }
        (CollectionKind::TokenList(attr), root) => {
            let t = tokens(host!(cx), root, &attr).get(index).cloned();
            Ok(t.map(|t| cx.string(&t)))
        }
        (CollectionKind::Style, root) => {
            let t = style_declarations(host!(cx), root).get(index).map(|d| d.0.clone());
            Ok(t.map(|t| cx.string(&t)))
        }
        (CollectionKind::Block(b), _) => {
            let t = crate::sheets::block_decls(host!(cx), b).get(index).map(|d| d.0.clone());
            Ok(t.map(|t| cx.string(&t)))
        }
        (CollectionKind::Computed(p), root) => {
            let connected = host!(cx).doc.is_connected(root);
            let t = crate::cssom::listed(crate::cssom::Pseudo::from_code(p))
                .get(index)
                .copied()
                .filter(|_| connected);
            Ok(t.map(|t| cx.string(t)))
        }
        (CollectionKind::Dataset | CollectionKind::Storage(_), _) => Ok(None),
        _ => {
            let node = node_at(host!(cx), slot, index);
            Ok(node.map(|n| wrap(cx, n)))
        }
    }
}

/// The supported property names, for `ownKeys`.
fn named_keys(h: &mut HostState, slot: u32) -> Vec<String> {
    let Some((kind, root)) = kind_of(h, slot) else {
        return Vec::new();
    };
    match kind {
        CollectionKind::Attributes => crate::dom::attribute_names(&h.doc, root),
        CollectionKind::Dataset => h
            .doc
            .attributes(root)
            .iter()
            .filter_map(|a| {
                let name = h.doc.atom_str(a.name);
                let rest = name.strip_prefix("data-")?;
                if a.ns != feather_dom::AttrNamespace::None {
                    return None;
                }
                Some(camel_from_data(rest))
            })
            .collect(),
        CollectionKind::Storage(local) => crate::storage::keys(h, local),
        k if k.is_html_collection() => {
            let list = nodes(h, slot);
            let doc = &h.doc;
            let mut out: Vec<String> = Vec::new();
            for e in list {
                if let Some(id) = doc.attribute(e, atom::ID).filter(|s| !s.is_empty())
                    && !out.iter().any(|o| o == id)
                {
                    out.push(id.to_string());
                }
                if is_html(doc, e)
                    && let Some(n) = doc.attribute(e, atom::NAME).filter(|s| !s.is_empty())
                    && !out.iter().any(|o| o == n)
                {
                    out.push(n.to_string());
                }
            }
            out
        }
        _ => Vec::new(),
    }
}

/// A named property's value, if the collection has one by that name.
fn named_value(cx: &mut Cx<'_>, slot: u32, name: &str) -> JsResult<Option<Value>> {
    let Some((kind, root)) = kind_of(host!(cx), slot) else {
        return Ok(None);
    };
    match kind {
        CollectionKind::Attributes => {
            let index = {
                let h = host!(cx);
                let lookup = if is_html(&h.doc, root) && !h.xml_document {
                    name.to_ascii_lowercase()
                } else {
                    name.to_string()
                };
                crate::dom::find_attribute(&h.doc, root, &lookup)
            };
            match index {
                Some(i) => Ok(Some(attr_wrapper(cx, root, i)?)),
                None => Ok(None),
            }
        }
        CollectionKind::Dataset => {
            let value = {
                let h = host!(cx);
                let attr = data_from_camel(name);
                match attr {
                    Some(a) => h.doc.lookup_atom(&a).and_then(|atom| h.doc.attribute(root, atom)).map(str::to_string),
                    None => None,
                }
            };
            Ok(value.map(|v| cx.string(&v)))
        }
        CollectionKind::Storage(local) => {
            let value = crate::storage::get(host!(cx), local, name);
            Ok(value.map(|v| cx.string(&v)))
        }
        k if k.is_html_collection() => {
            let found = named_item(host!(cx), slot, name);
            Ok(found.map(|n| wrap(cx, n)))
        }
        _ => Ok(None),
    }
}

fn named_item(h: &mut HostState, slot: u32, name: &str) -> Option<NodeId> {
    if name.is_empty() {
        return None;
    }
    let list = nodes(h, slot);
    let doc = &h.doc;
    list.into_iter().find(|&e| {
        doc.attribute(e, atom::ID) == Some(name)
            || (is_html(doc, e) && doc.attribute(e, atom::NAME) == Some(name))
    })
}

// ----- the proxy handler -----

fn target_slot(cx: &Cx<'_>, target: Value) -> Option<u32> {
    let data = cx.host_data(target)?;
    let (tag, id) = split(data);
    (tag == TAG_COLLECTION).then_some(id)
}

fn key_string(cx: &mut Cx<'_>, key: PropKey) -> Option<String> {
    match key {
        PropKey::Index(i) => Some(i.to_string()),
        PropKey::Key(_) => {
            let v = cx.key_value(key);
            v.as_string().map(|s| cx.string_lossy(s))
        }
    }
}

/// Whether a name is shadowed by the object or its prototypes (the named
/// property visibility algorithm, roughly).
fn shadowed(cx: &mut Cx<'_>, target: ObjRef, key: PropKey) -> JsResult<bool> {
    cx.has_property(target, key)
}

fn is_indexed(kind: &CollectionKind) -> bool {
    !matches!(kind, CollectionKind::Dataset | CollectionKind::Storage(_))
}

fn trap_get(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let target = args.get(cx, 0);
    let key_value = args.get(cx, 1);
    let receiver = args.get(cx, 2);
    let Some(t) = target.as_object() else {
        return Ok(Value::UNDEFINED);
    };
    let key = cx.to_property_key(key_value)?;
    if let Some(slot) = target_slot(cx, target) {
        let kind = kind_of(host!(cx), slot).map(|k| k.0);
        if let Some(kind) = kind {
            if let PropKey::Index(i) = key
                && is_indexed(&kind)
            {
                return Ok(indexed_value(cx, slot, i as usize)?.unwrap_or(Value::UNDEFINED));
            }
            if !key_value.is_symbol()
                && has_named(&kind)
                && !shadowed(cx, t, key)?
                && let Some(name) = key_string(cx, key)
                && let Some(v) = named_value(cx, slot, &name)?
            {
                return Ok(v);
            }
        }
    }
    cx.get(t, key, receiver)
}

fn trap_set(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let target = args.get(cx, 0);
    let key_value = args.get(cx, 1);
    let value = args.get(cx, 2);
    let receiver = args.get(cx, 3);
    let Some(t) = target.as_object() else {
        return Ok(Value::FALSE);
    };
    let key = cx.to_property_key(key_value)?;
    if let Some(slot) = target_slot(cx, target)
        && let Some((kind, root)) = kind_of(host!(cx), slot)
    {
        match kind {
            CollectionKind::Dataset if !key_value.is_symbol() => {
                let name = key_string(cx, key).unwrap_or_default();
                let text = cx.to_rust_string(value)?;
                dataset_set(cx, root, &name, &text)?;
                return Ok(Value::TRUE);
            }
            CollectionKind::Storage(local) if !key_value.is_symbol() => {
                if !shadowed(cx, t, key)? {
                    let name = key_string(cx, key).unwrap_or_default();
                    let text = cx.to_rust_string(value)?;
                    storage_set(cx, local, &name, &text)?;
                    return Ok(Value::TRUE);
                }
            }
            CollectionKind::Options if matches!(key, PropKey::Index(_)) => {
                // `select.options[i] = option` is not supported; ignore.
                return Ok(Value::TRUE);
            }
            k if is_indexed(&k) && matches!(key, PropKey::Index(_)) => {
                return Ok(Value::FALSE);
            }
            _ => {}
        }
    }
    let ok = cx.set(t, key, value, receiver)?;
    Ok(Value::boolean(ok))
}

fn trap_has(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let target = args.get(cx, 0);
    let key_value = args.get(cx, 1);
    let Some(t) = target.as_object() else {
        return Ok(Value::FALSE);
    };
    let key = cx.to_property_key(key_value)?;
    if let Some(slot) = target_slot(cx, target)
        && let Some((kind, _)) = kind_of(host!(cx), slot)
    {
        if let PropKey::Index(i) = key
            && is_indexed(&kind)
        {
            let len = length(host!(cx), slot);
            return Ok(Value::boolean((i as usize) < len));
        }
        if !key_value.is_symbol() && has_named(&kind) {
            let name = key_string(cx, key).unwrap_or_default();
            if named_value(cx, slot, &name)?.is_some() {
                return Ok(Value::TRUE);
            }
        }
    }
    Ok(Value::boolean(cx.has_property(t, key)?))
}

fn has_named(kind: &CollectionKind) -> bool {
    kind.is_html_collection()
        || matches!(
            kind,
            CollectionKind::Attributes | CollectionKind::Dataset | CollectionKind::Storage(_)
        )
}

fn trap_delete(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let target = args.get(cx, 0);
    let key_value = args.get(cx, 1);
    let Some(t) = target.as_object() else {
        return Ok(Value::FALSE);
    };
    let key = cx.to_property_key(key_value)?;
    if let Some(slot) = target_slot(cx, target)
        && let Some((kind, root)) = kind_of(host!(cx), slot)
    {
        if let PropKey::Index(i) = key
            && is_indexed(&kind)
        {
            let len = length(host!(cx), slot);
            return Ok(Value::boolean((i as usize) >= len));
        }
        if !key_value.is_symbol() {
            let name = key_string(cx, key).unwrap_or_default();
            match kind {
                CollectionKind::Dataset => {
                    let removed = if let Some(attr) = data_from_camel(&name) {
                        let h = host!(cx);
                        if let Some(atom) = h.doc.lookup_atom(&attr) {
                            let old = h.doc.attribute(root, atom).map(str::to_string);
                            if h.observers.remove_attribute(&mut h.doc, root, atom) {
                                Some((attr, old))
                            } else {
                                None
                            }
                        } else {
                            None
                        }
                    } else {
                        None
                    };
                    crate::misc::schedule_mutation_observers(cx);
                    if let Some((attr, old)) = removed {
                        crate::custom_elements::notify_attribute_changed(cx, root, &attr, old.as_deref(), None)?;
                    }
                    return Ok(Value::TRUE);
                }
                CollectionKind::Storage(local) => {
                    let present = crate::storage::get(host!(cx), local, &name).is_some();
                    if present {
                        crate::storage::remove(host!(cx), local, &name);
                        return Ok(Value::TRUE);
                    }
                }
                k if has_named(&k)
                    && named_value(cx, slot, &name)?.is_some()
                    && !shadowed(cx, t, key)? =>
                {
                    return Ok(Value::FALSE);
                }
                _ => {}
            }
        }
    }
    Ok(Value::boolean(cx.delete(t, key)?))
}

fn trap_own_keys(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let target = args.get(cx, 0);
    let Some(t) = target.as_object() else {
        return Ok(Value::object(cx.new_array(0)));
    };
    let mut values = Vec::new();
    let mark = cx.roots_mark();
    if let Some(slot) = target_slot(cx, target)
        && let Some((kind, _)) = kind_of(host!(cx), slot)
    {
        if is_indexed(&kind) {
            let len = length(host!(cx), slot).min(1 << 24);
            for i in 0..len {
                let v = cx.string(&i.to_string());
                cx.root(v);
                values.push(v);
            }
        }
        if has_named(&kind) {
            for name in named_keys(host!(cx), slot) {
                let v = cx.string(&name);
                cx.root(v);
                values.push(v);
            }
        }
    }
    for key in cx.own_keys(t)? {
        let v = cx.key_value(key);
        let v = if let Some(n) = v.as_number()
            && !v.is_string()
        {
            cx.number_to_string(n)
        } else {
            v
        };
        cx.root(v);
        values.push(v);
    }
    let array = cx.array_from(&values);
    cx.reset_roots(mark);
    Ok(Value::object(array))
}

pub(crate) fn descriptor_object(cx: &mut Cx<'_>, value: Value, writable: bool, enumerable: bool) -> JsResult<Value> {
    let mark = cx.roots_mark();
    cx.root(value);
    let o = cx.new_object();
    cx.root(Value::object(o));
    let k = cx.key("value");
    cx.create_data_property_or_throw(o, k, value)?;
    let k = cx.key("writable");
    cx.create_data_property_or_throw(o, k, Value::boolean(writable))?;
    let k = cx.key("enumerable");
    cx.create_data_property_or_throw(o, k, Value::boolean(enumerable))?;
    let k = cx.key("configurable");
    cx.create_data_property_or_throw(o, k, Value::TRUE)?;
    cx.reset_roots(mark);
    Ok(Value::object(o))
}

fn trap_get_own_property(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let target = args.get(cx, 0);
    let key_value = args.get(cx, 1);
    let Some(t) = target.as_object() else {
        return Ok(Value::UNDEFINED);
    };
    let key = cx.to_property_key(key_value)?;
    if let Some(slot) = target_slot(cx, target)
        && let Some((kind, _)) = kind_of(host!(cx), slot)
    {
        if let PropKey::Index(i) = key
            && is_indexed(&kind)
        {
            return match indexed_value(cx, slot, i as usize)? {
                Some(v) => descriptor_object(cx, v, false, true),
                None => Ok(Value::UNDEFINED),
            };
        }
        if !key_value.is_symbol() && has_named(&kind) {
            let own = cx.get_own_property(t, key)?;
            if own.is_none() && !shadowed(cx, t, key)? {
                let name = key_string(cx, key).unwrap_or_default();
                if let Some(v) = named_value(cx, slot, &name)? {
                    let settable = matches!(kind, CollectionKind::Dataset | CollectionKind::Storage(_));
                    let enumerable = !kind.is_html_collection() && !matches!(kind, CollectionKind::Attributes);
                    return descriptor_object(cx, v, settable, enumerable);
                }
            }
        }
    }
    // The target's own property, as a descriptor object.
    match cx.get_own_property(t, key)? {
        None => Ok(Value::UNDEFINED),
        Some(feather_js::Prop::Data { value, attrs }) => {
            let mark = cx.roots_mark();
            let o = cx.new_object();
            cx.root(Value::object(o));
            let k = cx.key("value");
            cx.create_data_property_or_throw(o, k, value)?;
            let k = cx.key("writable");
            cx.create_data_property_or_throw(o, k, Value::boolean(attrs & feather_js::ATTR_WRITABLE != 0))?;
            let k = cx.key("enumerable");
            cx.create_data_property_or_throw(o, k, Value::boolean(attrs & feather_js::ATTR_ENUMERABLE != 0))?;
            let k = cx.key("configurable");
            cx.create_data_property_or_throw(o, k, Value::boolean(attrs & feather_js::ATTR_CONFIGURABLE != 0))?;
            cx.reset_roots(mark);
            Ok(Value::object(o))
        }
        Some(feather_js::Prop::Accessor { get, set, attrs }) => {
            let mark = cx.roots_mark();
            let o = cx.new_object();
            cx.root(Value::object(o));
            let k = cx.key("get");
            cx.create_data_property_or_throw(o, k, get)?;
            let k = cx.key("set");
            cx.create_data_property_or_throw(o, k, set)?;
            let k = cx.key("enumerable");
            cx.create_data_property_or_throw(o, k, Value::boolean(attrs & feather_js::ATTR_ENUMERABLE != 0))?;
            let k = cx.key("configurable");
            cx.create_data_property_or_throw(o, k, Value::boolean(attrs & feather_js::ATTR_CONFIGURABLE != 0))?;
            cx.reset_roots(mark);
            Ok(Value::object(o))
        }
    }
}

fn trap_define(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let target = args.get(cx, 0);
    let key_value = args.get(cx, 1);
    let desc = args.get(cx, 2);
    let Some(t) = target.as_object() else {
        return Ok(Value::FALSE);
    };
    let key = cx.to_property_key(key_value)?;
    if let Some(slot) = target_slot(cx, target)
        && let Some((kind, root)) = kind_of(host!(cx), slot)
    {
        if matches!(key, PropKey::Index(_)) && is_indexed(&kind) {
            return Ok(Value::FALSE);
        }
        if let Some(d) = desc.as_object()
            && !key_value.is_symbol()
        {
            let name = key_string(cx, key).unwrap_or_default();
            match kind {
                CollectionKind::Dataset => {
                    let v = cx.get_named(d, "value")?;
                    let text = cx.to_rust_string(v)?;
                    dataset_set(cx, root, &name, &text)?;
                    return Ok(Value::TRUE);
                }
                CollectionKind::Storage(local) if !shadowed(cx, t, key)? => {
                    let v = cx.get_named(d, "value")?;
                    let text = cx.to_rust_string(v)?;
                    storage_set(cx, local, &name, &text)?;
                    return Ok(Value::TRUE);
                }
                k if k.is_html_collection()
                    && named_value(cx, slot, &name)?.is_some()
                    && !shadowed(cx, t, key)? =>
                {
                    return Ok(Value::FALSE);
                }
                _ => {}
            }
        }
    }
    // Ordinary definition on the target.
    let Some(d) = desc.as_object() else {
        return Err(cx.type_error("Property description must be an object"));
    };
    let mut out = Descriptor::default();
    for (name, field) in [("value", 0), ("writable", 1), ("enumerable", 2), ("configurable", 3), ("get", 4), ("set", 5)] {
        let k = cx.key(name);
        if cx.has_property(d, k)? {
            let v = cx.get(d, k, desc)?;
            match field {
                0 => out.value = Some(v),
                1 => out.writable = Some(cx.to_boolean(v)),
                2 => out.enumerable = Some(cx.to_boolean(v)),
                3 => out.configurable = Some(cx.to_boolean(v)),
                4 => out.get = Some(v),
                _ => out.set = Some(v),
            }
        }
    }
    let ok = cx.define_own_property(t, key, &out)?;
    Ok(Value::boolean(ok))
}

static TRAPS: [NativeSpec; 7] = [
    NativeSpec::function("get", 3, trap_get),
    NativeSpec::function("set", 4, trap_set),
    NativeSpec::function("has", 2, trap_has),
    NativeSpec::function("deleteProperty", 2, trap_delete),
    NativeSpec::function("ownKeys", 1, trap_own_keys),
    NativeSpec::function("getOwnPropertyDescriptor", 2, trap_get_own_property),
    NativeSpec::function("defineProperty", 3, trap_define),
];

// ----- common methods -----

fn this_collection(cx: &mut Cx<'_>, this: Value) -> JsResult<u32> {
    this_tagged(cx, this, TAG_COLLECTION)
}

fn c_length(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let slot = this_collection(cx, this)?;
    Ok(Value::from_usize(length(host!(cx), slot)))
}

fn c_item(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let slot = this_collection(cx, this)?;
    let index = cx.to_uint32(args.get(cx, 0))?;
    Ok(indexed_value(cx, slot, index as usize)?.unwrap_or(Value::NULL))
}

fn c_named_item(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let slot = this_collection(cx, this)?;
    let name = arg_string(cx, &args, 0)?;
    let found = named_item(host!(cx), slot, &name);
    Ok(wrap_opt(cx, found))
}

pub(crate) static NODE_LIST: Interface = Interface {
    attrs: &[ro("length", c_length)],
    methods: &[op!("item", 1, c_item)],
    ..Interface::new("NodeList", None)
};

pub(crate) static HTML_COLLECTION: Interface = Interface {
    attrs: &[ro("length", c_length)],
    methods: &[op!("item", 1, c_item), op!("namedItem", 1, c_named_item)],
    ..Interface::new("HTMLCollection", None)
};

pub(crate) static HTML_FORM_CONTROLS_COLLECTION: Interface =
    Interface::new("HTMLFormControlsCollection", Some(Iface::HTMLCollection));

fn options_selected_index(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let slot = this_collection(cx, this)?;
    let h = host!(cx);
    let list = nodes(h, slot);
    let index = list.iter().position(|&o| crate::elements::option_selected(h, o));
    Ok(Value::number(index.map_or(-1.0, |i| i as f64)))
}

fn options_set_selected_index(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let slot = this_collection(cx, this)?;
    let index = cx.to_int32(args.get(cx, 0))?;
    let h = host!(cx);
    let list = nodes(h, slot);
    for (i, &o) in list.iter().enumerate() {
        h.selectedness.insert(o, i as i32 == index);
    }
    let select = list.first().and_then(|&o| crate::forms::select_of(&h.doc, o));
    crate::forms::touch_select(h, select);
    Ok(Value::UNDEFINED)
}

pub(crate) static HTML_OPTIONS_COLLECTION: Interface = Interface {
    attrs: &[rw("selectedIndex", options_selected_index, options_set_selected_index)],
    ..Interface::new("HTMLOptionsCollection", Some(Iface::HTMLCollection))
};
pub(crate) static HTML_ALL_COLLECTION: Interface = Interface::new("HTMLAllCollection", None);
pub(crate) static RADIO_NODE_LIST: Interface = Interface::new("RadioNodeList", Some(Iface::NodeList));

// ----- DOMTokenList -----

fn tokens(h: &HostState, element: NodeId, attr: &str) -> Vec<String> {
    let value = h
        .doc
        .lookup_atom(attr)
        .and_then(|a| h.doc.attribute(element, a))
        .unwrap_or("");
    split_tokens(value)
}

fn this_tokens(cx: &mut Cx<'_>, this: Value) -> JsResult<(NodeId, String)> {
    let slot = this_collection(cx, this)?;
    match kind_of(host!(cx), slot) {
        Some((CollectionKind::TokenList(attr), root)) => Ok((root, attr)),
        _ => Err(cx.type_error("Illegal invocation")),
    }
}

fn check_token(cx: &mut Cx<'_>, token: &str) -> JsResult<()> {
    if token.is_empty() {
        return Err(dom_error(cx, "SyntaxError", "The token must not be empty."));
    }
    if token.contains(['\t', '\n', '\x0C', '\r', ' ']) {
        return Err(dom_error(cx, "InvalidCharacterError", "The token must not contain whitespace."));
    }
    Ok(())
}

/// The update steps: writes the token set back to the attribute.
fn write_tokens(cx: &mut Cx<'_>, element: NodeId, attr: &str, list: &[String]) {
    let change = if let Some(h) = host_opt(cx) {
        let atom = h.doc.intern(attr);
        if !h.doc.has_attribute(element, atom) && list.is_empty() {
            return;
        }
        let old = h.doc.attribute(element, atom).map(str::to_string);
        let text = list.join(" ");
        h.observers.set_attribute(&mut h.doc, element, atom, &text);
        Some((old, text))
    } else {
        None
    };
    crate::misc::schedule_mutation_observers(cx);
    if let Some((old, text)) = change {
        let _ = crate::custom_elements::notify_attribute_changed(cx, element, attr, old.as_deref(), Some(&text));
    }
}

fn tl_contains(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let (element, attr) = this_tokens(cx, this)?;
    let token = arg_string(cx, &args, 0)?;
    Ok(Value::boolean(tokens(host!(cx), element, &attr).contains(&token)))
}

fn tl_add(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let (element, attr) = this_tokens(cx, this)?;
    let mut new = Vec::new();
    for i in 0..args.len() {
        let t = arg_string(cx, &args, i)?;
        check_token(cx, &t)?;
        new.push(t);
    }
    let mut list = tokens(host!(cx), element, &attr);
    for t in new {
        if !list.contains(&t) {
            list.push(t);
        }
    }
    write_tokens(cx, element, &attr, &list);
    Ok(Value::UNDEFINED)
}

fn tl_remove(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let (element, attr) = this_tokens(cx, this)?;
    let mut gone = Vec::new();
    for i in 0..args.len() {
        let t = arg_string(cx, &args, i)?;
        check_token(cx, &t)?;
        gone.push(t);
    }
    let mut list = tokens(host!(cx), element, &attr);
    list.retain(|t| !gone.contains(t));
    write_tokens(cx, element, &attr, &list);
    Ok(Value::UNDEFINED)
}

fn tl_toggle(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let (element, attr) = this_tokens(cx, this)?;
    let token = arg_string(cx, &args, 0)?;
    check_token(cx, &token)?;
    let force = args.get(cx, 1);
    let force = if force.is_undefined() { None } else { Some(cx.to_boolean(force)) };
    let mut list = tokens(host!(cx), element, &attr);
    let present = list.contains(&token);
    let result = match (present, force) {
        (true, Some(true)) => return Ok(Value::TRUE),
        (true, _) => {
            list.retain(|t| *t != token);
            false
        }
        (false, Some(false)) => return Ok(Value::FALSE),
        (false, _) => {
            list.push(token);
            true
        }
    };
    write_tokens(cx, element, &attr, &list);
    Ok(Value::boolean(result))
}

fn tl_replace(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let (element, attr) = this_tokens(cx, this)?;
    let old = arg_string(cx, &args, 0)?;
    let new = arg_string(cx, &args, 1)?;
    check_token(cx, &old)?;
    check_token(cx, &new)?;
    let mut list = tokens(host!(cx), element, &attr);
    let Some(pos) = list.iter().position(|t| *t == old) else {
        return Ok(Value::FALSE);
    };
    if list.contains(&new) {
        list[pos] = new.clone();
        let mut seen = false;
        list.retain(|t| {
            if *t == new {
                if seen {
                    return false;
                }
                seen = true;
            }
            true
        });
    } else {
        list[pos] = new;
    }
    write_tokens(cx, element, &attr, &list);
    Ok(Value::TRUE)
}

fn tl_supports(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let (_, attr) = this_tokens(cx, this)?;
    let token = arg_string(cx, &args, 0)?.to_ascii_lowercase();
    let supported: &[&str] = match attr.as_str() {
        "rel" => &[
            "alternate", "stylesheet", "icon", "preload", "prefetch", "preconnect", "dns-prefetch",
            "modulepreload", "next", "noopener", "noreferrer", "opener", "search", "help", "license",
            "manifest",
        ],
        "sandbox" => &[
            "allow-forms", "allow-modals", "allow-popups", "allow-scripts", "allow-same-origin",
            "allow-top-navigation", "allow-downloads", "allow-pointer-lock",
            "allow-presentation", "allow-orientation-lock", "allow-popups-to-escape-sandbox",
            "allow-top-navigation-by-user-activation",
        ],
        _ => {
            return Err(cx.type_error(&format!("'{attr}' has no supported tokens.")));
        }
    };
    Ok(Value::boolean(supported.contains(&token.as_str())))
}

fn tl_value(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let (element, attr) = this_tokens(cx, this)?;
    let v = {
        let h = host!(cx);
        h.doc
            .lookup_atom(&attr)
            .and_then(|a| h.doc.attribute(element, a))
            .unwrap_or("")
            .to_string()
    };
    Ok(cx.string(&v))
}

fn tl_set_value(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let (element, attr) = this_tokens(cx, this)?;
    let v = arg_string(cx, &args, 0)?;
    let old = {
        let h = host!(cx);
        let atom = h.doc.intern(&attr);
        let old = h.doc.attribute(element, atom).map(str::to_string);
        h.observers.set_attribute(&mut h.doc, element, atom, &v);
        old
    };
    crate::misc::schedule_mutation_observers(cx);
    crate::custom_elements::notify_attribute_changed(cx, element, &attr, old.as_deref(), Some(&v))?;
    Ok(Value::UNDEFINED)
}

pub(crate) static DOM_TOKEN_LIST: Interface = Interface {
    attrs: &[ro("length", c_length), rw("value", tl_value, tl_set_value)],
    methods: &[
        op!("item", 1, c_item),
        op!("contains", 1, tl_contains),
        op!("add", 0, tl_add),
        op!("remove", 0, tl_remove),
        op!("toggle", 1, tl_toggle),
        op!("replace", 2, tl_replace),
        op!("supports", 1, tl_supports),
        op!("toString", 0, tl_value),
    ],
    ..Interface::new("DOMTokenList", None)
};

// ----- NamedNodeMap and Attr -----

/// An `Attr` object's state.
pub(crate) struct AttrState {
    pub wrapper: Option<ObjRef>,
    pub element: Option<NodeId>,
    pub namespace: Option<String>,
    pub prefix: Option<String>,
    pub local: String,
    /// The value while detached (and the last value seen while attached).
    pub value: String,
}

impl AttrState {
    fn qualified(&self) -> String {
        match &self.prefix {
            Some(p) => format!("{p}:{}", self.local),
            None => self.local.clone(),
        }
    }
}

fn add_attr_state(h: &mut HostState, state: AttrState) -> u32 {
    if let Some(slot) = h.attr_free.pop() {
        h.attrs[slot as usize] = Some(state);
        slot
    } else {
        h.attrs.push(Some(state));
        (h.attrs.len() - 1) as u32
    }
}

fn make_attr_object(cx: &mut Cx<'_>, state: AttrState) -> JsResult<Value> {
    let slot = add_attr_state(host!(cx), state);
    let proto = proto_of(cx, Iface::Attr);
    let object = cx.new_host_object(proto, word(TAG_ATTR, slot), &[]);
    if let Some(h) = host_opt(cx)
        && let Some(Some(s)) = h.attrs.get_mut(slot as usize)
    {
        s.wrapper = Some(object);
    }
    Ok(Value::object(object))
}

/// The `Attr` of the attribute at `index` of `element`.
pub(crate) fn attr_wrapper(cx: &mut Cx<'_>, element: NodeId, index: usize) -> JsResult<Value> {
    let state = {
        let h = host!(cx);
        let doc = &h.doc;
        let Some(attr) = doc.attributes(element).get(index) else {
            return Ok(Value::NULL);
        };
        let local = doc.atom_str(attr.name).to_string();
        let prefix = doc.attr_prefix(attr).filter(|p| !p.is_empty()).map(str::to_string);
        let namespace = doc.attr_namespace_uri(attr).map(str::to_string);
        let value = doc.attr_value(attr).to_string();
        AttrState {
            wrapper: None,
            element: Some(element),
            namespace,
            prefix,
            local,
            value,
        }
    };
    let key = (element.get(), state.qualified());
    if let Some(&object) = host!(cx).attr_wrappers.get(&key) {
        return Ok(Value::object(object));
    }
    let value = make_attr_object(cx, state)?;
    if let Some(o) = value.as_object() {
        host!(cx).attr_wrappers.insert(key, o);
    }
    Ok(value)
}

pub(crate) fn new_detached_attr(
    cx: &mut Cx<'_>,
    namespace: Option<&str>,
    prefix: Option<&str>,
    local: &str,
    value: &str,
) -> JsResult<Value> {
    make_attr_object(
        cx,
        AttrState {
            wrapper: None,
            element: None,
            namespace: namespace.map(str::to_string),
            prefix: prefix.map(str::to_string),
            local: local.to_string(),
            value: value.to_string(),
        },
    )
}

fn attr_slot(cx: &mut Cx<'_>, value: Value) -> JsResult<u32> {
    this_tagged(cx, value, TAG_ATTR)
}

/// The attribute's current value: read from its element when attached.
fn attr_current(h: &mut HostState, slot: u32) -> Option<String> {
    let state = h.attrs.get(slot as usize)?.as_ref()?;
    let Some(element) = state.element else {
        return Some(state.value.clone());
    };
    let doc = &h.doc;
    let found = doc.attributes(element).iter().find(|a| {
        doc.atom_str(a.name) == state.local && doc.attr_namespace_uri(a) == state.namespace.as_deref()
    });
    let value = found.map(|a| doc.attr_value(a).to_string());
    let state = h.attrs.get_mut(slot as usize)?.as_mut()?;
    if let Some(v) = value {
        state.value = v;
    }
    Some(state.value.clone())
}

pub(crate) fn attr_field(cx: &mut Cx<'_>, this: Value, which: i32) -> JsResult<Value> {
    let slot = attr_slot(cx, this)?;
    if which >= 5 {
        let v = attr_current(host!(cx), slot).unwrap_or_default();
        return Ok(cx.string(&v));
    }
    let text = {
        let h = host!(cx);
        let Some(Some(state)) = h.attrs.get(slot as usize) else {
            return Ok(Value::NULL);
        };
        match which {
            0 => state.namespace.clone(),
            1 => state.prefix.clone(),
            2 => Some(state.local.clone()),
            _ => Some(state.qualified()),
        }
    };
    Ok(string_or_null(cx, text.as_deref()))
}

pub(crate) fn attr_value_get(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    attr_field(cx, this, 5)
}

pub(crate) fn attr_set_value(cx: &mut Cx<'_>, this: Value, value: &str) -> JsResult<Value> {
    let slot = attr_slot(cx, this)?;
    let change = {
        let h = host!(cx);
        let Some(Some(state)) = h.attrs.get_mut(slot as usize) else {
            return Ok(Value::UNDEFINED);
        };
        state.value = value.to_string();
        if let Some(element) = state.element {
            let local = state.local.clone();
            let null_ns = state.namespace.is_none();
            if null_ns {
                let slot_snap = crate::dom::snapshot_slots_for_attr_change(&h.doc, element, &local);
                let atom = h.doc.intern(&local);
                let old = h.doc.attribute(element, atom).map(str::to_string);
                h.observers.set_attribute(&mut h.doc, element, atom, value);
                Some((element, local, old, slot_snap))
            } else {
                None
            }
        } else {
            None
        }
    };
    if let Some((element, local, old, slot_snap)) = change {
        crate::dom::after_attribute_change(cx, element, &local, old.as_deref(), Some(value), slot_snap)?;
    } else {
        crate::misc::schedule_mutation_observers(cx);
    }
    Ok(Value::UNDEFINED)
}

pub(crate) fn attr_owner(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let slot = attr_slot(cx, this)?;
    let element = host!(cx).attrs.get(slot as usize).and_then(Option::as_ref).and_then(|s| s.element);
    // A wrapper whose attribute was removed by other means is detached.
    let still = element.filter(|&e| {
        host_opt(cx).is_some_and(|h| {
            let s = h.attrs.get(slot as usize).and_then(Option::as_ref);
            s.is_some_and(|s| {
                h.doc.attributes(e).iter().any(|a| {
                    h.doc.atom_str(a.name) == s.local && h.doc.attr_namespace_uri(a) == s.namespace.as_deref()
                })
            })
        })
    });
    Ok(wrap_opt(cx, still))
}

pub(crate) fn set_attribute_node(cx: &mut Cx<'_>, element: NodeId, attr: Value) -> JsResult<Value> {
    let Ok(slot) = attr_slot(cx, attr) else {
        return Err(cx.type_error("parameter 1 is not of type 'Attr'."));
    };
    let (owner, namespace, local, qualified, value) = {
        let h = host!(cx);
        let Some(Some(s)) = h.attrs.get(slot as usize) else {
            return Ok(Value::NULL);
        };
        (s.element, s.namespace.clone(), s.local.clone(), s.qualified(), s.value.clone())
    };
    if let Some(o) = owner {
        if o == element {
            return Ok(attr);
        }
        return Err(dom_error(cx, "InUseAttributeError", "The attribute is in use by another element."));
    }
    // The old attribute with the same namespace and local name.
    let old_index = {
        let doc = &host!(cx).doc;
        doc.attributes(element)
            .iter()
            .position(|a| doc.atom_str(a.name) == local && doc.attr_namespace_uri(a) == namespace.as_deref())
    };
    let old = match old_index {
        Some(i) => {
            let w = attr_wrapper(cx, element, i)?;
            if let Ok(old_slot) = attr_slot(cx, w) {
                let h = host!(cx);
                let current = attr_current(h, old_slot);
                if let Some(Some(s)) = h.attrs.get_mut(old_slot as usize) {
                    s.element = None;
                    if let Some(c) = current {
                        s.value = c;
                    }
                    let key = (element.get(), s.qualified());
                    h.attr_wrappers.remove(&key);
                }
            }
            w
        }
        None => Value::NULL,
    };
    let change = {
        let h = host!(cx);
        let change = match namespace.as_deref() {
            None => {
                let slot_snap = crate::dom::snapshot_slots_for_attr_change(&h.doc, element, &local);
                let atom = h.doc.intern(&local);
                let old_val = h.doc.attribute(element, atom).map(str::to_string);
                h.observers.set_attribute(&mut h.doc, element, atom, &value);
                Some((old_val, slot_snap))
            }
            Some(ns) => {
                let atom = h.doc.intern(&local);
                if old_index.is_none() {
                    let prefix = h
                        .attrs
                        .get(slot as usize)
                        .and_then(Option::as_ref)
                        .and_then(|s| s.prefix.clone())
                        .unwrap_or_default();
                    h.doc.push_attribute_ns(element, ns, &prefix, atom, &value);
                    h.observers.queue_attribute(&h.doc, element, &local, Some(ns), None);
                }
                None
            }
        };
        if let Some(Some(s)) = h.attrs.get_mut(slot as usize) {
            s.element = Some(element);
        }
        if let Some(o) = attr.as_object() {
            h.attr_wrappers.insert((element.get(), qualified), o);
        }
        change
    };
    if let Some((old_val, slot_snap)) = change {
        crate::dom::after_attribute_change(cx, element, &local, old_val.as_deref(), Some(&value), slot_snap)?;
    } else {
        crate::misc::schedule_mutation_observers(cx);
    }
    Ok(old)
}

pub(crate) fn remove_attribute_node(cx: &mut Cx<'_>, element: NodeId, attr: Value) -> JsResult<Value> {
    let Ok(slot) = attr_slot(cx, attr) else {
        return Err(cx.type_error("parameter 1 is not of type 'Attr'."));
    };
    let owner = host!(cx).attrs.get(slot as usize).and_then(Option::as_ref).and_then(|s| s.element);
    if owner != Some(element) {
        return Err(dom_error(cx, "NotFoundError", "The attribute is not an attribute of this element."));
    }
    let change = {
        let h = host!(cx);
        let current = attr_current(h, slot);
        if let Some(Some(s)) = h.attrs.get_mut(slot as usize) {
            s.element = None;
            if let Some(c) = current {
                s.value = c;
            }
            let local = s.local.clone();
            let key = (element.get(), s.qualified());
            let null_ns = s.namespace.is_none();
            h.attr_wrappers.remove(&key);
            if null_ns && let Some(atom) = h.doc.lookup_atom(&local) {
                let slot_snap = crate::dom::snapshot_slots_for_attr_change(&h.doc, element, &local);
                let old_val = h.doc.attribute(element, atom).map(str::to_string);
                if h.observers.remove_attribute(&mut h.doc, element, atom) {
                    Some((local, old_val, slot_snap))
                } else {
                    None
                }
            } else {
                None
            }
        } else {
            None
        }
    };
    if let Some((local, old_val, slot_snap)) = change {
        crate::dom::after_attribute_change(cx, element, &local, old_val.as_deref(), None, slot_snap)?;
    } else {
        crate::misc::schedule_mutation_observers(cx);
    }
    Ok(attr)
}

fn this_map(cx: &mut Cx<'_>, this: Value) -> JsResult<NodeId> {
    let slot = this_collection(cx, this)?;
    match kind_of(host!(cx), slot) {
        Some((CollectionKind::Attributes, root)) => Ok(root),
        _ => Err(cx.type_error("Illegal invocation")),
    }
}

fn nm_get(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let slot = this_collection(cx, this)?;
    this_map(cx, this)?;
    let name = arg_string(cx, &args, 0)?;
    Ok(named_value(cx, slot, &name)?.unwrap_or(Value::NULL))
}

fn nm_get_ns(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let element = this_map(cx, this)?;
    let ns = nullable_string(cx, args.get(cx, 0), true)?.filter(|n| !n.is_empty());
    let local = arg_string(cx, &args, 1)?;
    let index = {
        let doc = &host!(cx).doc;
        doc.attributes(element)
            .iter()
            .position(|a| doc.atom_str(a.name) == local && doc.attr_namespace_uri(a) == ns.as_deref())
    };
    match index {
        Some(i) => attr_wrapper(cx, element, i),
        None => Ok(Value::NULL),
    }
}

fn nm_set(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let element = this_map(cx, this)?;
    let attr = args.get(cx, 0);
    set_attribute_node(cx, element, attr)
}

fn nm_remove(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let slot = this_collection(cx, this)?;
    let element = this_map(cx, this)?;
    let name = arg_string(cx, &args, 0)?;
    match named_value(cx, slot, &name)? {
        Some(attr) => remove_attribute_node(cx, element, attr),
        None => Err(dom_error(cx, "NotFoundError", "No attribute by that name.")),
    }
}

fn nm_remove_ns(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let element = this_map(cx, this)?;
    let attr = nm_get_ns(cx, this, args)?;
    if attr.is_null() {
        return Err(dom_error(cx, "NotFoundError", "No attribute by that name."));
    }
    remove_attribute_node(cx, element, attr)
}

pub(crate) static NAMED_NODE_MAP: Interface = Interface {
    attrs: &[ro("length", c_length)],
    methods: &[
        op!("item", 1, c_item),
        op!("getNamedItem", 1, nm_get),
        op!("getNamedItemNS", 2, nm_get_ns),
        op!("setNamedItem", 1, nm_set),
        op!("setNamedItemNS", 1, nm_set),
        op!("removeNamedItem", 1, nm_remove),
        op!("removeNamedItemNS", 2, nm_remove_ns),
    ],
    ..Interface::new("NamedNodeMap", None)
};

// ----- DOMStringMap -----

fn camel_from_data(rest: &str) -> String {
    let mut out = String::new();
    let mut upper = false;
    for c in rest.chars() {
        if c == '-' {
            if upper {
                out.push('-');
            }
            upper = true;
            continue;
        }
        if upper {
            if c.is_ascii_lowercase() {
                out.push(c.to_ascii_uppercase());
            } else {
                out.push('-');
                out.push(c);
            }
            upper = false;
        } else {
            out.push(c);
        }
    }
    if upper {
        out.push('-');
    }
    out
}

/// `data-` plus the name with each ASCII upper alpha as `-` + lower; `None`
/// if the name has `-` followed by a lowercase letter.
fn data_from_camel(name: &str) -> Option<String> {
    let bytes = name.as_bytes();
    for w in bytes.windows(2) {
        if w[0] == b'-' && w[1].is_ascii_lowercase() {
            return None;
        }
    }
    let mut out = String::from("data-");
    for c in name.chars() {
        if c.is_ascii_uppercase() {
            out.push('-');
            out.push(c.to_ascii_lowercase());
        } else {
            out.push(c);
        }
    }
    Some(out)
}

fn dataset_set(cx: &mut Cx<'_>, element: NodeId, name: &str, value: &str) -> JsResult<()> {
    let Some(attr) = data_from_camel(name) else {
        return Err(dom_error(cx, "SyntaxError", "The name contains '-' followed by a lowercase letter."));
    };
    if !crate::util::is_valid_attribute_name(&attr) {
        return Err(dom_error(cx, "InvalidCharacterError", "The name is not a valid attribute name."));
    }
    let old = {
        let h = host!(cx);
        let atom = h.doc.intern(&attr);
        let old = h.doc.attribute(element, atom).map(str::to_string);
        h.observers.set_attribute(&mut h.doc, element, atom, value);
        old
    };
    crate::misc::schedule_mutation_observers(cx);
    crate::custom_elements::notify_attribute_changed(cx, element, &attr, old.as_deref(), Some(value))?;
    Ok(())
}

pub(crate) static DOM_STRING_MAP: Interface = Interface::new("DOMStringMap", None);

/// `element.dataset`.
pub(crate) fn dataset(cx: &mut Cx<'_>, element: NodeId) -> JsResult<Value> {
    live(cx, CollectionKind::Dataset, element, 0, Iface::DOMStringMap)
}

// ----- CSSStyleDeclaration (element.style) -----

/// The declarations of an element's `style` attribute: (name, value,
/// important), the last of each name.
pub(crate) fn style_declarations(h: &HostState, element: NodeId) -> Vec<(String, String, bool)> {
    let text = h.doc.attribute(element, atom::STYLE).unwrap_or("");
    parse_style(text)
}

pub(crate) fn parse_style(text: &str) -> Vec<(String, String, bool)> {
    let mut out: Vec<(String, String, bool)> = Vec::new();
    let mut depth = 0i32;
    let mut quote: Option<char> = None;
    let mut start = 0usize;
    let mut pieces = Vec::new();
    let mut escape = false;
    for (i, c) in text.char_indices() {
        if escape {
            escape = false;
            continue;
        }
        match c {
            '\\' => escape = true,
            '"' | '\'' if quote == Some(c) => quote = None,
            '"' | '\'' if quote.is_none() => quote = Some(c),
            '(' | '[' | '{' if quote.is_none() => depth += 1,
            ')' | ']' | '}' if quote.is_none() => depth -= 1,
            ';' if quote.is_none() && depth <= 0 => {
                pieces.push(&text[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    pieces.push(&text[start..]);
    for piece in pieces {
        let Some((name, value)) = piece.split_once(':') else {
            continue;
        };
        let name = name.trim();
        if name.is_empty() {
            continue;
        }
        let name = if name.starts_with("--") { name.to_string() } else { name.to_ascii_lowercase() };
        let mut value = value.trim().to_string();
        let mut important = false;
        let lower = value.to_ascii_lowercase();
        if let Some(pos) = lower.rfind('!') {
            let tail = lower[pos + 1..].trim();
            if tail == "important" {
                important = true;
                value = value[..pos].trim_end().to_string();
            }
        }
        if value.is_empty() {
            continue;
        }
        out.retain(|d| d.0 != name);
        out.push((name, value, important));
    }
    out
}

fn serialize_style(list: &[(String, String, bool)]) -> String {
    list.iter()
        .map(|(n, v, i)| {
            if *i {
                format!("{n}: {v} !important;")
            } else {
                format!("{n}: {v};")
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn write_style(cx: &mut Cx<'_>, element: NodeId, list: &[(String, String, bool)]) {
    if let Some(h) = host_opt(cx) {
        let text = serialize_style(list);
        h.observers.set_attribute(&mut h.doc, element, atom::STYLE, &text);
    }
    crate::misc::schedule_mutation_observers(cx);
}

/// Where a declaration block lives: an element's `style` attribute, or
/// a rule's block.
#[derive(Clone, Copy)]
enum Decls {
    Inline(NodeId),
    Block(u32),
}

fn this_style(cx: &mut Cx<'_>, this: Value) -> JsResult<Decls> {
    let slot = this_collection(cx, this)?;
    match kind_of(host!(cx), slot) {
        Some((CollectionKind::Style, root)) => Ok(Decls::Inline(root)),
        Some((CollectionKind::Block(b), _)) => Ok(Decls::Block(b)),
        _ => Err(cx.type_error("Illegal invocation")),
    }
}

fn read_decls(h: &HostState, d: Decls) -> Vec<(String, String, bool)> {
    match d {
        Decls::Inline(element) => style_declarations(h, element),
        Decls::Block(b) => crate::sheets::block_decls(h, b),
    }
}

fn write_decls(cx: &mut Cx<'_>, d: Decls, list: &[(String, String, bool)]) -> JsResult<()> {
    match d {
        Decls::Inline(element) => {
            write_style(cx, element, list);
            Ok(())
        }
        Decls::Block(b) => crate::sheets::write_block(cx, b, list.to_vec()),
    }
}

/// `rule.style` for block `slot` of `sheets` (a new object).
pub(crate) fn block_style(cx: &mut Cx<'_>, slot: u32) -> JsResult<Value> {
    let root = host!(cx).doc.root();
    live(cx, CollectionKind::Block(slot), root, slot, Iface::CSSStyleDeclaration)
}

/// The block of a `rule.style` object.
pub(crate) fn block_slot(cx: &mut Cx<'_>, value: Value) -> Option<u32> {
    let data = cx.host_data(value)?;
    let (tag, slot) = crate::host::split(data);
    if tag != crate::host::TAG_COLLECTION {
        return None;
    }
    match kind_of(host_opt(cx)?, slot) {
        Some((CollectionKind::Block(b), _)) => Some(b),
        _ => None,
    }
}

/// The element and pseudo-element of a computed style declaration.
fn computed_of(cx: &mut Cx<'_>, this: Value) -> Option<(NodeId, crate::cssom::Pseudo)> {
    let data = cx.host_data(this)?;
    let (tag, slot) = crate::host::split(data);
    if tag != crate::host::TAG_COLLECTION {
        return None;
    }
    match kind_of(host_opt(cx)?, slot) {
        Some((CollectionKind::Computed(p), root)) => Some((root, crate::cssom::Pseudo::from_code(p))),
        _ => None,
    }
}

fn read_only_style(cx: &mut Cx<'_>) -> feather_js::Thrown {
    dom_error(
        cx,
        "NoModificationAllowedError",
        "Failed to modify 'CSSStyleDeclaration': These styles are computed, and therefore read-only.",
    )
}

/// `getComputedStyle(element, pseudo)`.
pub(crate) fn computed_style(cx: &mut Cx<'_>, element: NodeId, pseudo: crate::cssom::Pseudo) -> JsResult<Value> {
    let code = pseudo as u8;
    live(cx, CollectionKind::Computed(code), element, u32::from(code), Iface::CSSStyleDeclaration)
}

/// `element.style`.
pub(crate) fn style_of(cx: &mut Cx<'_>, element: NodeId) -> JsResult<Value> {
    live(cx, CollectionKind::Style, element, 0, Iface::CSSStyleDeclaration)
}

fn css_name(cx: &mut Cx<'_>, args: &Args, i: usize) -> JsResult<String> {
    let name = arg_string(cx, args, i)?;
    Ok(if name.starts_with("--") { name } else { name.to_ascii_lowercase() })
}

fn st_css_text(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    if computed_of(cx, this).is_some() {
        return Ok(cx.string(""));
    }
    let element = this_style(cx, this)?;
    let text = serialize_style(&read_decls(host!(cx), element));
    Ok(cx.string(&text))
}

fn st_set_css_text(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    if computed_of(cx, this).is_some() {
        return Err(read_only_style(cx));
    }
    let element = this_style(cx, this)?;
    let text = arg_string(cx, &args, 0)?;
    let list = match element {
        Decls::Inline(_) => parse_style(&text),
        Decls::Block(b) => {
            let descriptors = crate::sheets::block_is_descriptors(host!(cx), b);
            feather_style::cssom_declarations(&text, descriptors)
                .into_iter()
                .map(|d| (d.name, d.value, d.important))
                .collect()
        }
    };
    write_decls(cx, element, &list)?;
    Ok(Value::UNDEFINED)
}

fn st_get(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    if let Some((element, pseudo)) = computed_of(cx, this) {
        let name = css_name(cx, &args, 0)?;
        let v = crate::cssom::resolved_value(host!(cx), element, pseudo, &name);
        return Ok(cx.string(&v));
    }
    let element = this_style(cx, this)?;
    let name = css_name(cx, &args, 0)?;
    let v = read_decls(host!(cx), element)
        .into_iter()
        .find(|d| d.0 == name)
        .map(|d| d.1)
        .unwrap_or_default();
    Ok(cx.string(&v))
}

fn st_priority(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    if computed_of(cx, this).is_some() {
        return Ok(cx.string(""));
    }
    let element = this_style(cx, this)?;
    let name = css_name(cx, &args, 0)?;
    let important = read_decls(host!(cx), element)
        .into_iter()
        .any(|d| d.0 == name && d.2);
    Ok(cx.string(if important { "important" } else { "" }))
}

fn set_property(cx: &mut Cx<'_>, element: Decls, name: &str, value: &str, important: bool) -> JsResult<()> {
    let mut list = host_opt(cx).map_or_else(Vec::new, |h| read_decls(h, element));
    let value = value.trim();
    if value.is_empty() {
        list.retain(|d| d.0 != name);
    } else if let Some(d) = list.iter_mut().find(|d| d.0 == name) {
        d.1 = value.to_string();
        d.2 = important;
    } else {
        list.push((name.to_string(), value.to_string(), important));
    }
    write_decls(cx, element, &list)
}

fn known_property(name: &str) -> bool {
    name.starts_with("--") || feather_style::property_names().contains(&name)
}

fn st_set_property(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    if computed_of(cx, this).is_some() {
        return Err(read_only_style(cx));
    }
    let element = this_style(cx, this)?;
    let name = css_name(cx, &args, 0)?;
    let value = nullable_string(cx, args.get(cx, 1), false)?.unwrap_or_default();
    let priority = if args.len() > 2 { arg_string(cx, &args, 2)? } else { String::new() };
    if !priority.is_empty() && !priority.eq_ignore_ascii_case("important") {
        return Ok(Value::UNDEFINED);
    }
    if known_property(&name) || matches!(element, Decls::Block(b) if crate::sheets::block_is_descriptors(host!(cx), b)) {
        set_property(cx, element, &name, &value, !priority.is_empty())?;
    }
    Ok(Value::UNDEFINED)
}

fn st_remove_property(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    if computed_of(cx, this).is_some() {
        return Err(read_only_style(cx));
    }
    let element = this_style(cx, this)?;
    let name = css_name(cx, &args, 0)?;
    let mut list = read_decls(host!(cx), element);
    let old = list.iter().find(|d| d.0 == name).map(|d| d.1.clone());
    if old.is_some() {
        list.retain(|d| d.0 != name);
        write_decls(cx, element, &list)?;
    }
    Ok(cx.string(old.as_deref().unwrap_or("")))
}

fn st_parent_rule(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    if computed_of(cx, this).is_some() {
        return Ok(Value::NULL);
    }
    match this_style(cx, this)? {
        Decls::Inline(_) => Ok(Value::NULL),
        Decls::Block(b) => Ok(crate::sheets::block_owner(host!(cx), b)),
    }
}

/// The getter and setter behind every camel-cased and dashed property
/// attribute; the CSS name is the captured value.
fn st_prop_get(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    if let Some((element, pseudo)) = computed_of(cx, this) {
        let name = args.captured(cx, 0);
        let name = cx.to_rust_string(name)?;
        let v = crate::cssom::resolved_value(host!(cx), element, pseudo, &name);
        return Ok(cx.string(&v));
    }
    let element = this_style(cx, this)?;
    let name = args.captured(cx, 0);
    let name = cx.to_rust_string(name)?;
    let v = read_decls(host!(cx), element)
        .into_iter()
        .find(|d| d.0 == name)
        .map(|d| d.1)
        .unwrap_or_default();
    Ok(cx.string(&v))
}

fn st_prop_set(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    if computed_of(cx, this).is_some() {
        return Err(read_only_style(cx));
    }
    let element = this_style(cx, this)?;
    let name = args.captured(cx, 0);
    let name = cx.to_rust_string(name)?;
    let value = nullable_string(cx, args.get(cx, 0), false)?.unwrap_or_default();
    set_property(cx, element, &name, &value, false)?;
    Ok(Value::UNDEFINED)
}

pub(crate) static CSS_STYLE_DECLARATION: Interface = Interface {
    attrs: &[
        rw("cssText", st_css_text, st_set_css_text),
        ro("length", c_length),
        ro("parentRule", st_parent_rule),
    ],
    methods: &[
        op!("item", 1, c_item),
        op!("getPropertyValue", 1, st_get),
        op!("getPropertyPriority", 1, st_priority),
        op!("setProperty", 2, st_set_property),
        op!("removeProperty", 1, st_remove_property),
    ],
    ..Interface::new("CSSStyleDeclaration", None)
};

fn camel_case(name: &str) -> String {
    let mut out = String::new();
    let mut upper = false;
    for c in name.chars() {
        if c == '-' {
            upper = true;
        } else if upper {
            out.push(c.to_ascii_uppercase());
            upper = false;
        } else {
            out.push(c);
        }
    }
    out
}

fn install_style_properties(cx: &mut Cx<'_>) {
    static GET: NativeSpec = NativeSpec::function("", 0, st_prop_get);
    static SET: NativeSpec = NativeSpec::function("", 1, st_prop_set);
    let Some(proto) = proto_of(cx, Iface::CSSStyleDeclaration).as_object() else {
        return;
    };
    let mut names: Vec<(String, &'static str)> = Vec::new();
    for name in feather_style::property_names() {
        if name.starts_with('-') {
            continue;
        }
        names.push((name.to_string(), name));
        let camel = camel_case(name);
        if camel != name {
            names.push((camel, name));
        }
    }
    names.push(("cssFloat".to_string(), "float"));
    for (attr, css) in names {
        let captured = cx.string(css);
        let get = cx.native_function_with(&GET, &format!("get {attr}"), &[captured]);
        let set = cx.native_function_with(&SET, &format!("set {attr}"), &[captured]);
        let key = cx.key(&attr);
        let _ = cx.define_own_property(
            proto,
            key,
            &Descriptor {
                get: Some(Value::object(get)),
                set: Some(Value::object(set)),
                enumerable: Some(true),
                configurable: Some(true),
                ..Descriptor::default()
            },
        );
    }
}

// ----- Storage -----

fn storage_set(cx: &mut Cx<'_>, local: bool, key: &str, value: &str) -> JsResult<()> {
    let result = crate::storage::set(host!(cx), local, key, value);
    match result {
        Ok(_) => Ok(()),
        Err(_) => Err(dom_error(cx, "QuotaExceededError", "The quota has been exceeded.")),
    }
}

fn this_storage(cx: &mut Cx<'_>, this: Value) -> JsResult<bool> {
    let slot = this_collection(cx, this)?;
    match kind_of(host!(cx), slot) {
        Some((CollectionKind::Storage(local), _)) => Ok(local),
        _ => Err(cx.type_error("Illegal invocation")),
    }
}

fn sto_key(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let local = this_storage(cx, this)?;
    let index = cx.to_uint32(args.get(cx, 0))?;
    let k = crate::storage::key(host!(cx), local, index as usize);
    Ok(string_or_null(cx, k.as_deref()))
}

fn sto_get(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let local = this_storage(cx, this)?;
    let key = arg_string(cx, &args, 0)?;
    let v = crate::storage::get(host!(cx), local, &key);
    Ok(string_or_null(cx, v.as_deref()))
}

fn sto_set(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let local = this_storage(cx, this)?;
    let key = arg_string(cx, &args, 0)?;
    let value = arg_string(cx, &args, 1)?;
    storage_set(cx, local, &key, &value)?;
    Ok(Value::UNDEFINED)
}

fn sto_remove(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let local = this_storage(cx, this)?;
    let key = arg_string(cx, &args, 0)?;
    crate::storage::remove(host!(cx), local, &key);
    Ok(Value::UNDEFINED)
}

fn sto_clear(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let local = this_storage(cx, this)?;
    crate::storage::clear(host!(cx), local);
    Ok(Value::UNDEFINED)
}

pub(crate) static STORAGE: Interface = Interface {
    attrs: &[ro("length", c_length)],
    methods: &[
        op!("key", 1, sto_key),
        op!("getItem", 1, sto_get),
        op!("setItem", 2, sto_set),
        op!("removeItem", 1, sto_remove),
        op!("clear", 0, sto_clear),
    ],
    ..Interface::new("Storage", None)
};

/// `localStorage` / `sessionStorage`.
pub(crate) fn storage_object(cx: &mut Cx<'_>, local: bool) -> JsResult<Value> {
    let root = host!(cx).doc.root();
    live(cx, CollectionKind::Storage(local), root, u32::from(local), Iface::Storage)
}

// ----- install -----

pub(crate) fn install(cx: &mut Cx<'_>) {
    let handler = cx.new_object();
    let mark = cx.roots_mark();
    cx.root(Value::object(handler));
    for spec in &TRAPS {
        let f = cx.native_function_with(spec, spec.name, &[]);
        cx.define_value(handler, spec.name, Value::object(f), feather_js::ATTR_HIDDEN);
    }
    if let Some(h) = host_opt(cx) {
        h.realm.collection_handler = Value::object(handler);
    }
    cx.reset_roots(mark);
    install_style_properties(cx);
}

/// Whether `value` is one of this module's objects (for brand checks).
#[allow(dead_code)]
pub(crate) fn is_collection(cx: &Cx<'_>, value: Value) -> bool {
    host_object(cx, value)
        .and_then(|o| cx.host_data(Value::object(o)))
        .is_some_and(|d| split(d).0 == TAG_COLLECTION)
}

/// The current nodes of the node collection in `slot`.
pub(crate) fn nodes_of(h: &mut HostState, slot: u32) -> Vec<NodeId> {
    nodes(h, slot)
}
