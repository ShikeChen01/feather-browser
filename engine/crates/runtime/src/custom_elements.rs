//! HTML Custom Elements (HTML §4.13): `CustomElementRegistry`
//! (`window.customElements`), constructible `HTMLElement` subclasses via
//! `super()`, element upgrades, and lifecycle reactions (`connectedCallback`,
//! `disconnectedCallback`, `adoptedCallback`, `attributeChangedCallback`,
//! `observedAttributes`).

use std::collections::HashMap;

use feather_dom::{Document, Namespace, NodeId, NodeKind};
use feather_js::{
    Args, Cx, Intrinsic, JsResult, NativeSpec, ObjRef, PropKey, Thrown, Value,
};

use crate::binding::{
    Iface, Interface, host, host_opt, op, proto_of, wrap,
};
use crate::dom::arg_node;
use crate::event::report_exception;
use crate::host::{HostState, TAG_NODE, TAG_REGISTRY, word};
use crate::util::{arg_string, dom_error, string_or_null};

/// The 8 hyphenated names reserved by SVG/MathML (HTML §4.13.2).
const FORBIDDEN_NAMES: &[&str] = &[
    "annotation-xml",
    "color-profile",
    "font-face",
    "font-face-src",
    "font-face-uri",
    "font-face-format",
    "font-face-name",
    "missing-glyph",
];

/// Returns `true` if `name` is a valid custom element name (HTML §4.13.2).
pub(crate) fn is_valid_custom_element_name(name: &str) -> bool {
    let mut chars = name.chars();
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
            continue;
        }
        if !is_pcen_char(c) {
            return false;
        }
    }
    has_hyphen && !FORBIDDEN_NAMES.contains(&name)
}

fn is_pcen_char(c: char) -> bool {
    matches!(
        c,
        '-' | '.'
            | '0'..='9'
            | '_'
            | 'a'..='z'
            | '\u{B7}'
            | '\u{C0}'..='\u{D6}'
            | '\u{D8}'..='\u{F6}'
            | '\u{F8}'..='\u{37D}'
            | '\u{37F}'..='\u{1FFF}'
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

/// Lifecycle state of an individual custom-element candidate node.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum CustomState {
    Upgrading,
    Custom { realm_index: usize, def_index: usize },
    Failed,
}

/// One registered custom element definition (HTML §4.13.3).
pub(crate) struct CustomElementDef {
    pub name: String,
    pub constructor: ObjRef,
    pub prototype: ObjRef,
    pub observed_attributes: Vec<String>,
    pub connected_callback: Option<Value>,
    pub disconnected_callback: Option<Value>,
    pub adopted_callback: Option<Value>,
    pub attribute_changed_callback: Option<Value>,
    /// Upgrade construction stack: nodes currently being upgraded via `super()`.
    pub constructing: Vec<NodeId>,
}

/// Per-realm `CustomElementRegistry` state (stored inside `RealmData`).
#[derive(Default)]
pub(crate) struct CustomElementsState {
    pub defs: Vec<CustomElementDef>,
    pub by_name: HashMap<String, usize>,
    pub by_ctor: HashMap<ObjRef, usize>,
    /// Pending `whenDefined(name)` promises and their resolve functions.
    pub when_defined: HashMap<String, Vec<(Value, Value)>>,
    /// Re-entrancy guard for `define()`.
    pub defining: bool,
}

impl CustomElementsState {
    pub(crate) fn trace(&self, mark: &mut dyn FnMut(Value)) {
        for def in &self.defs {
            mark(Value::object(def.constructor));
            mark(Value::object(def.prototype));
            if let Some(cb) = def.connected_callback {
                mark(cb);
            }
            if let Some(cb) = def.disconnected_callback {
                mark(cb);
            }
            if let Some(cb) = def.adopted_callback {
                mark(cb);
            }
            if let Some(cb) = def.attribute_changed_callback {
                mark(cb);
            }
        }
        for list in self.when_defined.values() {
            for &(promise, resolve) in list {
                mark(promise);
                mark(resolve);
            }
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.defs.is_empty()
    }
}

// ----- Promise helpers (pure Rust over %Promise%) -----

static CAPTURE_RESOLVERS: NativeSpec = NativeSpec::function("", 2, capture_resolvers);

fn capture_resolvers(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let holder = args.captured(cx, 0);
    if let Some(arr) = holder.as_object() {
        let _ = cx.set(arr, PropKey::Index(0), args.get(cx, 0), holder);
        let _ = cx.set(arr, PropKey::Index(1), args.get(cx, 1), holder);
    }
    Ok(Value::UNDEFINED)
}

/// Creates `(promise, resolve, reject)` using the current realm's `Promise`.
fn make_deferred(cx: &mut Cx<'_>) -> JsResult<(Value, Value, Value)> {
    let mark = cx.roots_mark();
    let holder = cx.new_array(2);
    cx.root(Value::object(holder));
    let exec = cx.native_function_with(&CAPTURE_RESOLVERS, "", &[Value::object(holder)]);
    cx.root(Value::object(exec));
    let promise_ctor = Value::object(cx.intrinsic(Intrinsic::Promise));
    let promise = cx.construct(promise_ctor, &[Value::object(exec)], promise_ctor)?;
    cx.root(promise);
    let resolve = cx.get(holder, PropKey::Index(0), Value::object(holder))?;
    let reject = cx.get(holder, PropKey::Index(1), Value::object(holder))?;
    cx.reset_roots(mark);
    Ok((promise, resolve, reject))
}

fn resolved_promise(cx: &mut Cx<'_>, value: Value) -> JsResult<Value> {
    let mark = cx.roots_mark();
    cx.root(value);
    let (promise, resolve, _) = make_deferred(cx)?;
    cx.root(promise);
    cx.root(resolve);
    let _ = cx.call(resolve, Value::UNDEFINED, &[value])?;
    cx.reset_roots(mark);
    Ok(promise)
}

fn rejected_promise(cx: &mut Cx<'_>, reason: Value) -> JsResult<Value> {
    let mark = cx.roots_mark();
    cx.root(reason);
    let (promise, _, reject) = make_deferred(cx)?;
    cx.root(promise);
    cx.root(reject);
    let _ = cx.call(reject, Value::UNDEFINED, &[reason])?;
    cx.reset_roots(mark);
    Ok(promise)
}

// ----- Window.customElements & CustomElementRegistry -----

/// `window.customElements`.
pub(crate) fn w_custom_elements(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    crate::window::this_window(cx, this)?;
    let existing = host!(cx).realm.custom_elements_obj;
    if existing.is_object() {
        return Ok(existing);
    }
    let proto = proto_of(cx, Iface::CustomElementRegistry);
    let obj = cx.new_host_object(proto, word(TAG_REGISTRY, 1), &[]);
    host!(cx).realm.custom_elements_obj = Value::object(obj);
    Ok(Value::object(obj))
}

fn this_registry(cx: &mut Cx<'_>, this: Value) -> JsResult<()> {
    crate::binding::this_tagged(cx, this, TAG_REGISTRY).map(|_| ())
}

fn read_callback(cx: &mut Cx<'_>, proto: ObjRef, name: &str) -> JsResult<Option<Value>> {
    let v = cx.get_named(proto, name)?;
    if v.is_undefined() {
        return Ok(None);
    }
    if !cx.is_callable(v) {
        return Err(cx.type_error(&format!(
            "Failed to execute 'define' on 'CustomElementRegistry': The '{name}' callback is not a function."
        )));
    }
    Ok(Some(v))
}

fn read_observed_attributes(cx: &mut Cx<'_>, ctor: ObjRef) -> JsResult<Vec<String>> {
    let val = cx.get_named(ctor, "observedAttributes")?;
    if val.is_undefined() {
        return Ok(Vec::new());
    }
    let mark = cx.roots_mark();
    cx.root(val);
    let array_ctor = cx.intrinsic(Intrinsic::Array);
    let from_fn = cx.get_named(array_ctor, "from")?;
    let arr = cx.call(from_fn, Value::object(array_ctor), &[val])?;
    cx.root(arr);
    let items = cx.list_from_array_like(arr)?;
    let mut out = Vec::with_capacity(items.len().min(64));
    for item in items {
        let s = cx.to_rust_string(item)?;
        if out.try_reserve(1).is_err() {
            cx.reset_roots(mark);
            return Err(cx.range_error("observedAttributes too large"));
        }
        out.push(s);
    }
    cx.reset_roots(mark);
    Ok(out)
}

fn ce_define(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    this_registry(cx, this)?;
    let name = arg_string(cx, &args, 0)?;
    let ctor_val = args.get(cx, 1);
    let options = args.get(cx, 2);

    if !cx.is_constructor(ctor_val) {
        return Err(cx.type_error(
            "Failed to execute 'define' on 'CustomElementRegistry': parameter 2 is not a constructor.",
        ));
    }
    let Some(ctor_obj) = ctor_val.as_object() else {
        return Err(cx.type_error(
            "Failed to execute 'define' on 'CustomElementRegistry': parameter 2 is not a constructor.",
        ));
    };
    if !is_valid_custom_element_name(&name) {
        return Err(dom_error(
            cx,
            "SyntaxError",
            &format!("Failed to execute 'define' on 'CustomElementRegistry': '{name}' is not a valid custom element name."),
        ));
    }

    {
        let h = host!(cx);
        let reg = &h.realm.custom_elements;
        if reg.defining {
            return Err(dom_error(
                cx,
                "NotSupportedError",
                "Failed to execute 'define' on 'CustomElementRegistry': element definition is already running.",
            ));
        }
        if reg.by_name.contains_key(&name) {
            return Err(dom_error(
                cx,
                "NotSupportedError",
                &format!("Failed to execute 'define' on 'CustomElementRegistry': the name '{name}' has already been used with this registry."),
            ));
        }
        if reg.by_ctor.contains_key(&ctor_obj) {
            return Err(dom_error(
                cx,
                "NotSupportedError",
                "Failed to execute 'define' on 'CustomElementRegistry': this constructor has already been used with this registry.",
            ));
        }
    }

    if !options.is_undefined() && !options.is_null() {
        let Some(opt_obj) = options.as_object() else {
            return Err(cx.type_error(
                "Failed to execute 'define' on 'CustomElementRegistry': parameter 3 is not an object.",
            ));
        };
        let extends = cx.get_named(opt_obj, "extends")?;
        if !extends.is_undefined() {
            return Err(dom_error(
                cx,
                "NotSupportedError",
                "Failed to execute 'define' on 'CustomElementRegistry': customized built-in elements ('extends') are not supported.",
            ));
        }
    }

    struct Extracted {
        proto: ObjRef,
        connected: Option<Value>,
        disconnected: Option<Value>,
        adopted: Option<Value>,
        attr_changed: Option<Value>,
        observed: Vec<String>,
    }

    host!(cx).realm.custom_elements.defining = true;
    let mark = cx.roots_mark();
    cx.root(ctor_val);
    let extract: JsResult<Extracted> = (|| {
        let proto_val = cx.get_named(ctor_obj, "prototype")?;
        let Some(proto_obj) = proto_val.as_object() else {
            return Err(cx.type_error(
                "Failed to execute 'define' on 'CustomElementRegistry': constructor prototype is not an object.",
            ));
        };
        cx.root(proto_val);
        let connected = read_callback(cx, proto_obj, "connectedCallback")?;
        if let Some(v) = connected {
            cx.root(v);
        }
        let disconnected = read_callback(cx, proto_obj, "disconnectedCallback")?;
        if let Some(v) = disconnected {
            cx.root(v);
        }
        let adopted = read_callback(cx, proto_obj, "adoptedCallback")?;
        if let Some(v) = adopted {
            cx.root(v);
        }
        let attr_changed = read_callback(cx, proto_obj, "attributeChangedCallback")?;
        if let Some(v) = attr_changed {
            cx.root(v);
        }
        let observed = if attr_changed.is_some() {
            read_observed_attributes(cx, ctor_obj)?
        } else {
            Vec::new()
        };
        Ok(Extracted {
            proto: proto_obj,
            connected,
            disconnected,
            adopted,
            attr_changed,
            observed,
        })
    })();
    if let Some(h) = host_opt(cx) {
        h.realm.custom_elements.defining = false;
    }
    let Extracted {
        proto: proto_obj,
        connected: connected_callback,
        disconnected: disconnected_callback,
        adopted: adopted_callback,
        attr_changed: attribute_changed_callback,
        observed: observed_attributes,
    } = match extract {
        Ok(v) => v,
        Err(t) => {
            cx.reset_roots(mark);
            return Err(t);
        }
    };

    let (doc_root, waiters) = {
        let h = host!(cx);
        let idx = h.realm.custom_elements.defs.len();
        h.realm.custom_elements.defs.push(CustomElementDef {
            name: name.clone(),
            constructor: ctor_obj,
            prototype: proto_obj,
            observed_attributes,
            connected_callback,
            disconnected_callback,
            adopted_callback,
            attribute_changed_callback,
            constructing: Vec::new(),
        });
        h.realm.custom_elements.by_name.insert(name.clone(), idx);
        h.realm.custom_elements.by_ctor.insert(ctor_obj, idx);
        let waiters = h.realm.custom_elements.when_defined.remove(&name).unwrap_or_default();
        let doc_root = h.realm.doc.unwrap_or_else(|| h.doc.root());
        (doc_root, waiters)
    };

    // Upgrade existing connected matching elements in shadow-including tree order.
    upgrade_matching_in_tree(cx, doc_root, Some(&name))?;

    // Resolve any pending `whenDefined(name)` promises with `constructor`.
    for (promise, resolve) in waiters {
        cx.root(promise);
        cx.root(resolve);
        let _ = cx.call(resolve, Value::UNDEFINED, &[ctor_val]);
    }

    cx.reset_roots(mark);
    Ok(Value::UNDEFINED)
}

fn ce_get(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    this_registry(cx, this)?;
    let name = arg_string(cx, &args, 0)?;
    let h = host!(cx);
    Ok(match h.realm.custom_elements.by_name.get(&name).copied() {
        Some(idx) => h
            .realm
            .custom_elements
            .defs
            .get(idx)
            .map_or(Value::UNDEFINED, |d| Value::object(d.constructor)),
        None => Value::UNDEFINED,
    })
}

fn ce_get_name(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    this_registry(cx, this)?;
    let ctor = args.get(cx, 0);
    let Some(obj) = ctor.as_object() else {
        return Ok(Value::NULL);
    };
    let name = {
        let h = host!(cx);
        h.realm
            .custom_elements
            .by_ctor
            .get(&obj)
            .and_then(|&idx| h.realm.custom_elements.defs.get(idx))
            .map(|d| d.name.clone())
    };
    Ok(string_or_null(cx, name.as_deref()))
}

fn ce_when_defined(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    this_registry(cx, this)?;
    let name = match arg_string(cx, &args, 0) {
        Ok(s) => s,
        Err(Thrown::Exception) => {
            let err = cx.take_exception();
            return rejected_promise(cx, err);
        }
        Err(t) => return Err(t),
    };
    if !is_valid_custom_element_name(&name) {
        let _ = dom_error(
            cx,
            "SyntaxError",
            &format!("Failed to execute 'whenDefined' on 'CustomElementRegistry': '{name}' is not a valid custom element name."),
        );
        let err = cx.take_exception();
        return rejected_promise(cx, err);
    }
    let existing = {
        let h = host!(cx);
        h.realm
            .custom_elements
            .by_name
            .get(&name)
            .and_then(|&idx| h.realm.custom_elements.defs.get(idx))
            .map(|d| Value::object(d.constructor))
    };
    if let Some(ctor) = existing {
        return resolved_promise(cx, ctor);
    }
    let (promise, resolve, _) = make_deferred(cx)?;
    host!(cx)
        .realm
        .custom_elements
        .when_defined
        .entry(name)
        .or_default()
        .push((promise, resolve));
    Ok(promise)
}

fn ce_upgrade(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    this_registry(cx, this)?;
    let root = arg_node(cx, &args, 0, "upgrade")?;
    upgrade_matching_in_tree(cx, root, None)?;
    Ok(Value::UNDEFINED)
}

pub(crate) static CUSTOM_ELEMENT_REGISTRY: Interface = Interface {
    methods: &[
        op!("define", 2, ce_define),
        op!("get", 1, ce_get),
        op!("getName", 1, ce_get_name),
        op!("whenDefined", 1, ce_when_defined),
        op!("upgrade", 1, ce_upgrade),
    ],
    ..Interface::new("CustomElementRegistry", None)
};

// ----- Constructible HTMLElement (`super()` for custom elements) -----

/// Constructor for `HTMLElement` (HTML §4.13.3): callable only with `new`
/// via a subclass registered in `window.customElements`.
pub(crate) fn html_element_ctor(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    if !args.is_construct() {
        return Err(cx.type_error("Illegal constructor"));
    }
    let Some(new_target_obj) = args.new_target.as_object() else {
        return Err(cx.type_error("Illegal constructor"));
    };

    // Look up definition matching `new.target`.
    let lookup = {
        let h = host!(cx);
        let realm_index = h.realm_index;
        h.realm
            .custom_elements
            .by_ctor
            .get(&new_target_obj)
            .copied()
            .and_then(|def_index| {
                let def = h.realm.custom_elements.defs.get_mut(def_index)?;
                let upgrade_node = def.constructing.pop();
                let proto = def.prototype;
                let name = def.name.clone();
                Some((realm_index, def_index, upgrade_node, proto, name))
            })
    };

    let Some((realm_index, def_index, upgrade_node, proto, name)) = lookup else {
        return Err(cx.type_error("Illegal constructor"));
    };

    if let Some(node) = upgrade_node {
        // Upgrade path: reuse existing node & wrapper, update prototype.
        let wrapper = wrap(cx, node);
        if let Some(o) = wrapper.as_object() {
            let _ = cx.set_prototype_of(o, Value::object(proto));
        }
        return Ok(wrapper);
    }

    // Author `new MyElement()` path: create a new HTML element and wrapper.
    let node = {
        let h = host!(cx);
        let doc = h.realm.doc.unwrap_or_else(|| h.doc.root());
        let atom = h.doc.intern(&name);
        let node = h.doc.create_element(Namespace::Html, atom);
        crate::dom::owned_by(h, node, doc);
        h.custom_element_nodes.insert(
            node,
            CustomState::Custom {
                realm_index,
                def_index,
            },
        );
        node
    };
    let object = cx.new_host_object(Value::object(proto), word(TAG_NODE, node.get()), &[]);
    if let Some(h) = host_opt(cx) {
        h.wrappers.insert(node.get(), object);
    }
    Ok(Value::object(object))
}

/// If `local` is a registered custom element in the current realm, constructs
/// it for `document.createElement` / `createElementNS`. Returns `Ok(None)` if
/// not registered.
pub(crate) fn try_create_element(
    cx: &mut Cx<'_>,
    doc: NodeId,
    local: &str,
) -> JsResult<Option<Value>> {
    let ctor = {
        let Some(h) = host_opt(cx) else {
            return Ok(None);
        };
        if h.realm.custom_elements.is_empty() {
            return Ok(None);
        }
        h.realm
            .custom_elements
            .by_name
            .get(local)
            .and_then(|&idx| h.realm.custom_elements.defs.get(idx))
            .map(|d| Value::object(d.constructor))
    };
    let Some(ctor) = ctor else {
        return Ok(None);
    };
    let mark = cx.roots_mark();
    cx.root(ctor);
    let result = cx.construct(ctor, &[], ctor);
    cx.reset_roots(mark);
    match result {
        Ok(val) => {
            if let Some(node) = crate::binding::node_of(cx, val)
                && let Some(h) = host_opt(cx)
                && h.node_document(node) != doc
            {
                crate::docs::adopt(h, node, doc);
            }
            Ok(Some(val))
        }
        Err(Thrown::Exception) => {
            // HTML §4.5 "create an element" step 6.1.3: report exception and
            // fall back to an un-upgraded HTMLUnknownElement.
            let exc = cx.take_exception();
            report_exception(cx, exc);
            let node = {
                let h = host!(cx);
                let atom = h.doc.intern(local);
                let node = h.doc.create_element(Namespace::Html, atom);
                crate::dom::owned_by(h, node, doc);
                h.custom_element_nodes.insert(node, CustomState::Failed);
                node
            };
            let proto = proto_of(cx, Iface::HTMLUnknownElement);
            let object = cx.new_host_object(proto, word(TAG_NODE, node.get()), &[]);
            if let Some(h) = host_opt(cx) {
                h.wrappers.insert(node.get(), object);
            }
            Ok(Some(Value::object(object)))
        }
        Err(t) => Err(t),
    }
}

// ----- Shadow-including tree walks & upgrades -----

/// Collects `root` and all its shadow-including descendants in tree order.
pub(crate) fn shadow_including_descendants(doc: &Document, roots: &[NodeId]) -> Vec<NodeId> {
    let mut out = Vec::new();
    let limit = doc.node_count().saturating_add(1);
    let mut stack: Vec<NodeId> = Vec::new();
    for &r in roots.iter().rev() {
        stack.push(r);
    }
    while let Some(node) = stack.pop() {
        if out.len() >= limit {
            break;
        }
        out.push(node);
        // Push light children in reverse so first child pops first, and push
        // shadow root BEFORE light children (so shadow root pops FIRST after
        // the host, matching shadow-including tree order!).
        let mut children: Vec<NodeId> = doc.children(node).collect();
        children.reverse();
        stack.extend(children);
        if let Some(sr) = doc.shadow_root(node) {
            stack.push(sr);
        }
    }
    out
}

/// Upgrades all shadow-including inclusive descendants of `root` matching
/// `only_name` (or any registered definition when `only_name` is `None`).
pub(crate) fn upgrade_matching_in_tree(
    cx: &mut Cx<'_>,
    root: NodeId,
    only_name: Option<&str>,
) -> JsResult<()> {
    let candidates: Vec<NodeId> = {
        let Some(h) = host_opt(cx) else {
            return Ok(());
        };
        if h.realm.custom_elements.is_empty() {
            return Ok(());
        }
        let all = shadow_including_descendants(&h.doc, &[root]);
        all.into_iter()
            .filter(|&n| {
                if h.doc.kind(n) != NodeKind::Element
                    || h.doc.known_namespace(n) != Some(Namespace::Html)
                    || h.custom_element_nodes.contains_key(&n)
                {
                    return false;
                }
                let Some(en) = h.doc.element_name(n) else {
                    return false;
                };
                let local = h.doc.atom_str(en.local);
                match only_name {
                    Some(target) => local == target,
                    None => h.realm.custom_elements.by_name.contains_key(local),
                }
            })
            .collect()
    };
    for node in candidates {
        upgrade_element(cx, node)?;
    }
    Ok(())
}

/// Upgrades any un-upgraded connected custom elements in the active realm's
/// document (called after parsing steps when definitions exist).
pub(crate) fn upgrade_connected(cx: &mut Cx<'_>) -> JsResult<()> {
    let root = {
        let Some(h) = host_opt(cx) else {
            return Ok(());
        };
        if h.realm.custom_elements.is_empty() {
            return Ok(());
        }
        h.realm.doc.unwrap_or_else(|| h.doc.root())
    };
    upgrade_matching_in_tree(cx, root, None)
}

/// Upgrades a single HTML element `node` if it matches a registered custom
/// element definition and has not yet been upgraded (HTML §4.13.4).
pub(crate) fn upgrade_element(cx: &mut Cx<'_>, node: NodeId) -> JsResult<()> {
    let info = {
        let Some(h) = host_opt(cx) else {
            return Ok(());
        };
        if h.custom_element_nodes.contains_key(&node)
            || h.doc.kind(node) != NodeKind::Element
            || h.doc.known_namespace(node) != Some(Namespace::Html)
        {
            return Ok(());
        }
        let Some(en) = h.doc.element_name(node) else {
            return Ok(());
        };
        let local = h.doc.atom_str(en.local).to_string();
        let realm_index = h.realm_index_of(node);
        let found = h
            .realm_data(realm_index)
            .and_then(|r| {
                let def_index = *r.custom_elements.by_name.get(&local)?;
                let def = r.custom_elements.defs.get(def_index)?;
                Some((
                    def_index,
                    Value::object(def.constructor),
                    def.prototype,
                    def.observed_attributes.clone(),
                    def.attribute_changed_callback,
                    def.connected_callback,
                ))
            });
        let Some((def_index, ctor, proto, observed, attr_cb, conn_cb)) = found else {
            return Ok(());
        };
        h.custom_element_nodes.insert(node, CustomState::Upgrading);
        if let Some(def) = realm_def_mut(h, realm_index, def_index) {
            def.constructing.push(node);
        }
        (realm_index, def_index, ctor, proto, observed, attr_cb, conn_cb)
    };

    let (realm_index, def_index, ctor, proto, observed, attr_cb, conn_cb) = info;
    let mark = cx.roots_mark();
    cx.root(ctor);
    let constructed = cx.construct(ctor, &[], ctor);

    // Ensure construction stack is cleaned up if constructor threw before `super()`.
    if let Some(h) = host_opt(cx)
        && let Some(def) = realm_def_mut(h, realm_index, def_index)
        && def.constructing.last() == Some(&node)
    {
        def.constructing.pop();
    }

    match constructed {
        Ok(result) => {
            let matches_node = crate::binding::node_of(cx, result) == Some(node);
            if !matches_node {
                if let Some(h) = host_opt(cx) {
                    h.custom_element_nodes.insert(node, CustomState::Failed);
                }
                let err = cx.new_error(
                    feather_js::ErrorKind::TypeError,
                    "Custom element constructor returned a different element during upgrade.",
                );
                report_exception(cx, Value::object(err));
                cx.reset_roots(mark);
                return Ok(());
            }
            if let Some(o) = result.as_object() {
                let _ = cx.set_prototype_of(o, Value::object(proto));
            }
            if let Some(h) = host_opt(cx) {
                h.custom_element_nodes.insert(
                    node,
                    CustomState::Custom {
                        realm_index,
                        def_index,
                    },
                );
            }
            cx.root(result);

            // Step 6: fire attributeChangedCallback for each existing observed attribute.
            if let Some(cb) = attr_cb
                && !observed.is_empty()
            {
                let existing_attrs: Vec<(String, String)> = host_opt(cx).map_or_else(Vec::new, |h| {
                    h.doc
                        .attributes(node)
                        .iter()
                        .filter(|a| a.ns == feather_dom::AttrNamespace::None)
                        .filter_map(|a| {
                            let local = h.doc.atom_str(a.name);
                            if observed.iter().any(|o| o == local) {
                                Some((local.to_string(), h.doc.attr_value(a).to_string()))
                            } else {
                                None
                            }
                        })
                        .collect()
                });
                cx.root(cb);
                for (attr_name, attr_val) in existing_attrs {
                    let k = cx.string(&attr_name);
                    let v = cx.string(&attr_val);
                    call_reaction(cx, cb, result, &[k, Value::NULL, v])?;
                }
            }

            // Step 7: if connected, fire connectedCallback.
            let is_connected = host_opt(cx).is_some_and(|h| h.in_a_document(node));
            if is_connected
                && let Some(cb) = conn_cb
            {
                cx.root(cb);
                call_reaction(cx, cb, result, &[])?;
            }
        }
        Err(Thrown::Exception) => {
            if let Some(h) = host_opt(cx) {
                h.custom_element_nodes.insert(node, CustomState::Failed);
            }
            let exc = cx.take_exception();
            report_exception(cx, exc);
        }
        Err(t) => {
            cx.reset_roots(mark);
            return Err(t);
        }
    }
    cx.reset_roots(mark);
    Ok(())
}

// ----- Lifecycle reactions -----

fn realm_def_mut(
    h: &mut HostState,
    realm_index: usize,
    def_index: usize,
) -> Option<&mut CustomElementDef> {
    let data = if realm_index == h.realm_index {
        &mut h.realm
    } else {
        h.parked.get_mut(realm_index)?
    };
    data.custom_elements.defs.get_mut(def_index)
}

fn realm_def(
    h: &HostState,
    realm_index: usize,
    def_index: usize,
) -> Option<&CustomElementDef> {
    h.realm_data(realm_index)?.custom_elements.defs.get(def_index)
}

fn call_reaction(cx: &mut Cx<'_>, cb: Value, this: Value, args: &[Value]) -> JsResult<()> {
    match cx.call(cb, this, args) {
        Ok(_) => Ok(()),
        Err(Thrown::Exception) => {
            let exc = cx.take_exception();
            report_exception(cx, exc);
            Ok(())
        }
        Err(t) => Err(t),
    }
}

/// Returns the prototype for an already-upgraded custom element node if one
/// exists (fallback for `binding::wrap`).
pub(crate) fn custom_proto_for(h: &HostState, node: NodeId) -> Option<Value> {
    if let Some(&CustomState::Custom {
        realm_index,
        def_index,
    }) = h.custom_element_nodes.get(&node)
    {
        return realm_def(h, realm_index, def_index).map(|d| Value::object(d.prototype));
    }
    None
}

/// Called after `roots` became connected to a document: upgrades un-upgraded
/// elements and fires `connectedCallback` on already-upgraded custom elements
/// in shadow-including tree order.
pub(crate) fn notify_connected(cx: &mut Cx<'_>, roots: &[NodeId]) -> JsResult<()> {
    if roots.is_empty() {
        return Ok(());
    }
    let nodes: Vec<NodeId> = {
        let Some(h) = host_opt(cx) else {
            return Ok(());
        };
        let has_any_defs = !h.realm.custom_elements.is_empty()
            || !h.custom_element_nodes.is_empty()
            || h.parked.iter().any(|r| !r.custom_elements.is_empty());
        if !has_any_defs {
            return Ok(());
        }
        shadow_including_descendants(&h.doc, roots)
    };

    for node in nodes {
        let action = {
            let Some(h) = host_opt(cx) else {
                return Ok(());
            };
            if h.doc.kind(node) != NodeKind::Element || !h.in_a_document(node) {
                continue;
            }
            match h.custom_element_nodes.get(&node).copied() {
                Some(CustomState::Custom {
                    realm_index,
                    def_index,
                }) => realm_def(h, realm_index, def_index)
                    .and_then(|d| d.connected_callback)
                    .map(|cb| (false, Some(cb))),
                Some(CustomState::Upgrading | CustomState::Failed) => None,
                None => {
                    if h.doc.known_namespace(node) == Some(Namespace::Html) {
                        Some((true, None))
                    } else {
                        None
                    }
                }
            }
        };
        match action {
            Some((true, _)) => upgrade_element(cx, node)?,
            Some((false, Some(cb))) => {
                let mark = cx.roots_mark();
                let wrapper = wrap(cx, node);
                cx.root(wrapper);
                cx.root(cb);
                let res = call_reaction(cx, cb, wrapper, &[]);
                cx.reset_roots(mark);
                res?;
            }
            _ => {}
        }
    }
    Ok(())
}

/// Called after `roots` were disconnected from a document: fires
/// `disconnectedCallback` on upgraded custom elements in shadow-including tree
/// order.
pub(crate) fn notify_disconnected(cx: &mut Cx<'_>, roots: &[NodeId]) -> JsResult<()> {
    if roots.is_empty() {
        return Ok(());
    }
    let callbacks: Vec<(NodeId, Value)> = {
        let Some(h) = host_opt(cx) else {
            return Ok(());
        };
        if h.custom_element_nodes.is_empty() {
            return Ok(());
        }
        let all = shadow_including_descendants(&h.doc, roots);
        all.into_iter()
            .filter_map(|node| {
                let CustomState::Custom {
                    realm_index,
                    def_index,
                } = h.custom_element_nodes.get(&node).copied()?
                else {
                    return None;
                };
                let cb = realm_def(h, realm_index, def_index)?.disconnected_callback?;
                Some((node, cb))
            })
            .collect()
    };
    for (node, cb) in callbacks {
        let mark = cx.roots_mark();
        let wrapper = wrap(cx, node);
        cx.root(wrapper);
        cx.root(cb);
        let res = call_reaction(cx, cb, wrapper, &[]);
        cx.reset_roots(mark);
        res?;
    }
    Ok(())
}

/// Called when `node` (and its shadow-including descendants) is adopted from
/// `old_doc` to `new_doc`.
pub(crate) fn notify_adopted(
    cx: &mut Cx<'_>,
    root: NodeId,
    old_doc: NodeId,
    new_doc: NodeId,
) -> JsResult<()> {
    if old_doc == new_doc {
        return Ok(());
    }
    let callbacks: Vec<(NodeId, Value)> = {
        let Some(h) = host_opt(cx) else {
            return Ok(());
        };
        if h.custom_element_nodes.is_empty() {
            return Ok(());
        }
        let all = shadow_including_descendants(&h.doc, &[root]);
        all.into_iter()
            .filter_map(|node| {
                let CustomState::Custom {
                    realm_index,
                    def_index,
                } = h.custom_element_nodes.get(&node).copied()?
                else {
                    return None;
                };
                let cb = realm_def(h, realm_index, def_index)?.adopted_callback?;
                Some((node, cb))
            })
            .collect()
    };
    if callbacks.is_empty() {
        return Ok(());
    }
    let mark = cx.roots_mark();
    let old_val = wrap(cx, old_doc);
    let new_val = wrap(cx, new_doc);
    cx.root(old_val);
    cx.root(new_val);
    for (node, cb) in callbacks {
        let m2 = cx.roots_mark();
        let wrapper = wrap(cx, node);
        cx.root(wrapper);
        cx.root(cb);
        let res = call_reaction(cx, cb, wrapper, &[old_val, new_val]);
        cx.reset_roots(m2);
        res?;
    }
    cx.reset_roots(mark);
    Ok(())
}

/// Called when a null-namespace attribute `name` on `element` changes from
/// `old_value` to `new_value`.
pub(crate) fn notify_attribute_changed(
    cx: &mut Cx<'_>,
    element: NodeId,
    name: &str,
    old_value: Option<&str>,
    new_value: Option<&str>,
) -> JsResult<()> {
    let cb = {
        let Some(h) = host_opt(cx) else {
            return Ok(());
        };
        let Some(CustomState::Custom {
            realm_index,
            def_index,
        }) = h.custom_element_nodes.get(&element).copied()
        else {
            return Ok(());
        };
        let Some(def) = realm_def(h, realm_index, def_index) else {
            return Ok(());
        };
        if !def.observed_attributes.iter().any(|a| a == name) {
            return Ok(());
        }
        def.attribute_changed_callback
    };
    let Some(cb) = cb else {
        return Ok(());
    };
    let mark = cx.roots_mark();
    let wrapper = wrap(cx, element);
    cx.root(wrapper);
    cx.root(cb);
    let n = cx.string(name);
    cx.root(n);
    let old_v = string_or_null(cx, old_value);
    cx.root(old_v);
    let new_v = string_or_null(cx, new_value);
    cx.root(new_v);
    let res = call_reaction(cx, cb, wrapper, &[n, old_v, new_v]);
    cx.reset_roots(mark);
    res
}
