//! Conversions and checks shared by the bindings.

use feather_dom::{Document, NodeId};
use feather_js::{Args, Cx, JsResult, Thrown, Value};
use feather_url::Url;

use crate::binding::host_opt;
use crate::host::HostState;

/// Throws a `DOMException` with the given name (`"HierarchyRequestError"`,
/// ...) and message.
pub(crate) fn dom_error(cx: &mut Cx<'_>, name: &str, message: &str) -> Thrown {
    let ctor = host_opt(cx).map_or(Value::UNDEFINED, |h| h.realm.dom_exception);
    if ctor.is_object() {
        let message = cx.string(message);
        let name = cx.string(name);
        match cx.construct(ctor, &[message, name], ctor) {
            Ok(value) => cx.throw(value),
            Err(thrown) => thrown,
        }
    } else {
        cx.type_error(&format!("{name}: {message}"))
    }
}

/// The DOMException name of a tree-mutation failure.
pub(crate) fn tree_error(cx: &mut Cx<'_>, error: feather_webcore::TreeMutationError) -> Thrown {
    use feather_webcore::TreeMutationError as E;
    match error {
        E::HierarchyRequest => dom_error(
            cx,
            "HierarchyRequestError",
            "The operation would yield an incorrect node tree.",
        ),
        E::NotFound => dom_error(cx, "NotFoundError", "The node to be removed is not a child of this node."),
        E::OutOfMemory => cx.range_error("out of memory"),
    }
}

/// Argument `i` converted to a string (`DOMString`).
pub(crate) fn arg_string(cx: &mut Cx<'_>, args: &Args, i: usize) -> JsResult<String> {
    let value = args.get(cx, i);
    cx.to_rust_string(value)
}

/// A string, or `None` for null (`DOMString?`); undefined is "undefined"
/// unless `undefined_is_null`.
pub(crate) fn nullable_string(
    cx: &mut Cx<'_>,
    value: Value,
    undefined_is_null: bool,
) -> JsResult<Option<String>> {
    if value.is_null() || (undefined_is_null && value.is_undefined()) {
        Ok(None)
    } else {
        Ok(Some(cx.to_rust_string(value)?))
    }
}

/// A string value, or null.
pub(crate) fn string_or_null(cx: &mut Cx<'_>, text: Option<&str>) -> Value {
    match text {
        Some(t) => cx.string(t),
        None => Value::NULL,
    }
}

/// HTML's rules for parsing integers: leading whitespace, a sign, digits.
pub(crate) fn parse_integer(text: &str) -> Option<i64> {
    let t = text.trim_start_matches(['\t', '\n', '\x0C', '\r', ' ']);
    let (negative, digits) = match t.as_bytes().first() {
        Some(b'-') => (true, &t[1..]),
        Some(b'+') => (false, &t[1..]),
        _ => (false, t),
    };
    let end = digits
        .bytes()
        .position(|b| !b.is_ascii_digit())
        .unwrap_or(digits.len());
    if end == 0 {
        return None;
    }
    let mut n: i64 = 0;
    for b in digits[..end].bytes() {
        n = n.checked_mul(10)?.checked_add(i64::from(b - b'0'))?;
        if n > i64::from(u32::MAX) * 2 {
            return None;
        }
    }
    Some(if negative { -n } else { n })
}

/// The document's base URL: the first `<base href>`, else its address.
pub(crate) fn base_url(h: &HostState) -> Url {
    base_url_of(h, h.doc.root())
}

/// The base URL of document `d`: its first `<base href>`, else its
/// address.
pub(crate) fn base_url_of(h: &HostState, d: NodeId) -> Url {
    let doc = &h.doc;
    let own = h.document_url(d);
    let mut node = doc.first_child(d);
    let mut steps = 0usize;
    while let Some(n) = node {
        steps += 1;
        if steps > 100_000 {
            break;
        }
        if doc.is_html_element(n, feather_dom::atom::BASE)
            && let Some(href) = doc.attribute(n, feather_dom::atom::HREF)
        {
            if let Ok(url) = own.join(href) {
                // CSP `base-uri` (the page's policy) may refuse it.
                if d == doc.root()
                    && !h.csp.is_empty()
                    && !h.csp.set.check_navigation(feather_security::csp::NavigationDirective::BaseUri, &url, own).allowed
                {
                    break;
                }
                return url;
            }
            break;
        }
        node = next_in_tree(doc, d, n);
    }
    // `about:srcdoc` and `about:blank` frames take their container's.
    if d != doc.root()
        && matches!(own.href(), "about:srcdoc" | "about:blank")
        && let Some(f) = h.frame_of_doc(d)
        && let Some(frame) = h.frame_list.get(f as usize)
    {
        let parent = h.node_document(frame.element);
        if parent != d {
            return base_url_of(h, parent);
        }
    }
    own.clone()
}

/// `value` resolved against the document's base URL.
pub(crate) fn resolve_url(h: &HostState, value: &str) -> Option<String> {
    base_url(h).join(value).ok().map(|u| u.href().to_string())
}

/// The node after `node` in tree order, staying inside `root`.
pub(crate) fn next_in_tree(doc: &Document, root: NodeId, node: NodeId) -> Option<NodeId> {
    if let Some(child) = doc.first_child(node) {
        return Some(child);
    }
    let mut at = node;
    loop {
        if at == root {
            return None;
        }
        if let Some(next) = doc.next_sibling(at) {
            return Some(next);
        }
        at = doc.parent(at)?;
    }
}


/// The node before `node` in tree order.
pub(crate) fn previous_in_tree(doc: &Document, node: NodeId) -> Option<NodeId> {
    match doc.prev_sibling(node) {
        Some(mut at) => {
            while let Some(last) = doc.last_child(at) {
                at = last;
            }
            Some(at)
        }
        None => doc.parent(node),
    }
}

/// The root of `node`'s tree.
pub(crate) fn root_of(doc: &Document, node: NodeId) -> NodeId {
    let mut at = node;
    let mut steps = 0usize;
    let limit = doc.node_count();
    while let Some(parent) = doc.parent(at) {
        at = parent;
        steps += 1;
        if steps > limit {
            break;
        }
    }
    at
}

/// Whether `ancestor` is an inclusive ancestor of `node`.
pub(crate) fn is_inclusive_ancestor(doc: &Document, ancestor: NodeId, node: NodeId) -> bool {
    let mut at = Some(node);
    let mut steps = 0usize;
    let limit = doc.node_count() + 1;
    while let Some(n) = at {
        if n == ancestor {
            return true;
        }
        steps += 1;
        if steps > limit {
            return false;
        }
        at = doc.parent(n);
    }
    false
}

/// The descendant text of `node` (Node.textContent for elements and
/// fragments).
pub(crate) fn descendant_text(doc: &Document, node: NodeId) -> String {
    let mut out = String::new();
    let mut at = doc.first_child(node);
    while let Some(n) = at {
        if let Some(t) = doc.text(n) {
            out.push_str(t);
        }
        at = next_in_tree(doc, node, n);
    }
    out
}

/// UTF-16 length of a string.
pub(crate) fn utf16_len(s: &str) -> usize {
    s.chars().map(char::len_utf16).sum()
}

/// The XML `Name` production, roughly (what `createElement` accepts):
/// the 2025 DOM rules are looser than XML's, and this follows them.
pub(crate) fn is_valid_element_name(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if first.is_ascii_alphabetic() {
        // DOM 2025: an ASCII alpha followed by anything but ASCII
        // whitespace, NULL, `/` and `>`.
        return name
            .chars()
            .all(|c| !matches!(c, '\t' | '\n' | '\x0C' | '\r' | ' ' | '\0' | '/' | '>'));
    }
    if !(first == ':' || first == '_' || (first as u32) >= 0x80) {
        return false;
    }
    chars.all(|c| {
        c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | ':' | '_') || (c as u32) >= 0x80
    })
}

/// A name `createDocumentType` accepts (DOM 2025: no ASCII whitespace,
/// NULL or `>`; empty is fine).
pub(crate) fn is_valid_doctype_name(name: &str) -> bool {
    !name.chars().any(|c| matches!(c, '\t' | '\n' | '\x0C' | '\r' | ' ' | '\0' | '>'))
}

/// Valid attribute local name (DOM 2025): not empty, no ASCII whitespace,
/// NULL, `/`, `=`, `>`.
pub(crate) fn is_valid_attribute_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .chars()
            .all(|c| !matches!(c, '\t' | '\n' | '\x0C' | '\r' | ' ' | '\0' | '/' | '=' | '>'))
}

pub(crate) const HTML_NS: &str = "http://www.w3.org/1999/xhtml";
pub(crate) const SVG_NS: &str = "http://www.w3.org/2000/svg";
pub(crate) const MATHML_NS: &str = "http://www.w3.org/1998/Math/MathML";
pub(crate) const XML_NS: &str = "http://www.w3.org/XML/1998/namespace";
pub(crate) const XMLNS_NS: &str = "http://www.w3.org/2000/xmlns/";

/// DOM "validate and extract": the namespace, prefix and local name of a
/// qualified name, or the DOMException name to throw.
pub(crate) fn validate_and_extract(
    namespace: Option<String>,
    qualified: &str,
    for_element: bool,
) -> Result<(Option<String>, Option<String>, String), &'static str> {
    let namespace = namespace.filter(|n| !n.is_empty());
    let (prefix, local) = match qualified.split_once(':') {
        Some((p, l)) => (Some(p.to_string()), l.to_string()),
        None => (None, qualified.to_string()),
    };
    if let Some(p) = &prefix
        && (p.is_empty()
            || p.chars().any(|c| matches!(c, '\t' | '\n' | '\x0C' | '\r' | ' ' | '\0' | '/' | '>')))
    {
        return Err("InvalidCharacterError");
    }
    let local_ok = if for_element {
        is_valid_element_name(&local)
    } else {
        is_valid_attribute_name(&local)
    };
    if !local_ok {
        return Err("InvalidCharacterError");
    }
    if prefix.is_some() && namespace.is_none() {
        return Err("NamespaceError");
    }
    if prefix.as_deref() == Some("xml") && namespace.as_deref() != Some(XML_NS) {
        return Err("NamespaceError");
    }
    let is_xmlns = qualified == "xmlns" || prefix.as_deref() == Some("xmlns");
    if is_xmlns != (namespace.as_deref() == Some(XMLNS_NS)) {
        return Err("NamespaceError");
    }
    Ok((namespace, prefix, local))
}


/// Text as UTF-16 units.
pub(crate) fn units(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

