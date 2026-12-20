//! Table-driven Web IDL bindings.
//!
//! Every interface is a static [`Interface`]: its name, parent, attributes
//! (getter and optional setter), reflected content attributes, operations
//! and constants. [`install`] builds, once per realm, a prototype object
//! and an interface object for each, chained as the IDL says, and puts the
//! interface objects on the global. Operations are made when first read
//! (`define_functions`); accessors are made at once.
//!
//! Reflected content attributes (`id`, `href`, `disabled`, `tabIndex`,
//! ...) are one generic getter and setter, told which attribute they
//! reflect by a captured value, so the hundreds of them in HTML cost one
//! table row each and no code.

use feather_dom::{NodeId, NodeKind};
use feather_js::{
    ATTR_HIDDEN, Args, Cx, Descriptor, Intrinsic, JsResult, NativeSpec, ObjRef,
    Value, WellKnown,
};

use crate::host::{HostState, TAG_NODE, word};
use crate::{dom, elements, event, misc, collections, window};

/// A getter and an optional setter.
pub(crate) struct Attr {
    pub get: NativeSpec,
    pub set: Option<NativeSpec>,
}

/// How a content attribute is reflected (HTML 2.6.1).
#[derive(Clone, Copy)]
pub(crate) enum ReflectKind {
    /// `DOMString`: the attribute's value, or the empty string.
    Str,
    /// `boolean`: present or not.
    Bool,
    /// `long` with a default.
    Long(i32),
    /// `unsigned long` with a default.
    ULong(u32),
    /// A URL resolved against the document's base.
    Url,
    /// An enumerated attribute: the keywords, the value for a missing
    /// attribute, the value for an invalid one.
    Enum(&'static [&'static str], &'static str, &'static str),
    /// `DOMString?`: null when absent.
    NullableStr,
}

pub(crate) struct Reflect {
    /// The IDL attribute.
    pub name: &'static str,
    /// The content attribute (lowercase).
    pub attr: &'static str,
    pub kind: ReflectKind,
}

pub(crate) const fn reflect(name: &'static str, attr: &'static str, kind: ReflectKind) -> Reflect {
    Reflect { name, attr, kind }
}

pub(crate) struct Interface {
    pub name: &'static str,
    pub parent: Option<Iface>,
    /// The constructor; `None` makes `new X()` a TypeError (Illegal
    /// constructor).
    pub ctor: Option<NativeSpec>,
    pub attrs: &'static [Attr],
    pub reflects: &'static [Reflect],
    pub methods: &'static [NativeSpec],
    pub consts: &'static [(&'static str, f64)],
    /// Operations of the interface object itself (`URL.parse`).
    pub statics: &'static [NativeSpec],
}

impl Interface {
    pub(crate) const fn new(name: &'static str, parent: Option<Iface>) -> Interface {
        Interface {
            name,
            parent,
            ctor: None,
            attrs: &[],
            reflects: &[],
            methods: &[],
            consts: &[],
            statics: &[],
        }
    }
}

/// A getter-only attribute.
pub(crate) const fn ro(name: &'static str, get: feather_js::NativeFn) -> Attr {
    Attr {
        get: NativeSpec::function(name, 0, get),
        set: None,
    }
}

/// A read-write attribute.
pub(crate) const fn rw(
    name: &'static str,
    get: feather_js::NativeFn,
    set: feather_js::NativeFn,
) -> Attr {
    Attr {
        get: NativeSpec::function(name, 0, get),
        set: Some(NativeSpec::function(name, 1, set)),
    }
}

pub(crate) const fn method(name: &'static str, length: u8, f: feather_js::NativeFn) -> NativeSpec {
    NativeSpec::function(name, length, f)
}

/// An operation whose first `length` arguments are required (Web IDL
/// overload resolution, step 4: too few arguments is a TypeError). The
/// check is a small function made for each operation, so the tables stay
/// static.
macro_rules! op {
    ($name:literal, 0, $f:path) => {
        $crate::binding::method($name, 0, $f)
    };
    ($name:literal, $len:literal, $f:path) => {{
        fn checked(
            cx: &mut feather_js::Cx<'_>,
            this: feather_js::Value,
            args: feather_js::Args,
        ) -> feather_js::JsResult<feather_js::Value> {
            if args.len() < $len {
                return Err($crate::binding::too_few_arguments(cx, $name, $len, args.len()));
            }
            $f(cx, this, args)
        }
        $crate::binding::method($name, $len, checked)
    }};
}
pub(crate) use op;

/// The TypeError of an operation called with too few arguments.
#[cold]
pub(crate) fn too_few_arguments(cx: &mut Cx<'_>, name: &str, required: usize, given: usize) -> feather_js::Thrown {
    let s = if required == 1 { "" } else { "s" };
    cx.type_error(&format!(
        "Failed to execute '{name}': {required} argument{s} required, but only {given} present."
    ))
}

macro_rules! interfaces {
    ($($id:ident => $def:expr,)*) => {
        /// Every interface, parents before children.
        #[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
        #[repr(u16)]
        #[allow(clippy::upper_case_acronyms)] // Web IDL's names.
        pub(crate) enum Iface { $($id,)* }

        pub(crate) const ALL: &[Iface] = &[$(Iface::$id,)*];

        pub(crate) fn interface(id: Iface) -> &'static Interface {
            match id { $(Iface::$id => &$def,)* }
        }
    };
}

interfaces! {
    EventTarget => event::EVENT_TARGET,
    Node => dom::NODE,
    Document => dom::DOCUMENT,
    HTMLDocument => dom::HTML_DOCUMENT,
    XMLDocument => dom::XML_DOCUMENT,
    DocumentFragment => dom::DOCUMENT_FRAGMENT,
    ShadowRoot => dom::SHADOW_ROOT,
    DocumentType => dom::DOCUMENT_TYPE,
    CharacterData => dom::CHARACTER_DATA,
    Text => dom::TEXT,
    CDATASection => dom::CDATA_SECTION,
    Comment => dom::COMMENT,
    ProcessingInstruction => dom::PROCESSING_INSTRUCTION,
    Element => dom::ELEMENT,
    Attr => dom::ATTR,
    HTMLElement => elements::HTML_ELEMENT,
    HTMLUnknownElement => elements::HTML_UNKNOWN,
    HTMLHtmlElement => elements::HTML_HTML,
    HTMLHeadElement => elements::HTML_HEAD,
    HTMLTitleElement => elements::HTML_TITLE,
    HTMLBaseElement => elements::HTML_BASE,
    HTMLLinkElement => elements::HTML_LINK,
    HTMLMetaElement => elements::HTML_META,
    HTMLStyleElement => elements::HTML_STYLE,
    HTMLBodyElement => elements::HTML_BODY,
    HTMLHeadingElement => elements::HTML_HEADING,
    HTMLParagraphElement => elements::HTML_PARAGRAPH,
    HTMLHRElement => elements::HTML_HR,
    HTMLPreElement => elements::HTML_PRE,
    HTMLQuoteElement => elements::HTML_QUOTE,
    HTMLOListElement => elements::HTML_OLIST,
    HTMLUListElement => elements::HTML_ULIST,
    HTMLMenuElement => elements::HTML_MENU,
    HTMLLIElement => elements::HTML_LI,
    HTMLDListElement => elements::HTML_DLIST,
    HTMLDivElement => elements::HTML_DIV,
    HTMLAnchorElement => elements::HTML_ANCHOR,
    HTMLDataElement => elements::HTML_DATA,
    HTMLTimeElement => elements::HTML_TIME,
    HTMLSpanElement => elements::HTML_SPAN,
    HTMLBRElement => elements::HTML_BR,
    HTMLModElement => elements::HTML_MOD,
    HTMLPictureElement => elements::HTML_PICTURE,
    HTMLSourceElement => elements::HTML_SOURCE,
    HTMLImageElement => elements::HTML_IMAGE,
    HTMLIFrameElement => elements::HTML_IFRAME,
    HTMLEmbedElement => elements::HTML_EMBED,
    HTMLObjectElement => elements::HTML_OBJECT,
    HTMLMediaElement => elements::HTML_MEDIA,
    HTMLVideoElement => elements::HTML_VIDEO,
    HTMLAudioElement => elements::HTML_AUDIO,
    HTMLTrackElement => elements::HTML_TRACK,
    HTMLMapElement => elements::HTML_MAP,
    HTMLAreaElement => elements::HTML_AREA,
    HTMLTableElement => elements::HTML_TABLE,
    HTMLTableCaptionElement => elements::HTML_TABLE_CAPTION,
    HTMLTableColElement => elements::HTML_TABLE_COL,
    HTMLTableSectionElement => elements::HTML_TABLE_SECTION,
    HTMLTableRowElement => elements::HTML_TABLE_ROW,
    HTMLTableCellElement => elements::HTML_TABLE_CELL,
    HTMLFormElement => elements::HTML_FORM,
    HTMLLabelElement => elements::HTML_LABEL,
    HTMLInputElement => elements::HTML_INPUT,
    HTMLButtonElement => elements::HTML_BUTTON,
    HTMLSelectElement => elements::HTML_SELECT,
    HTMLDataListElement => elements::HTML_DATALIST,
    HTMLOptGroupElement => elements::HTML_OPTGROUP,
    HTMLOptionElement => elements::HTML_OPTION,
    HTMLTextAreaElement => elements::HTML_TEXTAREA,
    HTMLOutputElement => elements::HTML_OUTPUT,
    HTMLProgressElement => elements::HTML_PROGRESS,
    HTMLMeterElement => elements::HTML_METER,
    HTMLFieldSetElement => elements::HTML_FIELDSET,
    HTMLLegendElement => elements::HTML_LEGEND,
    HTMLDetailsElement => elements::HTML_DETAILS,
    HTMLDialogElement => elements::HTML_DIALOG,
    HTMLScriptElement => elements::HTML_SCRIPT,
    HTMLTemplateElement => elements::HTML_TEMPLATE,
    HTMLSlotElement => elements::HTML_SLOT,
    HTMLCanvasElement => elements::HTML_CANVAS,
    HTMLFrameSetElement => elements::HTML_FRAMESET,
    HTMLFrameElement => elements::HTML_FRAME,
    HTMLDirectoryElement => elements::HTML_DIRECTORY,
    HTMLFontElement => elements::HTML_FONT,
    HTMLMarqueeElement => elements::HTML_MARQUEE,
    HTMLParamElement => elements::HTML_PARAM,
    SVGElement => elements::SVG_ELEMENT,
    SVGGraphicsElement => elements::SVG_GRAPHICS,
    SVGSVGElement => elements::SVG_SVG,
    MathMLElement => elements::MATHML_ELEMENT,
    Event => event::EVENT,
    CustomEvent => event::CUSTOM_EVENT,
    UIEvent => event::UI_EVENT,
    FocusEvent => event::FOCUS_EVENT,
    MouseEvent => event::MOUSE_EVENT,
    WheelEvent => event::WHEEL_EVENT,
    PointerEvent => event::POINTER_EVENT,
    KeyboardEvent => event::KEYBOARD_EVENT,
    InputEvent => event::INPUT_EVENT,
    CompositionEvent => event::COMPOSITION_EVENT,
    ErrorEvent => event::ERROR_EVENT,
    PromiseRejectionEvent => event::PROMISE_REJECTION_EVENT,
    HashChangeEvent => event::HASH_CHANGE_EVENT,
    PopStateEvent => event::POP_STATE_EVENT,
    MessageEvent => event::MESSAGE_EVENT,
    ProgressEvent => event::PROGRESS_EVENT,
    StorageEvent => event::STORAGE_EVENT,
    CloseEvent => event::CLOSE_EVENT,
    SecurityPolicyViolationEvent => event::SECURITY_POLICY_VIOLATION_EVENT,
    PageTransitionEvent => event::PAGE_TRANSITION_EVENT,
    BeforeUnloadEvent => event::BEFORE_UNLOAD_EVENT,
    SubmitEvent => event::SUBMIT_EVENT,
    FormDataEvent => event::FORM_DATA_EVENT,
    ToggleEvent => event::TOGGLE_EVENT,
    AnimationEvent => event::ANIMATION_EVENT,
    TransitionEvent => event::TRANSITION_EVENT,
    ValidityState => crate::forms::VALIDITY_STATE,
    NodeList => collections::NODE_LIST,
    HTMLCollection => collections::HTML_COLLECTION,
    HTMLFormControlsCollection => collections::HTML_FORM_CONTROLS_COLLECTION,
    HTMLOptionsCollection => collections::HTML_OPTIONS_COLLECTION,
    HTMLAllCollection => collections::HTML_ALL_COLLECTION,
    RadioNodeList => collections::RADIO_NODE_LIST,
    DOMTokenList => collections::DOM_TOKEN_LIST,
    NamedNodeMap => collections::NAMED_NODE_MAP,
    DOMStringMap => collections::DOM_STRING_MAP,
    CSSStyleDeclaration => collections::CSS_STYLE_DECLARATION,
    Storage => collections::STORAGE,
    DOMImplementation => crate::docs::DOM_IMPLEMENTATION,
    DOMParser => crate::docs::DOM_PARSER,
    XMLSerializer => crate::docs::XML_SERIALIZER,
    MutationObserver => misc::MUTATION_OBSERVER,
    MutationRecord => misc::MUTATION_RECORD,
    AbstractRange => misc::ABSTRACT_RANGE,
    Range => misc::RANGE,
    StaticRange => misc::STATIC_RANGE,
    NodeFilter => misc::NODE_FILTER,
    NodeIterator => misc::NODE_ITERATOR,
    TreeWalker => misc::TREE_WALKER,
    URL => misc::URL,
    URLSearchParams => misc::URL_SEARCH_PARAMS,
    Window => window::WINDOW,
    Location => window::LOCATION,
    Navigator => window::NAVIGATOR,
    History => window::HISTORY,
    Screen => window::SCREEN,
    Performance => window::PERFORMANCE,
    CustomElementRegistry => crate::custom_elements::CUSTOM_ELEMENT_REGISTRY,
}

/// What a realm's bindings keep: prototypes and interface objects, and a
/// few objects native code needs.
#[derive(Default)]
pub(crate) struct RealmData {
    pub protos: Vec<Value>,
    pub ctors: Vec<Value>,
    pub window: Value,
    pub dom_exception: Value,
    /// The handler of the proxies that give collections their indexed and
    /// named properties.
    pub collection_handler: Value,
    pub document: Value,
    pub location: Value,
    pub navigator: Value,
    pub geolocation: Value,
    pub history: Value,
    pub screen: Value,
    pub performance: Value,
    pub console: Value,
    pub local_storage: Value,
    pub session_storage: Value,
    pub implementation: Value,
    pub on_error: Value,
    /// `(x, y, w, h) => new DOMRect(...)` and `(array) => DOMRectList`.
    pub make_rect: Value,
    pub make_rect_list: Value,
    /// Native helpers handed to the prelude, kept for natives to call.
    pub helpers: Vec<Value>,
    /// A frame's realm: its window's document (`None`: the page's).
    pub doc: Option<NodeId>,
    /// A frame's realm: the frame.
    pub frame: Option<u32>,
    /// `window.customElements` object for this realm.
    pub custom_elements_obj: Value,
    /// `CustomElementRegistry` state for this realm.
    pub custom_elements: crate::custom_elements::CustomElementsState,
    /// Microtask helper that dispatches queued `slotchange` events.
    pub slotchange_helper: Value,
}

impl RealmData {
    pub(crate) fn trace(&self, mark: &mut dyn FnMut(Value)) {
        for &v in self.protos.iter().chain(self.ctors.iter()).chain(self.helpers.iter()) {
            mark(v);
        }
        for v in [
            self.window,
            self.dom_exception,
            self.collection_handler,
            self.document,
            self.location,
            self.navigator,
            self.geolocation,
            self.history,
            self.screen,
            self.performance,
            self.console,
            self.local_storage,
            self.session_storage,
            self.implementation,
            self.on_error,
            self.make_rect,
            self.make_rect_list,
            self.custom_elements_obj,
            self.slotchange_helper,
        ] {
            mark(v);
        }
        self.custom_elements.trace(mark);
    }

    pub(crate) fn proto(&self, id: Iface) -> Value {
        self.protos.get(id as usize).copied().unwrap_or(Value::NULL)
    }
}

// ----- the host from a context -----

/// The host state of `cx`, or a thrown TypeError.
///
/// `h.realm` is then the data of the current realm (the page's, or the
/// frame's whose function is running).
macro_rules! host {
    ($cx:expr) => {{
        let realm = $cx.current_realm();
        match $cx.host.as_any().downcast_mut::<$crate::host::HostState>() {
            Some(h) => {
                h.sync_realm(realm);
                h
            }
            None => return Err($cx.type_error("no document")),
        }
    }};
}
pub(crate) use host;

/// The host state, for code that cannot fail.
pub(crate) fn host_opt<'a>(cx: &'a mut Cx<'_>) -> Option<&'a mut HostState> {
    let realm = cx.current_realm();
    let h = cx.host.as_any().downcast_mut::<HostState>()?;
    h.sync_realm(realm);
    Some(h)
}

// ----- building a realm -----

fn illegal_constructor(cx: &mut Cx<'_>, _this: Value, _args: Args) -> JsResult<Value> {
    Err(cx.type_error("Illegal constructor"))
}

static ILLEGAL: NativeSpec = NativeSpec::constructor("", 0, illegal_constructor);

/// Builds every interface in the current realm and stores them in the
/// host. The global object becomes a `Window`.
pub(crate) fn install(cx: &mut Cx<'_>) {
    let count = ALL.len();
    let mut protos = vec![Value::NULL; count];
    let mut ctors = vec![Value::NULL; count];
    let object_proto = cx.intrinsic(Intrinsic::ObjectPrototype);
    let function_proto = cx.intrinsic(Intrinsic::FunctionPrototype);
    let global = cx.global_object();
    for &id in ALL {
        let def = interface(id);
        let parent_proto = match def.parent {
            Some(p) => protos[p as usize],
            None => Value::object(object_proto),
        };
        let parent_ctor = match def.parent {
            Some(p) => ctors[p as usize],
            None => Value::object(function_proto),
        };
        let proto = cx.new_object_with_proto(parent_proto);
        for attr in def.attrs {
            define_accessor(cx, proto, attr);
        }
        for (index, r) in def.reflects.iter().enumerate() {
            define_reflect(cx, proto, id, index, r);
        }
        if !def.methods.is_empty() {
            cx.define_functions(proto, def.methods);
        }
        let spec: &'static NativeSpec = match &def.ctor {
            Some(spec) => spec,
            None => &ILLEGAL,
        };
        let ctor = cx.native_function_with(spec, def.name, &[Value::int(id as i32)]);
        let _ = cx.set_prototype_of(ctor, parent_ctor);
        cx.define_value(ctor, "prototype", Value::object(proto), 0);
        cx.define_value(proto, "constructor", Value::object(ctor), ATTR_HIDDEN);
        for &(name, value) in def.consts {
            cx.define_value(ctor, name, Value::number(value), 2);
            cx.define_value(proto, name, Value::number(value), 2);
        }
        if !def.statics.is_empty() {
            cx.define_functions(ctor, def.statics);
        }
        let tag_key = WellKnown::ToStringTag.key();
        let tag = cx.string(def.name);
        let _ = cx.define_own_property(
            proto,
            tag_key,
            &Descriptor {
                value: Some(tag),
                writable: Some(false),
                enumerable: Some(false),
                configurable: Some(true),
                ..Descriptor::default()
            },
        );
        cx.define_value(global, def.name, Value::object(ctor), ATTR_HIDDEN);
        protos[id as usize] = Value::object(proto);
        ctors[id as usize] = Value::object(ctor);
    }
    // The global object is the Window.
    let _ = cx.set_prototype_of(global, protos[Iface::Window as usize]);
    if let Some(h) = host_opt(cx) {
        h.realm.protos = protos;
        h.realm.ctors = ctors;
        h.realm.window = Value::object(global);
    }
    collections::install(cx);
    window::install(cx);
    crate::net::install(cx);
    crate::canvas::install(cx);
    crate::media::install(cx);
    crate::sheets::install(cx);
    crate::anim::install(cx);
    crate::prelude::run(cx);
}

pub(crate) fn define_accessor(cx: &mut Cx<'_>, target: ObjRef, attr: &'static Attr) {
    let name = attr.get.name;
    let get = cx.native_function_with(&attr.get, &format!("get {name}"), &[]);
    let set = attr
        .set
        .as_ref()
        .map(|spec| cx.native_function_with(spec, &format!("set {name}"), &[]));
    let key = cx.key(name);
    let _ = cx.define_own_property(
        target,
        key,
        &Descriptor {
            get: Some(Value::object(get)),
            set: Some(set.map_or(Value::UNDEFINED, Value::object)),
            enumerable: Some(true),
            configurable: Some(true),
            ..Descriptor::default()
        },
    );
}

static REFLECT_GET: NativeSpec = NativeSpec::function("", 0, reflect_get);
static REFLECT_SET: NativeSpec = NativeSpec::function("", 1, reflect_set);

fn define_reflect(cx: &mut Cx<'_>, target: ObjRef, id: Iface, index: usize, r: &Reflect) {
    let tag = Value::int(((id as i32) << 12) | index as i32);
    let get = cx.native_function_with(&REFLECT_GET, &format!("get {}", r.name), &[tag]);
    let set = cx.native_function_with(&REFLECT_SET, &format!("set {}", r.name), &[tag]);
    let key = cx.key(r.name);
    let _ = cx.define_own_property(
        target,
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

fn reflect_of(cx: &Cx<'_>, args: &Args) -> Option<&'static Reflect> {
    let tag = args.captured(cx, 0).as_int()?;
    let id = *ALL.get((tag >> 12) as usize)?;
    interface(id).reflects.get((tag & 0xFFF) as usize)
}

fn reflect_get(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let element = this_element(cx, this)?;
    let Some(r) = reflect_of(cx, &args) else {
        return Ok(Value::UNDEFINED);
    };
    let value = {
        let h = host!(cx);
        let name = h.doc.intern(r.attr);
        h.doc.attribute(element, name).map(str::to_string)
    };
    match r.kind {
        ReflectKind::Str => Ok(cx.string(value.as_deref().unwrap_or(""))),
        ReflectKind::NullableStr => Ok(match value {
            Some(v) => cx.string(&v),
            None => Value::NULL,
        }),
        ReflectKind::Bool => Ok(Value::boolean(value.is_some())),
        ReflectKind::Long(default) => {
            let n = value
                .as_deref()
                .and_then(crate::util::parse_integer)
                .and_then(|n| i32::try_from(n).ok())
                .unwrap_or(default);
            Ok(Value::number(f64::from(n)))
        }
        ReflectKind::ULong(default) => {
            let n = value
                .as_deref()
                .and_then(crate::util::parse_integer)
                .and_then(|n| u32::try_from(n).ok())
                .filter(|&n| n <= i32::MAX as u32)
                .unwrap_or(default);
            Ok(Value::number(f64::from(n)))
        }
        ReflectKind::Url => match value {
            None => Ok(cx.string("")),
            Some(v) => {
                let resolved = {
                    let h = host!(cx);
                    crate::util::resolve_url(h, &v)
                };
                Ok(cx.string(resolved.as_deref().unwrap_or(&v)))
            }
        },
        ReflectKind::Enum(keywords, missing, invalid) => {
            let text = match value {
                None => missing,
                Some(v) => keywords
                    .iter()
                    .find(|k| k.eq_ignore_ascii_case(&v))
                    .copied()
                    .unwrap_or(invalid),
            };
            Ok(cx.string(text))
        }
    }
}

fn reflect_set(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let element = this_element(cx, this)?;
    let Some(r) = reflect_of(cx, &args) else {
        return Ok(Value::UNDEFINED);
    };
    let value = args.get(cx, 0);
    let text = match r.kind {
        ReflectKind::Bool => {
            if cx.to_boolean(value) {
                Some(String::new())
            } else {
                None
            }
        }
        ReflectKind::NullableStr if value.is_null() => None,
        ReflectKind::Long(_) => {
            let n = cx.to_int32(value)?;
            Some(n.to_string())
        }
        ReflectKind::ULong(default) => {
            let n = cx.to_uint32(value)?;
            let n = if n > i32::MAX as u32 { default } else { n };
            Some(n.to_string())
        }
        _ => Some(cx.to_rust_string(value)?),
    };
    let (old_val, new_val, slot_snap) = {
        let h = host!(cx);
        let slot_snap = crate::dom::snapshot_slots_for_attr_change(&h.doc, element, r.attr);
        let name = h.doc.intern(r.attr);
        let old_val = h.doc.attribute(element, name).map(str::to_string);
        match &text {
            Some(t) => h.observers.set_attribute(&mut h.doc, element, name, t),
            None => {
                h.observers.remove_attribute(&mut h.doc, element, name);
            }
        }
        (old_val, text, slot_snap)
    };
    crate::dom::after_attribute_change(
        cx,
        element,
        r.attr,
        old_val.as_deref(),
        new_val.as_deref(),
        slot_snap,
    )?;
    Ok(Value::UNDEFINED)
}

// ----- wrappers -----

/// The prototype a node's wrapper gets.
pub(crate) fn iface_for_node(h: &HostState, node: NodeId) -> Iface {
    match h.doc.kind(node) {
        NodeKind::Document => {
            if node != h.doc.root()
                && let Some(d) = h.docs.get(&node.get())
            {
                d.iface
            } else if h.xml_document {
                Iface::XMLDocument
            } else {
                Iface::HTMLDocument
            }
        }
        NodeKind::DocumentFragment => {
            if h.doc.is_shadow_root(node) {
                Iface::ShadowRoot
            } else {
                Iface::DocumentFragment
            }
        }
        NodeKind::Doctype => Iface::DocumentType,
        NodeKind::Text => Iface::Text,
        NodeKind::Comment => Iface::Comment,
        NodeKind::ProcessingInstruction => Iface::ProcessingInstruction,
        NodeKind::Element => elements::element_iface(&h.doc, node),
    }
}

/// The wrapper of `node`, made if it has none.
pub(crate) fn wrap(cx: &mut Cx<'_>, node: NodeId) -> Value {
    let Some(h) = host_opt(cx) else {
        return Value::NULL;
    };
    if let Some(&object) = h.wrappers.get(&node.get()) {
        return Value::object(object);
    }
    let proto = crate::custom_elements::custom_proto_for(h, node).unwrap_or_else(|| {
        let iface = iface_for_node(h, node);
        h.realm_data(h.realm_index_of(node)).map_or(Value::NULL, |r| r.proto(iface))
    });
    let object = cx.new_host_object(proto, word(TAG_NODE, node.get()), &[]);
    if let Some(h) = host_opt(cx) {
        h.wrappers.insert(node.get(), object);
    }
    Value::object(object)
}

pub(crate) fn wrap_opt(cx: &mut Cx<'_>, node: Option<NodeId>) -> Value {
    match node {
        Some(node) => wrap(cx, node),
        None => Value::NULL,
    }
}

/// The node a value wraps.
pub(crate) fn node_of(cx: &Cx<'_>, value: Value) -> Option<NodeId> {
    let data = cx.host_data(value)?;
    let (tag, id) = crate::host::split(data);
    if tag != TAG_NODE {
        return None;
    }
    NodeId::from_raw(id)
}

/// `this` as a node, or a TypeError.
pub(crate) fn this_node(cx: &mut Cx<'_>, this: Value) -> JsResult<NodeId> {
    match node_of(cx, this) {
        Some(node) => Ok(node),
        None => Err(cx.type_error("Illegal invocation")),
    }
}

/// `this` as an element, or a TypeError.
pub(crate) fn this_element(cx: &mut Cx<'_>, this: Value) -> JsResult<NodeId> {
    let node = this_node(cx, this)?;
    let is_element = host_opt(cx).is_some_and(|h| h.doc.kind(node) == NodeKind::Element);
    if is_element {
        Ok(node)
    } else {
        Err(cx.type_error("Illegal invocation"))
    }
}

/// The data word of `this` if it has the tag `tag` (looking through a
/// proxy of the host's own), else a TypeError.
pub(crate) fn this_tagged(cx: &mut Cx<'_>, this: Value, tag: u64) -> JsResult<u32> {
    let data = cx
        .host_data(this)
        .or_else(|| cx.proxy_target(this).and_then(|t| cx.host_data(Value::object(t))));
    match data.map(crate::host::split) {
        Some((t, id)) if t == tag => Ok(id),
        _ => Err(cx.type_error("Illegal invocation")),
    }
}

/// The object a host value is (looking through a proxy of the host's own).
pub(crate) fn host_object(cx: &Cx<'_>, value: Value) -> Option<ObjRef> {
    if cx.host_data(value).is_some() {
        return value.as_object();
    }
    let target = cx.proxy_target(value)?;
    cx.host_data(Value::object(target))?;
    Some(target)
}

/// The prototype for interface `id` in the host's realm.
pub(crate) fn proto_of(cx: &mut Cx<'_>, id: Iface) -> Value {
    host_opt(cx).map_or(Value::NULL, |h| h.realm.proto(id))
}

/// For constructors: the prototype from `new.target`, falling back to the
/// interface's own.
pub(crate) fn proto_for_new(cx: &mut Cx<'_>, args: &Args, id: Iface) -> JsResult<Value> {
    let fallback = proto_of(cx, id);
    let Some(target) = args.new_target.as_object() else {
        return Ok(fallback);
    };
    let key = cx.key("prototype");
    let proto = cx.get(target, key, args.new_target)?;
    if proto.is_object() {
        Ok(proto)
    } else {
        Ok(fallback)
    }
}
