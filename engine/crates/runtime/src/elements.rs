//! The HTML element interfaces (HTML 4), SVG and MathML elements: mostly
//! tables of reflected content attributes, plus the few members with
//! behaviour (form control values, tables, `<template>.content`, ...).

use feather_dom::{Document, Namespace, NodeId, NodeKind, atom};
use feather_js::{Args, Cx, Intrinsic, JsResult, Value};

use crate::binding::{op, 
    Iface, Interface, Reflect, ReflectKind, host, host_opt, reflect, ro, rw, this_element,
    wrap, wrap_opt,
};
use crate::collections::{self, CollectionKind};
use crate::host::HostState;
use crate::media;
use crate::util::{arg_string, descendant_text, dom_error, next_in_tree, nullable_string};

use ReflectKind::{Bool, Long, NullableStr, Str, ULong, Url};

const fn s(name: &'static str, attr: &'static str) -> Reflect {
    reflect(name, attr, Str)
}
const fn b(name: &'static str, attr: &'static str) -> Reflect {
    reflect(name, attr, Bool)
}
const fn u(name: &'static str, attr: &'static str) -> Reflect {
    reflect(name, attr, Url)
}

/// The interface of an element's wrapper.
pub(crate) fn element_iface(doc: &Document, element: NodeId) -> Iface {
    let Some(name) = doc.element_name(element) else {
        return Iface::Element;
    };
    match doc.known_namespace(element) {
        Some(Namespace::Html) => {}
        Some(Namespace::Svg) => {
            return match doc.atom_str(name.local) {
                "svg" => Iface::SVGSVGElement,
                "g" | "path" | "rect" | "circle" | "ellipse" | "line" | "polyline" | "polygon"
                | "text" | "image" | "use" | "a" | "foreignObject" | "switch" | "defs" | "tspan" => {
                    Iface::SVGGraphicsElement
                }
                _ => Iface::SVGElement,
            };
        }
        Some(Namespace::MathMl) => return Iface::MathMLElement,
        _ => return Iface::Element,
    }
    match doc.atom_str(name.local) {
        "html" => Iface::HTMLHtmlElement,
        "head" => Iface::HTMLHeadElement,
        "title" => Iface::HTMLTitleElement,
        "base" => Iface::HTMLBaseElement,
        "link" => Iface::HTMLLinkElement,
        "meta" => Iface::HTMLMetaElement,
        "style" => Iface::HTMLStyleElement,
        "body" => Iface::HTMLBodyElement,
        "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => Iface::HTMLHeadingElement,
        "p" => Iface::HTMLParagraphElement,
        "hr" => Iface::HTMLHRElement,
        "pre" | "listing" | "xmp" => Iface::HTMLPreElement,
        "blockquote" | "q" => Iface::HTMLQuoteElement,
        "ol" => Iface::HTMLOListElement,
        "ul" => Iface::HTMLUListElement,
        "menu" => Iface::HTMLMenuElement,
        "li" => Iface::HTMLLIElement,
        "dl" => Iface::HTMLDListElement,
        "div" => Iface::HTMLDivElement,
        "a" => Iface::HTMLAnchorElement,
        "data" => Iface::HTMLDataElement,
        "time" => Iface::HTMLTimeElement,
        "span" => Iface::HTMLSpanElement,
        "br" => Iface::HTMLBRElement,
        "ins" | "del" => Iface::HTMLModElement,
        "picture" => Iface::HTMLPictureElement,
        "source" => Iface::HTMLSourceElement,
        "img" => Iface::HTMLImageElement,
        "iframe" => Iface::HTMLIFrameElement,
        "embed" => Iface::HTMLEmbedElement,
        "object" => Iface::HTMLObjectElement,
        "video" => Iface::HTMLVideoElement,
        "audio" => Iface::HTMLAudioElement,
        "track" => Iface::HTMLTrackElement,
        "map" => Iface::HTMLMapElement,
        "area" => Iface::HTMLAreaElement,
        "table" => Iface::HTMLTableElement,
        "caption" => Iface::HTMLTableCaptionElement,
        "col" | "colgroup" => Iface::HTMLTableColElement,
        "thead" | "tbody" | "tfoot" => Iface::HTMLTableSectionElement,
        "tr" => Iface::HTMLTableRowElement,
        "td" | "th" => Iface::HTMLTableCellElement,
        "form" => Iface::HTMLFormElement,
        "label" => Iface::HTMLLabelElement,
        "input" => Iface::HTMLInputElement,
        "button" => Iface::HTMLButtonElement,
        "select" => Iface::HTMLSelectElement,
        "datalist" => Iface::HTMLDataListElement,
        "optgroup" => Iface::HTMLOptGroupElement,
        "option" => Iface::HTMLOptionElement,
        "textarea" => Iface::HTMLTextAreaElement,
        "output" => Iface::HTMLOutputElement,
        "progress" => Iface::HTMLProgressElement,
        "meter" => Iface::HTMLMeterElement,
        "fieldset" => Iface::HTMLFieldSetElement,
        "legend" => Iface::HTMLLegendElement,
        "details" => Iface::HTMLDetailsElement,
        "dialog" => Iface::HTMLDialogElement,
        "script" => Iface::HTMLScriptElement,
        "template" => Iface::HTMLTemplateElement,
        "slot" => Iface::HTMLSlotElement,
        "canvas" => Iface::HTMLCanvasElement,
        "frameset" => Iface::HTMLFrameSetElement,
        "frame" => Iface::HTMLFrameElement,
        "dir" => Iface::HTMLDirectoryElement,
        "font" => Iface::HTMLFontElement,
        "marquee" => Iface::HTMLMarqueeElement,
        "param" => Iface::HTMLParamElement,
        "applet" | "bgsound" | "blink" | "isindex" | "keygen" | "multicol" | "nextid"
        | "spacer" => Iface::HTMLUnknownElement,
        "abbr" | "acronym" | "address" | "article" | "aside" | "b" | "basefont" | "bdi"
        | "bdo" | "big" | "center" | "cite" | "code" | "dd" | "dfn" | "dt" | "em"
        | "figcaption" | "figure" | "footer" | "header" | "hgroup" | "i" | "kbd" | "main"
        | "mark" | "nav" | "nobr" | "noembed" | "noframes" | "noscript" | "plaintext" | "rb"
        | "rp" | "rt" | "rtc" | "ruby" | "s" | "samp" | "search" | "section" | "small"
        | "strike" | "strong" | "sub" | "summary" | "sup" | "tt" | "u" | "var" | "wbr" => {
            Iface::HTMLElement
        }
        other => {
            // Valid custom element names are HTMLElement; anything else
            // is unknown.
            if crate::custom_elements::is_valid_custom_element_name(other) {
                Iface::HTMLElement
            } else {
                Iface::HTMLUnknownElement
            }
        }
    }
}

fn local(doc: &Document, e: NodeId) -> &str {
    doc.element_name(e).map_or("", |n| doc.atom_str(n.local))
}

fn is_html_named(doc: &Document, e: NodeId, name: &str) -> bool {
    doc.known_namespace(e) == Some(Namespace::Html) && local(doc, e) == name
}

fn attr<'d>(doc: &'d Document, e: NodeId, name: &str) -> Option<&'d str> {
    let a = doc.lookup_atom(name)?;
    doc.attribute(e, a)
}

fn set_attr(cx: &mut Cx<'_>, e: NodeId, name: &str, value: Option<&str>) {
    let old_val = if let Some(h) = host_opt(cx) {
        let a = h.doc.intern(name);
        let old = h.doc.attribute(e, a).map(str::to_string);
        match value {
            Some(v) => h.observers.set_attribute(&mut h.doc, e, a, v),
            None => {
                h.observers.remove_attribute(&mut h.doc, e, a);
            }
        }
        old
    } else {
        None
    };
    crate::misc::schedule_mutation_observers(cx);
    let _ = crate::custom_elements::notify_attribute_changed(cx, e, name, old_val.as_deref(), value);
}

// ----- HTMLElement -----

fn he_inner_text(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let e = this_element(cx, this)?;
    let text = crate::cssom::rendered_inner_text(host!(cx), e);
    Ok(cx.string(&text))
}

fn he_set_inner_text(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let e = this_element(cx, this)?;
    let text = nullable_string(cx, args.get(cx, 0), false)?.unwrap_or_default();
    crate::dom::string_replace_all(cx, e, &text)?;
    Ok(Value::UNDEFINED)
}

fn he_style(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let e = this_element(cx, this)?;
    collections::style_of(cx, e)
}

fn he_set_style(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let e = this_element(cx, this)?;
    let text = arg_string(cx, &args, 0)?;
    set_attr(cx, e, "style", Some(&text));
    Ok(Value::UNDEFINED)
}

fn he_dataset(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let e = this_element(cx, this)?;
    collections::dataset(cx, e)
}

fn focusable(doc: &Document, e: NodeId) -> bool {
    matches!(
        local(doc, e),
        "a" | "button" | "input" | "select" | "textarea" | "iframe" | "summary"
    ) && doc.known_namespace(e) == Some(Namespace::Html)
}

fn he_tab_index(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let e = this_element(cx, this)?;
    let doc = &host!(cx).doc;
    let n = attr(doc, e, "tabindex")
        .and_then(crate::util::parse_integer)
        .and_then(|n| i32::try_from(n).ok())
        .unwrap_or(if focusable(doc, e) { 0 } else { -1 });
    Ok(Value::int(n))
}

fn he_set_tab_index(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let e = this_element(cx, this)?;
    let n = cx.to_int32(args.get(cx, 0))?;
    set_attr(cx, e, "tabindex", Some(&n.to_string()));
    Ok(Value::UNDEFINED)
}




fn he_zero(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    this_element(cx, this)?;
    Ok(Value::int(0))
}

fn he_null(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    this_element(cx, this)?;
    Ok(Value::NULL)
}

fn he_false(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    this_element(cx, this)?;
    Ok(Value::FALSE)
}

fn he_noop(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    this_element(cx, this)?;
    Ok(Value::UNDEFINED)
}

fn he_empty_string(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    this_element(cx, this)?;
    Ok(cx.string(""))
}

pub(crate) static HTML_ELEMENT: Interface = Interface {
    ctor: Some(feather_js::NativeSpec::constructor(
        "HTMLElement",
        0,
        crate::custom_elements::html_element_ctor,
    )),
    attrs: &[
        rw("innerText", he_inner_text, he_set_inner_text),
        rw("outerText", he_inner_text, he_set_inner_text),
        rw("style", he_style, he_set_style),
        ro("dataset", he_dataset),
        rw("tabIndex", he_tab_index, he_set_tab_index),
        ro("offsetParent", crate::cssom::offset_parent),
        ro("offsetTop", crate::cssom::offset_top),
        ro("offsetLeft", crate::cssom::offset_left),
        ro("offsetWidth", crate::cssom::offset_width),
        ro("offsetHeight", crate::cssom::offset_height),
        ro("isContentEditable", he_false),
    ],
    reflects: &[
        s("title", "title"),
        s("lang", "lang"),
        reflect("dir", "dir", ReflectKind::Enum(&["ltr", "rtl", "auto"], "", "")),
        b("hidden", "hidden"),
        b("inert", "inert"),
        s("accessKey", "accesskey"),
        b("autofocus", "autofocus"),
        s("nonce", "nonce"),
        reflect("contentEditable", "contenteditable", ReflectKind::Enum(&["true", "false", "plaintext-only"], "inherit", "inherit")),
        reflect("enterKeyHint", "enterkeyhint", ReflectKind::Enum(&["enter", "done", "go", "next", "previous", "search", "send"], "", "")),
        reflect("inputMode", "inputmode", ReflectKind::Enum(&["none", "text", "tel", "url", "email", "numeric", "decimal", "search"], "", "")),
        s("popover", "popover"),
    ],
    methods: &[
        op!("click", 0, crate::forms::he_click),
        op!("focus", 0, crate::forms::he_focus),
        op!("blur", 0, crate::forms::he_blur),
    ],
    ..Interface::new("HTMLElement", Some(Iface::Element))
};

pub(crate) static HTML_UNKNOWN: Interface = Interface::new("HTMLUnknownElement", Some(Iface::HTMLElement));

const fn html(name: &'static str, reflects: &'static [Reflect]) -> Interface {
    Interface {
        reflects,
        ..Interface::new(name, Some(Iface::HTMLElement))
    }
}

pub(crate) static HTML_HTML: Interface = html("HTMLHtmlElement", &[s("version", "version")]);
pub(crate) static HTML_HEAD: Interface = html("HTMLHeadElement", &[]);

fn title_text(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let e = this_element(cx, this)?;
    let doc = &host!(cx).doc;
    let text: String = doc.children(e).filter_map(|c| doc.text(c)).collect();
    Ok(cx.string(&text))
}

fn set_title_text(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let e = this_element(cx, this)?;
    let text = arg_string(cx, &args, 0)?;
    crate::dom::string_replace_all(cx, e, &text)?;
    Ok(Value::UNDEFINED)
}

pub(crate) static HTML_TITLE: Interface = Interface {
    attrs: &[rw("text", title_text, set_title_text)],
    ..html("HTMLTitleElement", &[])
};

pub(crate) static HTML_BASE: Interface = html("HTMLBaseElement", &[u("href", "href"), s("target", "target")]);

fn rel_list(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let e = this_element(cx, this)?;
    collections::token_list(cx, e, "rel")
}

pub(crate) static HTML_LINK: Interface = Interface {
    attrs: &[ro("relList", rel_list)],
    reflects: &[
        u("href", "href"),
        s("rel", "rel"),
        s("media", "media"),
        s("hreflang", "hreflang"),
        s("type", "type"),
        s("as", "as"),
        reflect("crossOrigin", "crossorigin", NullableStr),
        s("integrity", "integrity"),
        b("disabled", "disabled"),
        s("referrerPolicy", "referrerpolicy"),
        s("charset", "charset"),
        s("rev", "rev"),
        s("target", "target"),
    ],
    ..Interface::new("HTMLLinkElement", Some(Iface::HTMLElement))
};

pub(crate) static HTML_META: Interface = html(
    "HTMLMetaElement",
    &[s("name", "name"), s("httpEquiv", "http-equiv"), s("content", "content"), s("media", "media"), s("scheme", "scheme")],
);

pub(crate) static HTML_STYLE: Interface = Interface {
    reflects: &[s("media", "media"), s("type", "type")],
    ..Interface::new("HTMLStyleElement", Some(Iface::HTMLElement))
};

pub(crate) static HTML_BODY: Interface = html(
    "HTMLBodyElement",
    &[s("text", "text"), s("link", "link"), s("vLink", "vlink"), s("aLink", "alink"), s("bgColor", "bgcolor"), s("background", "background")],
);
pub(crate) static HTML_HEADING: Interface = html("HTMLHeadingElement", &[s("align", "align")]);
pub(crate) static HTML_PARAGRAPH: Interface = html("HTMLParagraphElement", &[s("align", "align")]);
pub(crate) static HTML_HR: Interface = html(
    "HTMLHRElement",
    &[s("align", "align"), s("color", "color"), b("noShade", "noshade"), s("size", "size"), s("width", "width")],
);
pub(crate) static HTML_PRE: Interface = html("HTMLPreElement", &[reflect("width", "width", Long(0))]);
pub(crate) static HTML_QUOTE: Interface = html("HTMLQuoteElement", &[u("cite", "cite")]);
pub(crate) static HTML_OLIST: Interface = html(
    "HTMLOListElement",
    &[b("reversed", "reversed"), reflect("start", "start", Long(1)), s("type", "type"), b("compact", "compact")],
);
pub(crate) static HTML_ULIST: Interface = html("HTMLUListElement", &[b("compact", "compact"), s("type", "type")]);
pub(crate) static HTML_MENU: Interface = html("HTMLMenuElement", &[b("compact", "compact")]);
pub(crate) static HTML_LI: Interface = html("HTMLLIElement", &[reflect("value", "value", Long(0)), s("type", "type")]);
pub(crate) static HTML_DLIST: Interface = html("HTMLDListElement", &[b("compact", "compact")]);
pub(crate) static HTML_DIV: Interface = html("HTMLDivElement", &[s("align", "align")]);

/// The parts of a hyperlink's resolved URL (`a.protocol`, ...).
fn link_part(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let which = args.captured(cx, 0).as_int().unwrap_or(0);
    let e = this_element(cx, this)?;
    let text = {
        let h = host!(cx);
        let href = h.doc.attribute(e, atom::HREF).map(str::to_string);
        let url = href.and_then(|v| crate::util::base_url(h).join(&v).ok());
        match url {
            None => {
                if which == 0 {
                    h.doc.attribute(e, atom::HREF).unwrap_or("").to_string()
                } else if which == 1 {
                    "null".into()
                } else if which == 2 {
                    ":".into()
                } else {
                    String::new()
                }
            }
            Some(u) => match which {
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
            },
        }
    };
    Ok(cx.string(&text))
}

fn link_set_part(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let which = args.captured(cx, 0).as_int().unwrap_or(0);
    let e = this_element(cx, this)?;
    let value = arg_string(cx, &args, 0)?;
    let new_href = {
        let h = host!(cx);
        if which == 0 {
            Some(value)
        } else {
            let href = h.doc.attribute(e, atom::HREF).map(str::to_string);
            let url = href.and_then(|v| crate::util::base_url(h).join(&v).ok());
            url.map(|mut u| {
                match which {
                    2 => u.set_protocol(&value),
                    3 => u.set_username(&value),
                    4 => u.set_password(&value),
                    5 => u.set_host(&value),
                    6 => u.set_hostname(&value),
                    7 => u.set_port(&value),
                    8 => u.set_pathname(&value),
                    9 => u.set_search(&value),
                    10 => u.set_hash(&value),
                    _ => {}
                }
                u.href().to_string()
            })
        }
    };
    if let Some(h) = new_href {
        set_attr(cx, e, "href", Some(&h));
    }
    Ok(Value::UNDEFINED)
}

/// Defines the URL decomposition attributes on anchors and areas.
pub(crate) fn install_hyperlinks(cx: &mut Cx<'_>) {
    static GET: feather_js::NativeSpec = feather_js::NativeSpec::function("", 0, link_part);
    static SET: feather_js::NativeSpec = feather_js::NativeSpec::function("", 1, link_set_part);
    let names = [
        "href", "origin", "protocol", "username", "password", "host", "hostname", "port",
        "pathname", "search", "hash",
    ];
    for iface in [Iface::HTMLAnchorElement, Iface::HTMLAreaElement] {
        let Some(proto) = crate::binding::proto_of(cx, iface).as_object() else {
            continue;
        };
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
        let f = cx.native_function_with(&GET, "toString", &[Value::int(0)]);
        cx.define_value(proto, "toString", Value::object(f), feather_js::ATTR_HIDDEN);
    }
}

fn a_text(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let e = this_element(cx, this)?;
    let t = descendant_text(&host!(cx).doc, e);
    Ok(cx.string(&t))
}

fn a_set_text(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let e = this_element(cx, this)?;
    let t = arg_string(cx, &args, 0)?;
    crate::dom::string_replace_all(cx, e, &t)?;
    Ok(Value::UNDEFINED)
}

static HYPERLINK_REFLECTS: &[Reflect] = &[
    s("target", "target"),
    s("download", "download"),
    s("ping", "ping"),
    s("rel", "rel"),
    s("hreflang", "hreflang"),
    s("type", "type"),
    s("referrerPolicy", "referrerpolicy"),
    s("coords", "coords"),
    s("charset", "charset"),
    s("name", "name"),
    s("rev", "rev"),
    s("shape", "shape"),
];

pub(crate) static HTML_ANCHOR: Interface = Interface {
    attrs: &[rw("text", a_text, a_set_text), ro("relList", rel_list)],
    reflects: HYPERLINK_REFLECTS,
    ..Interface::new("HTMLAnchorElement", Some(Iface::HTMLElement))
};
pub(crate) static HTML_DATA: Interface = html("HTMLDataElement", &[s("value", "value")]);
pub(crate) static HTML_TIME: Interface = html("HTMLTimeElement", &[s("dateTime", "datetime")]);
pub(crate) static HTML_SPAN: Interface = html("HTMLSpanElement", &[]);
pub(crate) static HTML_BR: Interface = html("HTMLBRElement", &[s("clear", "clear")]);
pub(crate) static HTML_MOD: Interface = html("HTMLModElement", &[u("cite", "cite"), s("dateTime", "datetime")]);
pub(crate) static HTML_PICTURE: Interface = html("HTMLPictureElement", &[]);
pub(crate) static HTML_SOURCE: Interface = html(
    "HTMLSourceElement",
    &[u("src", "src"), s("type", "type"), s("srcset", "srcset"), s("sizes", "sizes"), s("media", "media"), reflect("width", "width", ULong(0)), reflect("height", "height", ULong(0))],
);

fn img_current_src(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let e = this_element(cx, this)?;
    let url = {
        let h = host!(cx);
        h.doc.attribute(e, atom::SRC).and_then(|v| crate::util::resolve_url(h, v)).unwrap_or_default()
    };
    Ok(cx.string(&url))
}

fn img_natural_width(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let e = this_element(cx, this)?;
    Ok(Value::number(f64::from(crate::images::natural_size(host!(cx), e).0)))
}

fn img_natural_height(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let e = this_element(cx, this)?;
    Ok(Value::number(f64::from(crate::images::natural_size(host!(cx), e).1)))
}

fn img_complete(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let e = this_element(cx, this)?;
    Ok(Value::boolean(crate::images::complete(host!(cx), e)))
}

fn img_dimension(cx: &mut Cx<'_>, this: Value, is_height: bool) -> JsResult<Value> {
    let e = this_element(cx, this)?;
    let h = host!(cx);
    let attr_name = if is_height { atom::HEIGHT } else { atom::WIDTH };
    let attr_val = h
        .doc
        .attribute(e, attr_name)
        .and_then(|v| {
            let t = v.trim_start_matches(['\t', '\n', '\x0C', '\r', ' ']);
            if t.starts_with('-') {
                return None;
            }
            crate::util::parse_integer(t)
        })
        .and_then(|n| u32::try_from(n).ok())
        .filter(|&n| n <= i32::MAX as u32);
    if let Some((rw, rh)) = crate::cssom::image_rendered_size(h, e) {
        let rendered = if is_height { rh } else { rw };
        if rendered > 0 {
            return Ok(Value::number(f64::from(rendered)));
        }
    }
    if let Some(n) = attr_val {
        return Ok(Value::number(f64::from(n)));
    }
    let (nw, nh) = crate::images::natural_size(h, e);
    let n = if is_height { nh } else { nw };
    Ok(Value::number(f64::from(n)))
}

fn img_width(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    img_dimension(cx, this, false)
}

fn img_height(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    img_dimension(cx, this, true)
}

fn img_set_dimension(cx: &mut Cx<'_>, this: Value, args: Args, is_height: bool) -> JsResult<Value> {
    let e = this_element(cx, this)?;
    let n = cx.to_uint32(args.get(cx, 0))?;
    let n = if n > i32::MAX as u32 { 0 } else { n };
    let name = if is_height { "height" } else { "width" };
    set_attr(cx, e, name, Some(&n.to_string()));
    Ok(Value::UNDEFINED)
}

fn img_set_width(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    img_set_dimension(cx, this, args, false)
}

fn img_set_height(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    img_set_dimension(cx, this, args, true)
}

/// `decode()`: a promise resolved with undefined.
fn img_decode(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    this_element(cx, this)?;
    let promise = cx.intrinsic(Intrinsic::Promise);
    let resolve = cx.get_named(promise, "resolve")?;
    cx.call(resolve, Value::object(promise), &[])
}

pub(crate) static HTML_IMAGE: Interface = Interface {
    attrs: &[
        ro("naturalWidth", img_natural_width),
        ro("naturalHeight", img_natural_height),
        rw("width", img_width, img_set_width),
        rw("height", img_height, img_set_height),
        ro("complete", img_complete),
        ro("currentSrc", img_current_src),
        ro("x", crate::cssom::image_x),
        ro("y", crate::cssom::image_y),
    ],
    reflects: &[
        s("alt", "alt"),
        u("src", "src"),
        s("srcset", "srcset"),
        s("sizes", "sizes"),
        reflect("crossOrigin", "crossorigin", NullableStr),
        s("useMap", "usemap"),
        b("isMap", "ismap"),
        s("referrerPolicy", "referrerpolicy"),
        s("decoding", "decoding"),
        s("loading", "loading"),
        s("name", "name"),
        u("lowsrc", "lowsrc"),
        s("align", "align"),
        reflect("hspace", "hspace", ULong(0)),
        reflect("vspace", "vspace", ULong(0)),
        u("longDesc", "longdesc"),
        s("border", "border"),
    ],
    methods: &[op!("decode", 0, img_decode)],
    ..Interface::new("HTMLImageElement", Some(Iface::HTMLElement))
};

pub(crate) static HTML_IFRAME: Interface = Interface {
    attrs: &[
        ro("contentWindow", crate::frames::content_window),
        ro("contentDocument", crate::frames::content_document),
    ],
    reflects: &[
        u("src", "src"),
        s("srcdoc", "srcdoc"),
        s("name", "name"),
        s("allow", "allow"),
        b("allowFullscreen", "allowfullscreen"),
        s("width", "width"),
        s("height", "height"),
        s("referrerPolicy", "referrerpolicy"),
        s("loading", "loading"),
        s("align", "align"),
        s("scrolling", "scrolling"),
        s("frameBorder", "frameborder"),
        u("longDesc", "longdesc"),
        s("marginHeight", "marginheight"),
        s("marginWidth", "marginwidth"),
    ],
    ..Interface::new("HTMLIFrameElement", Some(Iface::HTMLElement))
};
pub(crate) static HTML_EMBED: Interface = html(
    "HTMLEmbedElement",
    &[u("src", "src"), s("type", "type"), s("width", "width"), s("height", "height"), s("align", "align"), s("name", "name")],
);
pub(crate) static HTML_OBJECT: Interface = Interface {
    attrs: &[ro("contentDocument", he_null), ro("contentWindow", he_null), ro("form", form_owner)],
    reflects: &[
        u("data", "data"),
        s("type", "type"),
        s("name", "name"),
        s("useMap", "usemap"),
        s("width", "width"),
        s("height", "height"),
        s("align", "align"),
        s("archive", "archive"),
        s("code", "code"),
        b("declare", "declare"),
        reflect("hspace", "hspace", ULong(0)),
        s("standby", "standby"),
        reflect("vspace", "vspace", ULong(0)),
        u("codeBase", "codebase"),
        s("codeType", "codetype"),
        s("border", "border"),
    ],
    ..Interface::new("HTMLObjectElement", Some(Iface::HTMLElement))
};

pub(crate) static HTML_MEDIA: Interface = Interface {
    attrs: &[
        ro("currentSrc", media::m_current_src),
        ro("paused", media::m_paused),
        ro("ended", media::m_ended),
        ro("seeking", media::m_seeking),
        ro("readyState", media::m_ready_state),
        ro("networkState", media::m_network_state),
        ro("duration", media::m_duration),
        rw("currentTime", media::m_current_time, media::m_set_current_time),
        rw("volume", media::m_volume, media::m_set_volume),
        rw("muted", media::m_muted, media::m_set_muted),
        rw("playbackRate", media::m_rate, media::m_set_rate),
        rw("defaultPlaybackRate", media::m_default_rate, media::m_set_default_rate),
        rw("preservesPitch", media::m_preserves_pitch, media::m_set_preserves_pitch),
        ro("error", media::m_error),
    ],
    reflects: &[
        u("src", "src"),
        reflect("crossOrigin", "crossorigin", NullableStr),
        s("preload", "preload"),
        b("autoplay", "autoplay"),
        b("loop", "loop"),
        b("controls", "controls"),
        b("defaultMuted", "muted"),
    ],
    methods: &[
        op!("play", 0, media::m_play),
        op!("pause", 0, media::m_pause),
        op!("load", 0, media::m_load),
        op!("canPlayType", 1, media::m_can_play_type),
        op!("fastSeek", 1, media::m_fast_seek),
    ],
    consts: &[
        ("NETWORK_EMPTY", 0.0),
        ("NETWORK_IDLE", 1.0),
        ("NETWORK_LOADING", 2.0),
        ("NETWORK_NO_SOURCE", 3.0),
        ("HAVE_NOTHING", 0.0),
        ("HAVE_METADATA", 1.0),
        ("HAVE_CURRENT_DATA", 2.0),
        ("HAVE_FUTURE_DATA", 3.0),
        ("HAVE_ENOUGH_DATA", 4.0),
    ],
    ..Interface::new("HTMLMediaElement", Some(Iface::HTMLElement))
};
pub(crate) static HTML_VIDEO: Interface = Interface {
    attrs: &[ro("videoWidth", media::m_video_width), ro("videoHeight", media::m_video_height)],
    reflects: &[reflect("width", "width", ULong(0)), reflect("height", "height", ULong(0)), u("poster", "poster"), b("playsInline", "playsinline")],
    ..Interface::new("HTMLVideoElement", Some(Iface::HTMLMediaElement))
};
pub(crate) static HTML_AUDIO: Interface = Interface::new("HTMLAudioElement", Some(Iface::HTMLMediaElement));
pub(crate) static HTML_TRACK: Interface = Interface {
    attrs: &[ro("readyState", media::t_ready_state)],
    reflects: &[
        reflect(
            "kind",
            "kind",
            ReflectKind::Enum(
                &["subtitles", "captions", "descriptions", "chapters", "metadata"],
                "subtitles",
                "metadata",
            ),
        ),
        u("src", "src"),
        s("srclang", "srclang"),
        s("label", "label"),
        b("default", "default"),
    ],
    consts: &[("NONE", 0.0), ("LOADING", 1.0), ("LOADED", 2.0), ("ERROR", 3.0)],
    ..Interface::new("HTMLTrackElement", Some(Iface::HTMLElement))
};

fn map_areas(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let e = this_element(cx, this)?;
    collections::live(cx, CollectionKind::MapAreas, e, 0, Iface::HTMLCollection)
}

pub(crate) static HTML_MAP: Interface = Interface {
    attrs: &[ro("areas", map_areas)],
    reflects: &[s("name", "name")],
    ..Interface::new("HTMLMapElement", Some(Iface::HTMLElement))
};

pub(crate) static HTML_AREA: Interface = Interface {
    attrs: &[ro("relList", rel_list)],
    reflects: &[
        s("alt", "alt"),
        s("coords", "coords"),
        s("shape", "shape"),
        s("target", "target"),
        s("download", "download"),
        s("ping", "ping"),
        s("rel", "rel"),
        s("referrerPolicy", "referrerpolicy"),
        b("noHref", "nohref"),
    ],
    ..Interface::new("HTMLAreaElement", Some(Iface::HTMLElement))
};

// ----- tables -----

fn first_child_named(doc: &Document, e: NodeId, name: &str) -> Option<NodeId> {
    doc.children(e).find(|&c| is_html_named(doc, c, name))
}

fn t_caption(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let e = this_element(cx, this)?;
    let n = first_child_named(&host!(cx).doc, e, "caption");
    Ok(wrap_opt(cx, n))
}
fn t_thead(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let e = this_element(cx, this)?;
    let n = first_child_named(&host!(cx).doc, e, "thead");
    Ok(wrap_opt(cx, n))
}
fn t_tfoot(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let e = this_element(cx, this)?;
    let n = first_child_named(&host!(cx).doc, e, "tfoot");
    Ok(wrap_opt(cx, n))
}
fn t_bodies(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let e = this_element(cx, this)?;
    collections::live(cx, CollectionKind::TableBodies, e, 0, Iface::HTMLCollection)
}
fn t_rows(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let e = this_element(cx, this)?;
    collections::live(cx, CollectionKind::TableRows, e, 0, Iface::HTMLCollection)
}

fn create_html(cx: &mut Cx<'_>, name: &str) -> JsResult<NodeId> {
    let h = host!(cx);
    let a = h.doc.intern(name);
    Ok(h.doc.create_element(Namespace::Html, a))
}

/// `createCaption` / `createTHead` / `createTFoot`: the existing child or a
/// new one inserted where the IDL says.
fn t_create(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let which = args.captured(cx, 0).as_int().unwrap_or(0);
    let e = this_element(cx, this)?;
    let name = ["caption", "thead", "tfoot"][which.clamp(0, 2) as usize];
    if let Some(n) = first_child_named(&host!(cx).doc, e, name) {
        return Ok(wrap(cx, n));
    }
    let n = create_html(cx, name)?;
    let reference = {
        let doc = &host!(cx).doc;
        match which {
            0 => doc.first_child(e),
            1 => doc
                .children(e)
                .find(|&c| doc.kind(c) == NodeKind::Element && !is_html_named(doc, c, "caption") && !is_html_named(doc, c, "colgroup")),
            _ => None,
        }
    };
    crate::dom::insert(cx, e, n, reference)?;
    Ok(wrap(cx, n))
}

fn t_delete(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let which = args.captured(cx, 0).as_int().unwrap_or(0);
    let e = this_element(cx, this)?;
    let name = ["caption", "thead", "tfoot"][which.clamp(0, 2) as usize];
    if let Some(n) = first_child_named(&host!(cx).doc, e, name) {
        crate::dom::remove(cx, e, n)?;
    }
    Ok(Value::UNDEFINED)
}

fn t_create_tbody(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let e = this_element(cx, this)?;
    let n = create_html(cx, "tbody")?;
    let reference = {
        let doc = &host!(cx).doc;
        let last = doc.children(e).filter(|&c| is_html_named(doc, c, "tbody")).last();
        match last {
            Some(l) => doc.next_sibling(l),
            None => None,
        }
    };
    crate::dom::insert(cx, e, n, reference)?;
    Ok(wrap(cx, n))
}

/// `insertRow(index)` on a table or a section.
fn insert_row(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let e = this_element(cx, this)?;
    let index = if args.get(cx, 0).is_undefined() { -1 } else { cx.to_int32(args.get(cx, 0))? };
    let is_table = is_html_named(&host!(cx).doc, e, "table");
    let rows = {
        let h = host!(cx);
        let kind = CollectionKind::TableRows;
        let probe = crate::collections::Collection::new(kind, e);
        let slot = h.add_collection(probe);
        let list = crate::collections::nodes_of(h, slot);
        if let Some(entry) = h.collections.get_mut(slot as usize) {
            *entry = None;
        }
        h.collection_free.push(slot);
        list
    };
    if index < -1 || index > rows.len() as i32 {
        return Err(dom_error(cx, "IndexSizeError", "The index is out of range."));
    }
    let row = create_html(cx, "tr")?;
    if !is_table {
        let reference = if index == -1 || index as usize == rows.len() { None } else { Some(rows[index as usize]) };
        crate::dom::insert(cx, e, row, reference)?;
        return Ok(wrap(cx, row));
    }
    if rows.is_empty() {
        let body = {
            let doc = &host!(cx).doc;
            doc.children(e).filter(|&c| is_html_named(doc, c, "tbody")).last()
        };
        match body {
            Some(b) => crate::dom::insert(cx, b, row, None)?,
            None => {
                let b = create_html(cx, "tbody")?;
                crate::dom::insert(cx, b, row, None)?;
                crate::dom::insert(cx, e, b, None)?;
            }
        }
    } else if index == -1 || index as usize == rows.len() {
        let last = rows[rows.len() - 1];
        let parent = host!(cx).doc.parent(last).unwrap_or(e);
        crate::dom::insert(cx, parent, row, None)?;
    } else {
        let at = rows[index as usize];
        let parent = host!(cx).doc.parent(at).unwrap_or(e);
        crate::dom::insert(cx, parent, row, Some(at))?;
    }
    Ok(wrap(cx, row))
}

fn delete_row(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let e = this_element(cx, this)?;
    let index = cx.to_int32(args.get(cx, 0))?;
    let rows = {
        let h = host!(cx);
        let slot = h.add_collection(crate::collections::Collection::new(CollectionKind::TableRows, e));
        let list = crate::collections::nodes_of(h, slot);
        if let Some(entry) = h.collections.get_mut(slot as usize) {
            *entry = None;
        }
        h.collection_free.push(slot);
        list
    };
    let target = if index == -1 { rows.last().copied() } else { usize::try_from(index).ok().and_then(|i| rows.get(i).copied()) };
    match target {
        Some(r) => {
            if let Some(p) = host!(cx).doc.parent(r) {
                crate::dom::remove(cx, p, r)?;
            }
            Ok(Value::UNDEFINED)
        }
        None if index == -1 => Ok(Value::UNDEFINED),
        None => Err(dom_error(cx, "IndexSizeError", "The index is out of range.")),
    }
}

pub(crate) static HTML_TABLE: Interface = Interface {
    attrs: &[ro("caption", t_caption), ro("tHead", t_thead), ro("tFoot", t_tfoot), ro("tBodies", t_bodies), ro("rows", t_rows)],
    reflects: &[
        s("align", "align"),
        s("border", "border"),
        s("frame", "frame"),
        s("rules", "rules"),
        s("summary", "summary"),
        s("width", "width"),
        s("bgColor", "bgcolor"),
        s("cellPadding", "cellpadding"),
        s("cellSpacing", "cellspacing"),
    ],
    methods: &[
        op!("createTBody", 0, t_create_tbody),
        op!("insertRow", 0, insert_row),
        op!("deleteRow", 1, delete_row),
    ],
    ..Interface::new("HTMLTableElement", Some(Iface::HTMLElement))
};

pub(crate) fn install_tables(cx: &mut Cx<'_>) {
    static CREATE: feather_js::NativeSpec = feather_js::NativeSpec::function("", 0, t_create);
    static DELETE: feather_js::NativeSpec = feather_js::NativeSpec::function("", 0, t_delete);
    let Some(proto) = crate::binding::proto_of(cx, Iface::HTMLTableElement).as_object() else {
        return;
    };
    for (i, name) in ["Caption", "THead", "TFoot"].iter().enumerate() {
        let f = cx.native_function_with(&CREATE, &format!("create{name}"), &[Value::int(i as i32)]);
        cx.define_value(proto, &format!("create{name}"), Value::object(f), feather_js::ATTR_HIDDEN);
        let f = cx.native_function_with(&DELETE, &format!("delete{name}"), &[Value::int(i as i32)]);
        cx.define_value(proto, &format!("delete{name}"), Value::object(f), feather_js::ATTR_HIDDEN);
    }
}

pub(crate) static HTML_TABLE_CAPTION: Interface = html("HTMLTableCaptionElement", &[s("align", "align")]);
pub(crate) static HTML_TABLE_COL: Interface = html(
    "HTMLTableColElement",
    &[reflect("span", "span", ULong(1)), s("align", "align"), s("ch", "char"), s("chOff", "charoff"), s("vAlign", "valign"), s("width", "width")],
);

fn section_rows(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let e = this_element(cx, this)?;
    collections::live(cx, CollectionKind::TableRows, e, 0, Iface::HTMLCollection)
}

pub(crate) static HTML_TABLE_SECTION: Interface = Interface {
    attrs: &[ro("rows", section_rows)],
    reflects: &[s("align", "align"), s("ch", "char"), s("chOff", "charoff"), s("vAlign", "valign")],
    methods: &[op!("insertRow", 0, insert_row), op!("deleteRow", 1, delete_row)],
    ..Interface::new("HTMLTableSectionElement", Some(Iface::HTMLElement))
};

fn row_cells(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let e = this_element(cx, this)?;
    collections::live(cx, CollectionKind::RowCells, e, 0, Iface::HTMLCollection)
}

fn row_index(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let section = args.captured(cx, 0).as_boolean().unwrap_or(false);
    let e = this_element(cx, this)?;
    let h = host!(cx);
    let Some(parent) = h.doc.parent(e) else {
        return Ok(Value::int(-1));
    };
    let table = if section || is_html_named(&h.doc, parent, "table") {
        Some(parent)
    } else {
        h.doc.parent(parent).filter(|&t| is_html_named(&h.doc, t, "table"))
    };
    let Some(table) = table else {
        return Ok(Value::int(-1));
    };
    let slot = h.add_collection(crate::collections::Collection::new(CollectionKind::TableRows, table));
    let rows = crate::collections::nodes_of(h, slot);
    if let Some(entry) = h.collections.get_mut(slot as usize) {
        *entry = None;
    }
    h.collection_free.push(slot);
    Ok(Value::int(rows.iter().position(|&r| r == e).map_or(-1, |i| i as i32)))
}

fn insert_cell(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let e = this_element(cx, this)?;
    let index = if args.get(cx, 0).is_undefined() { -1 } else { cx.to_int32(args.get(cx, 0))? };
    let cells: Vec<NodeId> = {
        let doc = &host!(cx).doc;
        doc.children(e).filter(|&c| is_html_named(doc, c, "td") || is_html_named(doc, c, "th")).collect()
    };
    if index < -1 || index > cells.len() as i32 {
        return Err(dom_error(cx, "IndexSizeError", "The index is out of range."));
    }
    let cell = create_html(cx, "td")?;
    let reference = if index == -1 || index as usize == cells.len() { None } else { Some(cells[index as usize]) };
    crate::dom::insert(cx, e, cell, reference)?;
    Ok(wrap(cx, cell))
}

fn delete_cell(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let e = this_element(cx, this)?;
    let index = cx.to_int32(args.get(cx, 0))?;
    let cells: Vec<NodeId> = {
        let doc = &host!(cx).doc;
        doc.children(e).filter(|&c| is_html_named(doc, c, "td") || is_html_named(doc, c, "th")).collect()
    };
    let target = if index == -1 { cells.last().copied() } else { usize::try_from(index).ok().and_then(|i| cells.get(i).copied()) };
    match target {
        Some(c) => crate::dom::remove(cx, e, c)?,
        None if index == -1 => {}
        None => return Err(dom_error(cx, "IndexSizeError", "The index is out of range.")),
    }
    Ok(Value::UNDEFINED)
}

pub(crate) static HTML_TABLE_ROW: Interface = Interface {
    attrs: &[ro("cells", row_cells)],
    reflects: &[s("align", "align"), s("ch", "char"), s("chOff", "charoff"), s("vAlign", "valign"), s("bgColor", "bgcolor")],
    methods: &[op!("insertCell", 0, insert_cell), op!("deleteCell", 1, delete_cell)],
    ..Interface::new("HTMLTableRowElement", Some(Iface::HTMLElement))
};

pub(crate) fn install_rows(cx: &mut Cx<'_>) {
    static INDEX: feather_js::NativeSpec = feather_js::NativeSpec::function("", 0, row_index);
    let Some(proto) = crate::binding::proto_of(cx, Iface::HTMLTableRowElement).as_object() else {
        return;
    };
    for (name, section) in [("rowIndex", false), ("sectionRowIndex", true)] {
        let get = cx.native_function_with(&INDEX, &format!("get {name}"), &[Value::boolean(section)]);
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

fn cell_index(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let e = this_element(cx, this)?;
    let doc = &host!(cx).doc;
    let Some(row) = doc.parent(e).filter(|&r| is_html_named(doc, r, "tr")) else {
        return Ok(Value::int(-1));
    };
    let i = doc
        .children(row)
        .filter(|&c| is_html_named(doc, c, "td") || is_html_named(doc, c, "th"))
        .position(|c| c == e);
    Ok(Value::int(i.map_or(-1, |i| i as i32)))
}

pub(crate) static HTML_TABLE_CELL: Interface = Interface {
    attrs: &[ro("cellIndex", cell_index)],
    reflects: &[
        reflect("colSpan", "colspan", ULong(1)),
        reflect("rowSpan", "rowspan", ULong(1)),
        s("headers", "headers"),
        s("abbr", "abbr"),
        s("scope", "scope"),
        s("align", "align"),
        s("axis", "axis"),
        s("height", "height"),
        s("width", "width"),
        s("ch", "char"),
        s("chOff", "charoff"),
        b("noWrap", "nowrap"),
        s("vAlign", "valign"),
        s("bgColor", "bgcolor"),
    ],
    ..Interface::new("HTMLTableCellElement", Some(Iface::HTMLElement))
};

// ----- forms -----

/// The form an element belongs to: its `form` attribute's target, else the
/// nearest ancestor form.
fn owner_form(doc: &Document, e: NodeId) -> Option<NodeId> {
    if let Some(id) = attr(doc, e, "form") {
        return doc.element_by_id(id).filter(|&f| is_html_named(doc, f, "form"));
    }
    let mut at = doc.parent(e);
    while let Some(n) = at {
        if is_html_named(doc, n, "form") {
            return Some(n);
        }
        at = doc.parent(n);
    }
    None
}

fn form_owner(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let e = this_element(cx, this)?;
    let f = owner_form(&host!(cx).doc, e);
    Ok(wrap_opt(cx, f))
}

fn form_elements(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let e = this_element(cx, this)?;
    collections::live(cx, CollectionKind::FormElements, e, 0, Iface::HTMLFormControlsCollection)
}

fn form_length(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let e = this_element(cx, this)?;
    let h = host!(cx);
    let slot = h.add_collection(crate::collections::Collection::new(CollectionKind::FormElements, e));
    let n = crate::collections::nodes_of(h, slot).len();
    if let Some(entry) = h.collections.get_mut(slot as usize) {
        *entry = None;
    }
    h.collection_free.push(slot);
    Ok(Value::from_usize(n))
}




pub(crate) static HTML_FORM: Interface = Interface {
    attrs: &[ro("elements", form_elements), ro("length", form_length), ro("relList", rel_list)],
    reflects: &[
        u("action", "action"),
        reflect("method", "method", ReflectKind::Enum(&["get", "post", "dialog"], "get", "get")),
        reflect("enctype", "enctype", ReflectKind::Enum(&["application/x-www-form-urlencoded", "multipart/form-data", "text/plain"], "application/x-www-form-urlencoded", "application/x-www-form-urlencoded")),
        reflect("encoding", "enctype", ReflectKind::Enum(&["application/x-www-form-urlencoded", "multipart/form-data", "text/plain"], "application/x-www-form-urlencoded", "application/x-www-form-urlencoded")),
        s("target", "target"),
        s("name", "name"),
        b("noValidate", "novalidate"),
        s("acceptCharset", "accept-charset"),
        s("autocomplete", "autocomplete"),
        s("rel", "rel"),
    ],
    methods: crate::forms::FORM_METHODS,
    ..Interface::new("HTMLFormElement", Some(Iface::HTMLElement))
};

fn label_control(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let e = this_element(cx, this)?;
    let found = {
        let doc = &host!(cx).doc;
        let labelable = |n: NodeId| {
            ["button", "input", "meter", "output", "progress", "select", "textarea"]
                .iter()
                .any(|name| is_html_named(doc, n, name))
                && !(is_html_named(doc, n, "input") && input_type(doc, n) == "hidden")
        };
        match attr(doc, e, "for") {
            Some(id) => doc.element_by_id(id).filter(|&n| labelable(n)),
            None => {
                let mut at = doc.first_child(e);
                let mut found = None;
                while let Some(n) = at {
                    if doc.kind(n) == NodeKind::Element && labelable(n) {
                        found = Some(n);
                        break;
                    }
                    at = next_in_tree(doc, e, n);
                }
                found
            }
        }
    };
    Ok(wrap_opt(cx, found))
}

pub(crate) static HTML_LABEL: Interface = Interface {
    attrs: &[ro("control", label_control), ro("form", form_owner)],
    reflects: &[s("htmlFor", "for")],
    ..Interface::new("HTMLLabelElement", Some(Iface::HTMLElement))
};

const INPUT_TYPES: &[&str] = &[
    "hidden", "text", "search", "tel", "url", "email", "password", "date", "month", "week", "time",
    "datetime-local", "number", "range", "color", "checkbox", "radio", "file", "submit", "image",
    "reset", "button",
];

pub(crate) fn input_type(doc: &Document, e: NodeId) -> String {
    let t = doc.attribute(e, atom::TYPE).unwrap_or("").to_ascii_lowercase();
    if INPUT_TYPES.contains(&t.as_str()) { t } else { "text".into() }
}


/// The value of a control: what script or the user set, else its default.
fn control_value(h: &HostState, e: NodeId) -> String {
    if is_html_named(&h.doc, e, "textarea") {
        crate::forms::textarea_value(h, e)
    } else {
        crate::forms::input_value(h, e)
    }
}

fn in_value(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let e = this_element(cx, this)?;
    let v = crate::forms::input_value(host!(cx), e);
    Ok(cx.string(&v))
}

fn in_set_value(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let e = this_element(cx, this)?;
    let v = nullable_string(cx, args.get(cx, 0), false)?.unwrap_or_default();
    crate::forms::set_input_value(cx, e, &v)?;
    Ok(Value::UNDEFINED)
}

fn in_checked(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let e = this_element(cx, this)?;
    Ok(Value::boolean(crate::forms::is_checked(host!(cx), e)))
}

fn in_set_checked(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let e = this_element(cx, this)?;
    let on = cx.to_boolean(args.get(cx, 0));
    crate::forms::set_checked(host!(cx), e, on);
    Ok(Value::UNDEFINED)
}

fn in_indeterminate(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let e = this_element(cx, this)?;
    Ok(Value::boolean(host!(cx).forms.is_indeterminate(e)))
}

fn in_set_indeterminate(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let e = this_element(cx, this)?;
    let on = cx.to_boolean(args.get(cx, 0));
    let h = host!(cx);
    h.forms.set_indeterminate(e, on);
    h.value_epoch = h.value_epoch.wrapping_add(1);
    Ok(Value::UNDEFINED)
}

fn control_labels(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let e = this_element(cx, this)?;
    let labels = feather_forms::labels_for(&host!(cx).doc, e);
    let mark = cx.roots_mark();
    let mut values = Vec::with_capacity(labels.len());
    for l in labels {
        let v = wrap(cx, l);
        cx.root(v);
        values.push(v);
    }
    let array = cx.array_from(&values);
    cx.reset_roots(mark);
    Ok(Value::object(array))
}

fn in_type(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let e = this_element(cx, this)?;
    let t = input_type(&host!(cx).doc, e);
    Ok(cx.string(&t))
}

fn in_set_type(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let e = this_element(cx, this)?;
    let v = arg_string(cx, &args, 0)?;
    set_attr(cx, e, "type", Some(&v));
    Ok(Value::UNDEFINED)
}

fn in_select(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    this_element(cx, this)?;
    Ok(Value::UNDEFINED)
}

fn in_selection(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let e = this_element(cx, this)?;
    let n = crate::util::utf16_len(&control_value(host!(cx), e));
    Ok(Value::from_usize(n))
}

static CONTROL_REFLECTS_INPUT: &[Reflect] = &[
    s("accept", "accept"),
    s("alt", "alt"),
    s("autocomplete", "autocomplete"),
    b("defaultChecked", "checked"),
    s("dirName", "dirname"),
    b("disabled", "disabled"),
    u("formAction", "formaction"),
    s("formEnctype", "formenctype"),
    s("formMethod", "formmethod"),
    b("formNoValidate", "formnovalidate"),
    s("formTarget", "formtarget"),
    s("max", "max"),
    reflect("maxLength", "maxlength", Long(-1)),
    s("min", "min"),
    reflect("minLength", "minlength", Long(-1)),
    b("multiple", "multiple"),
    s("name", "name"),
    s("pattern", "pattern"),
    s("placeholder", "placeholder"),
    b("readOnly", "readonly"),
    b("required", "required"),
    reflect("size", "size", ULong(20)),
    u("src", "src"),
    s("step", "step"),
    s("defaultValue", "value"),
    s("align", "align"),
    s("useMap", "usemap"),
    reflect("height", "height", ULong(0)),
    reflect("width", "width", ULong(0)),
];

pub(crate) static HTML_INPUT: Interface = Interface {
    attrs: &[
        rw("value", in_value, in_set_value),
        rw("checked", in_checked, in_set_checked),
        rw("type", in_type, in_set_type),
        ro("form", form_owner),
        ro("files", he_null),
        ro("list", he_null),
        ro("labels", control_labels),
        rw("indeterminate", in_indeterminate, in_set_indeterminate),
        ro("selectionStart", in_selection),
        ro("selectionEnd", in_selection),
        rw("selectionDirection", he_empty_string, he_noop),
    ],
    reflects: CONTROL_REFLECTS_INPUT,
    methods: &[
        op!("select", 0, in_select),
        op!("setSelectionRange", 2, he_noop),
        op!("setRangeText", 1, he_noop),
        op!("stepUp", 0, he_noop),
        op!("stepDown", 0, he_noop),
        op!("showPicker", 0, he_noop),
    ],
    ..Interface::new("HTMLInputElement", Some(Iface::HTMLElement))
};

pub(crate) static HTML_BUTTON: Interface = Interface {
    attrs: &[ro("form", form_owner), ro("labels", control_labels)],
    reflects: &[
        b("disabled", "disabled"),
        u("formAction", "formaction"),
        b("formNoValidate", "formnovalidate"),
        s("formTarget", "formtarget"),
        s("name", "name"),
        reflect("type", "type", ReflectKind::Enum(&["submit", "reset", "button"], "submit", "submit")),
        s("value", "value"),
    ],
    methods: &[
    ],
    ..Interface::new("HTMLButtonElement", Some(Iface::HTMLElement))
};

// ----- select and option -----

fn select_of(doc: &Document, option: NodeId) -> Option<NodeId> {
    feather_forms::option_select(doc, option)
}

fn options_of(doc: &Document, select: NodeId) -> Vec<NodeId> {
    feather_forms::select_options(doc, select)
}

fn explicit_selected(h: &HostState, o: NodeId) -> bool {
    match h.selectedness.get(&o) {
        Some(&s) => s,
        None => h.doc.has_attribute(o, atom::SELECTED),
    }
}

/// Whether an option is selected: explicitly, or as the first option of
/// a single-choice select with nothing else selected.
pub(crate) fn option_selected(h: &HostState, o: NodeId) -> bool {
    if explicit_selected(h, o) {
        // In a single select, the last explicitly selected one wins.
        if let Some(sel) = select_of(&h.doc, o)
            && !h.doc.has_attribute(sel, atom::MULTIPLE)
        {
            let last = options_of(&h.doc, sel).into_iter().rfind(|&x| explicit_selected(h, x));
            return last == Some(o);
        }
        return true;
    }
    if let Some(sel) = select_of(&h.doc, o)
        && !h.doc.has_attribute(sel, atom::MULTIPLE)
    {
        let options = options_of(&h.doc, sel);
        if options.iter().any(|&x| explicit_selected(h, x)) {
            return false;
        }
        let size = attr(&h.doc, sel, "size").and_then(crate::util::parse_integer).unwrap_or(1);
        if size <= 1 {
            return options.iter().find(|&&x| !h.doc.has_attribute(x, atom::DISABLED)) == Some(&o);
        }
    }
    false
}

fn option_text(doc: &Document, o: NodeId) -> String {
    let raw = descendant_text(doc, o);
    raw.split(['\t', '\n', '\x0C', '\r', ' ']).filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" ")
}

fn opt_selected(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let e = this_element(cx, this)?;
    Ok(Value::boolean(option_selected(host!(cx), e)))
}

fn opt_set_selected(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let e = this_element(cx, this)?;
    let on = cx.to_boolean(args.get(cx, 0));
    let h = host!(cx);
    if on
        && let Some(sel) = select_of(&h.doc, e)
        && !h.doc.has_attribute(sel, atom::MULTIPLE)
    {
        for o in options_of(&h.doc, sel) {
            h.selectedness.insert(o, false);
        }
    }
    h.selectedness.insert(e, on);
    let sel = select_of(&h.doc, e);
    crate::forms::touch_select(h, sel);
    Ok(Value::UNDEFINED)
}

fn opt_value(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let e = this_element(cx, this)?;
    let v = {
        let doc = &host!(cx).doc;
        match doc.attribute(e, atom::VALUE) {
            Some(v) => v.to_string(),
            None => option_text(doc, e),
        }
    };
    Ok(cx.string(&v))
}

fn opt_set_value(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let e = this_element(cx, this)?;
    let v = arg_string(cx, &args, 0)?;
    set_attr(cx, e, "value", Some(&v));
    Ok(Value::UNDEFINED)
}

fn opt_text(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let e = this_element(cx, this)?;
    let v = option_text(&host!(cx).doc, e);
    Ok(cx.string(&v))
}

fn opt_label(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let e = this_element(cx, this)?;
    let v = {
        let doc = &host!(cx).doc;
        match attr(doc, e, "label") {
            Some(l) => l.to_string(),
            None => option_text(doc, e),
        }
    };
    Ok(cx.string(&v))
}

fn opt_set_label(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let e = this_element(cx, this)?;
    let v = arg_string(cx, &args, 0)?;
    set_attr(cx, e, "label", Some(&v));
    Ok(Value::UNDEFINED)
}

fn opt_index(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let e = this_element(cx, this)?;
    let doc = &host!(cx).doc;
    let i = select_of(doc, e).and_then(|s| options_of(doc, s).iter().position(|&o| o == e));
    Ok(Value::from_usize(i.unwrap_or(0)))
}

fn opt_form(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let e = this_element(cx, this)?;
    let f = {
        let doc = &host!(cx).doc;
        select_of(doc, e).and_then(|s| owner_form(doc, s))
    };
    Ok(wrap_opt(cx, f))
}

pub(crate) static HTML_OPTION: Interface = Interface {
    attrs: &[
        rw("selected", opt_selected, opt_set_selected),
        rw("value", opt_value, opt_set_value),
        rw("text", opt_text, a_set_text),
        rw("label", opt_label, opt_set_label),
        ro("index", opt_index),
        ro("form", opt_form),
    ],
    reflects: &[b("disabled", "disabled"), b("defaultSelected", "selected")],
    ..Interface::new("HTMLOptionElement", Some(Iface::HTMLElement))
};

pub(crate) static HTML_OPTGROUP: Interface = html("HTMLOptGroupElement", &[b("disabled", "disabled"), s("label", "label")]);

fn datalist_options(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let e = this_element(cx, this)?;
    collections::live(cx, CollectionKind::Options, e, 0, Iface::HTMLCollection)
}

pub(crate) static HTML_DATALIST: Interface = Interface {
    attrs: &[ro("options", datalist_options)],
    ..Interface::new("HTMLDataListElement", Some(Iface::HTMLElement))
};

fn sel_options(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let e = this_element(cx, this)?;
    collections::live(cx, CollectionKind::Options, e, 0, Iface::HTMLOptionsCollection)
}

fn sel_selected_options(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let e = this_element(cx, this)?;
    collections::live(cx, CollectionKind::SelectedOptions, e, 0, Iface::HTMLCollection)
}

fn sel_selected_index(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let e = this_element(cx, this)?;
    let h = host!(cx);
    let i = options_of(&h.doc, e).iter().position(|&o| option_selected(h, o));
    Ok(Value::int(i.map_or(-1, |i| i as i32)))
}

fn sel_set_selected_index(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let e = this_element(cx, this)?;
    let index = cx.to_int32(args.get(cx, 0))?;
    let h = host!(cx);
    for (i, o) in options_of(&h.doc, e).into_iter().enumerate() {
        h.selectedness.insert(o, i as i32 == index);
    }
    crate::forms::touch_select(h, Some(e));
    Ok(Value::UNDEFINED)
}

fn sel_value(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let e = this_element(cx, this)?;
    let v = {
        let h = host!(cx);
        options_of(&h.doc, e)
            .into_iter()
            .find(|&o| option_selected(h, o))
            .map(|o| match h.doc.attribute(o, atom::VALUE) {
                Some(v) => v.to_string(),
                None => option_text(&h.doc, o),
            })
            .unwrap_or_default()
    };
    Ok(cx.string(&v))
}

fn sel_set_value(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let e = this_element(cx, this)?;
    let v = arg_string(cx, &args, 0)?;
    let h = host!(cx);
    let mut done = false;
    for o in options_of(&h.doc, e) {
        let ov = match h.doc.attribute(o, atom::VALUE) {
            Some(x) => x.to_string(),
            None => option_text(&h.doc, o),
        };
        let hit = !done && ov == v;
        done |= hit;
        h.selectedness.insert(o, hit);
    }
    crate::forms::touch_select(h, Some(e));
    Ok(Value::UNDEFINED)
}

fn sel_length(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let e = this_element(cx, this)?;
    Ok(Value::from_usize(options_of(&host!(cx).doc, e).len()))
}

fn sel_type(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let e = this_element(cx, this)?;
    let multiple = host!(cx).doc.has_attribute(e, atom::MULTIPLE);
    Ok(cx.string(if multiple { "select-multiple" } else { "select-one" }))
}

fn sel_item(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let e = this_element(cx, this)?;
    let i = cx.to_uint32(args.get(cx, 0))? as usize;
    let o = options_of(&host!(cx).doc, e).get(i).copied();
    Ok(wrap_opt(cx, o))
}

fn sel_add(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let e = this_element(cx, this)?;
    let node = crate::dom::arg_node(cx, &args, 0, "add")?;
    let before = args.get(cx, 1);
    let reference = if let Some(n) = crate::binding::node_of(cx, before) {
        Some(n)
    } else if before.is_number() {
        let i = cx.to_int32(before)?;
        let options = options_of(&host!(cx).doc, e);
        usize::try_from(i).ok().and_then(|i| options.get(i).copied())
    } else {
        None
    };
    let parent = match reference {
        Some(r) => host!(cx).doc.parent(r).unwrap_or(e),
        None => e,
    };
    crate::dom::insert(cx, parent, node, reference)?;
    Ok(Value::UNDEFINED)
}

fn sel_remove(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let e = this_element(cx, this)?;
    if args.is_empty() {
        if let Some(p) = host!(cx).doc.parent(e) {
            crate::dom::remove(cx, p, e)?;
        }
        return Ok(Value::UNDEFINED);
    }
    let i = cx.to_int32(args.get(cx, 0))?;
    let options = options_of(&host!(cx).doc, e);
    let o = usize::try_from(i).ok().and_then(|i| options.get(i).copied());
    if let Some(o) = o
        && let Some(p) = host!(cx).doc.parent(o)
    {
        crate::dom::remove(cx, p, o)?;
    }
    Ok(Value::UNDEFINED)
}

pub(crate) static HTML_SELECT: Interface = Interface {
    attrs: &[
        ro("options", sel_options),
        ro("selectedOptions", sel_selected_options),
        rw("selectedIndex", sel_selected_index, sel_set_selected_index),
        rw("value", sel_value, sel_set_value),
        ro("length", sel_length),
        ro("type", sel_type),
        ro("form", form_owner),
        ro("labels", control_labels),
    ],
    reflects: &[
        s("autocomplete", "autocomplete"),
        b("disabled", "disabled"),
        b("multiple", "multiple"),
        s("name", "name"),
        b("required", "required"),
        reflect("size", "size", ULong(0)),
    ],
    methods: &[
        op!("item", 1, sel_item),
        op!("add", 1, sel_add),
        op!("remove", 0, sel_remove),
    ],
    ..Interface::new("HTMLSelectElement", Some(Iface::HTMLElement))
};

fn ta_value(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let e = this_element(cx, this)?;
    let v = control_value(host!(cx), e);
    Ok(cx.string(&v))
}

fn ta_set_value(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let e = this_element(cx, this)?;
    let v = nullable_string(cx, args.get(cx, 0), false)?.unwrap_or_default();
    crate::forms::set_textarea_value(host!(cx), e, &v);
    Ok(Value::UNDEFINED)
}

fn ta_default_value(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let e = this_element(cx, this)?;
    let v = descendant_text(&host!(cx).doc, e);
    Ok(cx.string(&v))
}

fn ta_text_length(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let e = this_element(cx, this)?;
    let n = crate::util::utf16_len(&control_value(host!(cx), e));
    Ok(Value::from_usize(n))
}

fn ta_type(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    this_element(cx, this)?;
    Ok(cx.string("textarea"))
}

pub(crate) static HTML_TEXTAREA: Interface = Interface {
    attrs: &[
        rw("value", ta_value, ta_set_value),
        rw("defaultValue", ta_default_value, a_set_text),
        ro("textLength", ta_text_length),
        ro("type", ta_type),
        ro("form", form_owner),
        ro("labels", control_labels),
        ro("selectionStart", in_selection),
        ro("selectionEnd", in_selection),
    ],
    reflects: &[
        s("autocomplete", "autocomplete"),
        reflect("cols", "cols", ULong(20)),
        s("dirName", "dirname"),
        b("disabled", "disabled"),
        reflect("maxLength", "maxlength", Long(-1)),
        reflect("minLength", "minlength", Long(-1)),
        s("name", "name"),
        s("placeholder", "placeholder"),
        b("readOnly", "readonly"),
        b("required", "required"),
        reflect("rows", "rows", ULong(2)),
        s("wrap", "wrap"),
    ],
    methods: &[
        op!("select", 0, in_select),
        op!("setSelectionRange", 2, he_noop),
        op!("setRangeText", 1, he_noop),
    ],
    ..Interface::new("HTMLTextAreaElement", Some(Iface::HTMLElement))
};

fn out_value(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let e = this_element(cx, this)?;
    let v = descendant_text(&host!(cx).doc, e);
    Ok(cx.string(&v))
}

fn out_for(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let e = this_element(cx, this)?;
    collections::token_list(cx, e, "for")
}

fn out_type(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    this_element(cx, this)?;
    Ok(cx.string("output"))
}

pub(crate) static HTML_OUTPUT: Interface = Interface {
    attrs: &[
        rw("value", out_value, a_set_text),
        rw("defaultValue", out_value, a_set_text),
        ro("htmlFor", out_for),
        ro("type", out_type),
        ro("form", form_owner),
        ro("labels", control_labels),
    ],
    reflects: &[s("name", "name")],
    ..Interface::new("HTMLOutputElement", Some(Iface::HTMLElement))
};

fn number_attr(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let e = this_element(cx, this)?;
    let which = args.captured(cx, 0);
    let name = cx.to_rust_string(which)?;
    let default = if name == "max" { 1.0 } else { 0.0 };
    let v = attr(&host!(cx).doc, e, &name)
        .and_then(|t| t.trim().parse::<f64>().ok())
        .filter(|n| n.is_finite())
        .unwrap_or(default);
    Ok(Value::number(v))
}

fn set_number_attr(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let e = this_element(cx, this)?;
    let which = args.captured(cx, 0);
    let name = cx.to_rust_string(which)?;
    let n = cx.to_number(args.get(cx, 0))?;
    if !n.is_finite() {
        return Err(cx.type_error("The value is not a finite number."));
    }
    let text = cx.number_to_string(n);
    let text = cx.to_rust_string(text)?;
    set_attr(cx, e, &name, Some(&text));
    Ok(Value::UNDEFINED)
}

pub(crate) static HTML_PROGRESS: Interface = Interface {
    attrs: &[ro("position", he_zero), ro("labels", control_labels)],
    ..Interface::new("HTMLProgressElement", Some(Iface::HTMLElement))
};
pub(crate) static HTML_METER: Interface = Interface {
    attrs: &[ro("labels", control_labels)],
    ..Interface::new("HTMLMeterElement", Some(Iface::HTMLElement))
};

pub(crate) fn install_numbers(cx: &mut Cx<'_>) {
    static GET: feather_js::NativeSpec = feather_js::NativeSpec::function("", 0, number_attr);
    static SET: feather_js::NativeSpec = feather_js::NativeSpec::function("", 1, set_number_attr);
    for (iface, names) in [
        (Iface::HTMLProgressElement, &["value", "max"][..]),
        (Iface::HTMLMeterElement, &["value", "min", "max", "low", "high", "optimum"][..]),
    ] {
        let Some(proto) = crate::binding::proto_of(cx, iface).as_object() else {
            continue;
        };
        for name in names {
            let captured = cx.string(name);
            let get = cx.native_function_with(&GET, &format!("get {name}"), &[captured]);
            let set = cx.native_function_with(&SET, &format!("set {name}"), &[captured]);
            let key = cx.key(name);
            let _ = cx.define_own_property(
                proto,
                key,
                &feather_js::Descriptor {
                    get: Some(Value::object(get)),
                    set: Some(Value::object(set)),
                    enumerable: Some(true),
                    configurable: Some(true),
                    ..feather_js::Descriptor::default()
                },
            );
        }
    }
}

fn fieldset_type(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    this_element(cx, this)?;
    Ok(cx.string("fieldset"))
}

pub(crate) static HTML_FIELDSET: Interface = Interface {
    attrs: &[ro("form", form_owner), ro("type", fieldset_type), ro("elements", form_elements)],
    reflects: &[b("disabled", "disabled"), s("name", "name")],
    ..Interface::new("HTMLFieldSetElement", Some(Iface::HTMLElement))
};

fn legend_form(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let e = this_element(cx, this)?;
    let f = {
        let doc = &host!(cx).doc;
        doc.parent(e).filter(|&p| is_html_named(doc, p, "fieldset")).and_then(|p| owner_form(doc, p))
    };
    Ok(wrap_opt(cx, f))
}

pub(crate) static HTML_LEGEND: Interface = Interface {
    attrs: &[ro("form", legend_form)],
    reflects: &[s("align", "align")],
    ..Interface::new("HTMLLegendElement", Some(Iface::HTMLElement))
};

pub(crate) static HTML_DETAILS: Interface = html("HTMLDetailsElement", &[b("open", "open"), s("name", "name")]);

fn dialog_show(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let e = this_element(cx, this)?;
    set_attr(cx, e, "open", Some(""));
    Ok(Value::UNDEFINED)
}

fn dialog_close(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let e = this_element(cx, this)?;
    let open = host!(cx).doc.lookup_atom("open").is_some_and(|a| host_opt(cx).is_some_and(|h| h.doc.has_attribute(e, a)));
    if !open {
        return Ok(Value::UNDEFINED);
    }
    if !args.get(cx, 0).is_undefined() {
        let v = arg_string(cx, &args, 0)?;
        host!(cx).dialog_return.insert(e, v);
    }
    set_attr(cx, e, "open", None);
    crate::event::fire(cx, crate::event::TargetKey::Node(e), "close", false, false)?;
    Ok(Value::UNDEFINED)
}

fn dialog_return_value(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let e = this_element(cx, this)?;
    let v = host!(cx).dialog_return.get(&e).cloned().unwrap_or_default();
    Ok(cx.string(&v))
}

fn dialog_set_return_value(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let e = this_element(cx, this)?;
    let v = arg_string(cx, &args, 0)?;
    host!(cx).dialog_return.insert(e, v);
    Ok(Value::UNDEFINED)
}

pub(crate) static HTML_DIALOG: Interface = Interface {
    attrs: &[rw("returnValue", dialog_return_value, dialog_set_return_value)],
    reflects: &[b("open", "open")],
    methods: &[
        op!("show", 0, dialog_show),
        op!("showModal", 0, dialog_show),
        op!("close", 0, dialog_close),
        op!("requestClose", 0, dialog_close),
    ],
    ..Interface::new("HTMLDialogElement", Some(Iface::HTMLElement))
};

// ----- script, template, slot, canvas -----

fn script_text(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let e = this_element(cx, this)?;
    let doc = &host!(cx).doc;
    let text: String = doc.children(e).filter_map(|c| doc.text(c)).collect();
    Ok(cx.string(&text))
}

fn script_async(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let e = this_element(cx, this)?;
    let h = host!(cx);
    let forced = !h.parser_inserted.contains(&e) && !h.async_cleared.contains(&e);
    Ok(Value::boolean(forced || h.doc.has_attribute(e, atom::ASYNC)))
}

fn script_set_async(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let e = this_element(cx, this)?;
    let on = cx.to_boolean(args.get(cx, 0));
    host!(cx).async_cleared.insert(e);
    set_attr(cx, e, "async", if on { Some("") } else { None });
    Ok(Value::UNDEFINED)
}

pub(crate) static HTML_SCRIPT: Interface = Interface {
    attrs: &[rw("text", script_text, a_set_text), rw("async", script_async, script_set_async)],
    reflects: &[
        u("src", "src"),
        s("type", "type"),
        b("noModule", "nomodule"),
        b("defer", "defer"),
        reflect("crossOrigin", "crossorigin", NullableStr),
        s("integrity", "integrity"),
        s("referrerPolicy", "referrerpolicy"),
        s("charset", "charset"),
        s("event", "event"),
        s("htmlFor", "for"),
        s("fetchPriority", "fetchpriority"),
        s("blocking", "blocking"),
    ],
    ..Interface::new("HTMLScriptElement", Some(Iface::HTMLElement))
};

fn template_content(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let e = this_element(cx, this)?;
    let contents = {
        let h = host!(cx);
        match h.doc.template_contents(e) {
            Some(c) => c,
            None => {
                let f = h.doc.create_fragment();
                h.doc.set_template_contents(e, f);
                f
            }
        }
    };
    Ok(wrap(cx, contents))
}

pub(crate) static HTML_TEMPLATE: Interface = Interface {
    attrs: &[ro("content", template_content)],
    reflects: &[
        s("shadowRootMode", "shadowrootmode"),
        b("shadowRootDelegatesFocus", "shadowrootdelegatesfocus"),
        b("shadowRootClonable", "shadowrootclonable"),
        b("shadowRootSerializable", "shadowrootserializable"),
    ],
    ..Interface::new("HTMLTemplateElement", Some(Iface::HTMLElement))
};

fn slot_flatten_opt(cx: &mut Cx<'_>, args: &Args) -> JsResult<bool> {
    let opt = args.get(cx, 0);
    if opt.is_undefined() || opt.is_null() {
        return Ok(false);
    }
    let Some(obj) = opt.as_object() else {
        return Err(cx.type_error(
            "Failed to execute on 'HTMLSlotElement': The provided value is not of type 'AssignedNodesOptions'.",
        ));
    };
    let v = cx.get_named(obj, "flatten")?;
    Ok(cx.to_boolean(v))
}

fn slot_assigned_nodes(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let slot = this_element(cx, this)?;
    if !host!(cx).doc.is_slot(slot) {
        return Err(cx.type_error("Illegal invocation"));
    }
    let flatten = slot_flatten_opt(cx, &args)?;
    let nodes = host!(cx).doc.assigned_nodes(slot, flatten);
    let mark = cx.roots_mark();
    let mut values = Vec::with_capacity(nodes.len());
    for n in nodes {
        let v = wrap(cx, n);
        cx.root(v);
        values.push(v);
    }
    let arr = cx.array_from(&values);
    cx.reset_roots(mark);
    Ok(Value::object(arr))
}

fn slot_assigned_elements(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let slot = this_element(cx, this)?;
    if !host!(cx).doc.is_slot(slot) {
        return Err(cx.type_error("Illegal invocation"));
    }
    let flatten = slot_flatten_opt(cx, &args)?;
    let nodes = host!(cx).doc.assigned_elements(slot, flatten);
    let mark = cx.roots_mark();
    let mut values = Vec::with_capacity(nodes.len());
    for n in nodes {
        let v = wrap(cx, n);
        cx.root(v);
        values.push(v);
    }
    let arr = cx.array_from(&values);
    cx.reset_roots(mark);
    Ok(Value::object(arr))
}

fn slot_assign(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let slot = this_element(cx, this)?;
    if !host!(cx).doc.is_slot(slot) {
        return Err(cx.type_error("Illegal invocation"));
    }
    let mut nodes = Vec::with_capacity(args.len());
    for i in 0..args.len() {
        let v = args.get(cx, i);
        let Some(n) = crate::binding::node_of(cx, v) else {
            return Err(cx.type_error(
                "Failed to execute 'assign' on 'HTMLSlotElement': arguments must be Element or Text nodes.",
            ));
        };
        let ok = matches!(host!(cx).doc.kind(n), NodeKind::Element | NodeKind::Text);
        if !ok {
            return Err(cx.type_error(
                "Failed to execute 'assign' on 'HTMLSlotElement': arguments must be Element or Text nodes.",
            ));
        }
        nodes.push(n);
    }
    let snaps = {
        let h = host!(cx);
        let mut snaps = Vec::new();
        let sr = h.doc.root_node(slot);
        if h.doc.is_shadow_root(sr) {
            snaps.push(crate::dom::snapshot_slots_for_shadow_root(&h.doc, sr));
        }
        h.doc.assign_slot_manual(slot, &nodes);
        snaps
    };
    crate::dom::finish_slot_snapshots(cx, snaps);
    Ok(Value::UNDEFINED)
}

pub(crate) static HTML_SLOT: Interface = Interface {
    reflects: &[s("name", "name")],
    methods: &[
        op!("assignedNodes", 0, slot_assigned_nodes),
        op!("assignedElements", 0, slot_assigned_elements),
        op!("assign", 0, slot_assign),
    ],
    ..Interface::new("HTMLSlotElement", Some(Iface::HTMLElement))
};

/// `width` / `height` of a canvas: reflected `unsigned long`s whose
/// setting (even to the same value) resets the bitmap and its context.
fn canvas_width(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    canvas_size_of(cx, this, args, 0)
}
fn canvas_height(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    canvas_size_of(cx, this, args, 1)
}
fn canvas_set_width(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    canvas_set_size_of(cx, this, args, 0)
}
fn canvas_set_height(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    canvas_set_size_of(cx, this, args, 1)
}

fn canvas_size_of(cx: &mut Cx<'_>, this: Value, _args: Args, which: u8) -> JsResult<Value> {
    let e = this_element(cx, this)?;
    let (w, h) = crate::canvas::element_size(host!(cx), e);
    Ok(Value::number(f64::from(if which == 0 { w } else { h })))
}

fn canvas_set_size_of(cx: &mut Cx<'_>, this: Value, args: Args, which: u8) -> JsResult<Value> {
    let e = this_element(cx, this)?;
    let v = args.get(cx, 0);
    let n = cx.to_uint32(v)?;
    let n = if n > i32::MAX as u32 { if which == 0 { 300 } else { 150 } } else { n };
    set_attr(cx, e, if which == 0 { "width" } else { "height" }, Some(&n.to_string()));
    crate::canvas::dimensions_changed(host!(cx), e);
    Ok(Value::UNDEFINED)
}

pub(crate) static HTML_CANVAS: Interface = Interface {
    attrs: &[rw("width", canvas_width, canvas_set_width), rw("height", canvas_height, canvas_set_height)],
    ..Interface::new("HTMLCanvasElement", Some(Iface::HTMLElement))
};

pub(crate) static HTML_FRAMESET: Interface = html("HTMLFrameSetElement", &[s("cols", "cols"), s("rows", "rows")]);
pub(crate) static HTML_FRAME: Interface = Interface {
    attrs: &[
        ro("contentDocument", crate::frames::content_document),
        ro("contentWindow", crate::frames::content_window),
    ],
    reflects: &[
        s("name", "name"),
        s("scrolling", "scrolling"),
        u("src", "src"),
        s("frameBorder", "frameborder"),
        u("longDesc", "longdesc"),
        b("noResize", "noresize"),
        s("marginHeight", "marginheight"),
        s("marginWidth", "marginwidth"),
    ],
    ..Interface::new("HTMLFrameElement", Some(Iface::HTMLElement))
};
pub(crate) static HTML_DIRECTORY: Interface = html("HTMLDirectoryElement", &[b("compact", "compact")]);
pub(crate) static HTML_FONT: Interface = html("HTMLFontElement", &[s("color", "color"), s("face", "face"), s("size", "size")]);
pub(crate) static HTML_MARQUEE: Interface = Interface {
    reflects: &[
        s("behavior", "behavior"),
        s("bgColor", "bgcolor"),
        s("direction", "direction"),
        s("height", "height"),
        reflect("hspace", "hspace", ULong(0)),
        reflect("loop", "loop", Long(-1)),
        reflect("scrollAmount", "scrollamount", ULong(6)),
        reflect("scrollDelay", "scrolldelay", ULong(85)),
        b("trueSpeed", "truespeed"),
        reflect("vspace", "vspace", ULong(0)),
        s("width", "width"),
    ],
    methods: &[op!("start", 0, he_noop), op!("stop", 0, he_noop)],
    ..Interface::new("HTMLMarqueeElement", Some(Iface::HTMLElement))
};
pub(crate) static HTML_PARAM: Interface = html("HTMLParamElement", &[s("name", "name"), s("value", "value"), s("type", "type"), s("valueType", "valuetype")]);

// ----- SVG and MathML -----

fn svg_owner(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let e = this_element(cx, this)?;
    let found = {
        let doc = &host!(cx).doc;
        let mut at = doc.parent(e);
        let mut found = None;
        while let Some(n) = at {
            if doc.known_namespace(n) == Some(Namespace::Svg) && local(doc, n) == "svg" {
                found = Some(n);
                break;
            }
            at = doc.parent(n);
        }
        found
    };
    Ok(wrap_opt(cx, found))
}

pub(crate) static SVG_ELEMENT: Interface = Interface {
    attrs: &[
        rw("style", he_style, he_set_style),
        ro("dataset", he_dataset),
        ro("ownerSVGElement", svg_owner),
        ro("viewportElement", svg_owner),
        rw("tabIndex", he_tab_index, he_set_tab_index),
    ],
    reflects: &[b("autofocus", "autofocus"), s("nonce", "nonce")],
    methods: &[op!("focus", 0, crate::forms::he_focus), op!("blur", 0, crate::forms::he_blur)],
    ..Interface::new("SVGElement", Some(Iface::Element))
};
pub(crate) static SVG_GRAPHICS: Interface = Interface {
    methods: &[op!("getBBox", 0, svg_bbox)],
    ..Interface::new("SVGGraphicsElement", Some(Iface::SVGElement))
};
pub(crate) static SVG_SVG: Interface = Interface::new("SVGSVGElement", Some(Iface::SVGGraphicsElement));

fn svg_bbox(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    this_element(cx, this)?;
    crate::window::empty_rect(cx)
}

pub(crate) static MATHML_ELEMENT: Interface = Interface {
    attrs: &[
        rw("style", he_style, he_set_style),
        ro("dataset", he_dataset),
        rw("tabIndex", he_tab_index, he_set_tab_index),
    ],
    reflects: &[b("autofocus", "autofocus"), s("nonce", "nonce")],
    methods: &[op!("focus", 0, crate::forms::he_focus), op!("blur", 0, crate::forms::he_blur)],
    ..Interface::new("MathMLElement", Some(Iface::Element))
};
