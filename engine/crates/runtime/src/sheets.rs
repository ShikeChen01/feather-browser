//! The CSSOM sheet model's natives (`cssom.js` is the Web IDL side):
//! `document.styleSheets`, `style.sheet`, `CSSStyleSheet` and its rules,
//! constructed sheets and `adoptedStyleSheets`.
//!
//! Nothing is made for a page that never touches these: `cssom.js` is
//! compiled the first time a page reads one of them, and the state here
//! ([`CssomState`]) is made with it. The rules come from
//! `feather_style::cssom_rules` as JSON; a sheet script changed comes
//! back as text ([`n_commit`]), which styling then uses instead of the
//! owner element's own sheet, for as long as that element's text (or
//! address) stays what it was.

use std::rc::Rc;

use feather_dom::{NodeId, NodeKind, atom};
use feather_js::{Args, Cx, JsResult, NativeSpec, Value};
use feather_style::{CssomDeclaration, CssomRule, Namespaces, RuleContext};

use crate::binding::{host, host_opt, node_of, wrap};
use crate::host::{HostState, IdMap};
use crate::util::{arg_string, nullable_string};

/// What script changed about a sheet owned by an element.
pub(crate) struct Override {
    /// The owner's text or address the change was made against: once it
    /// differs, the owner has a new sheet and the change is dropped.
    pub key: u64,
    /// The sheet's rules as script left them (`None`: unchanged).
    pub sheet: Option<Rc<feather_css::Stylesheet>>,
    pub text: Option<String>,
    /// `sheet.media` as script left it.
    pub media: Option<String>,
    pub disabled: bool,
}

/// A sheet in a document's `adoptedStyleSheets`.
pub(crate) struct Adopted {
    pub text: String,
    pub sheet: Rc<feather_css::Stylesheet>,
    pub media: Option<String>,
}

/// A rule's declaration block (`rule.style`).
pub(crate) struct Block {
    pub decls: Vec<(String, String, bool)>,
    /// The rule (held weakly: alive while the block's object is).
    pub owner: Value,
    /// Descriptors (`@font-face`, `@property`, ...): any name is kept.
    pub descriptors: bool,
}

#[derive(Default)]
pub(crate) struct CssomState {
    pub overrides: IdMap<u32, Override>,
    /// By document node.
    pub adopted: IdMap<u32, Vec<Adopted>>,
    /// Bumps with every change that can restyle.
    pub epoch: u64,
    pub blocks: Vec<Option<Block>>,
    pub block_free: Vec<u32>,
    /// `cssom.js`'s function called with a rule whose block changed.
    pub hook: Value,
}

impl CssomState {
    pub(crate) fn trace(&self, mark: &mut dyn FnMut(Value)) {
        mark(self.hook);
    }
}

fn state(h: &mut HostState) -> &mut CssomState {
    h.cssom.get_or_insert_with(Box::default)
}

/// A hash of a string, for override keys.
pub(crate) fn key_of(text: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    text.hash(&mut hasher);
    hasher.finish() | 1
}

// ----- owners -----

fn element_text(h: &HostState, n: NodeId) -> String {
    let doc = &h.doc;
    let mut text = String::new();
    let mut c = doc.first_child(n);
    while let Some(t) = c {
        if let Some(s) = doc.text(t) {
            text.push_str(s);
        }
        c = doc.next_sibling(t);
    }
    text
}

/// What kind of sheet owner `n` is: `Some(false)` a style element,
/// `Some(true)` a `<link rel=stylesheet>`.
pub(crate) fn owner_kind(h: &HostState, n: NodeId) -> Option<bool> {
    let doc = &h.doc;
    if doc.kind(n) != NodeKind::Element {
        return None;
    }
    if doc.is_html_element(n, atom::STYLE) || doc.is_element(n, feather_dom::Namespace::Svg, atom::STYLE) {
        let ty = doc.attribute(n, atom::TYPE).unwrap_or("");
        if !(ty.is_empty() || ty.eq_ignore_ascii_case("text/css")) {
            return None;
        }
        return Some(false);
    }
    if doc.is_html_element(n, atom::LINK)
        && doc.attribute(n, atom::HREF).is_some_and(|h| !h.is_empty())
        && doc.attribute(n, atom::REL).is_some_and(|rel| rel.split_ascii_whitespace().any(|t| t.eq_ignore_ascii_case("stylesheet")))
    {
        return Some(true);
    }
    None
}

/// Whether a link's sheet is an alternate one (`rel="alternate stylesheet"`).
pub(crate) fn is_alternate(h: &HostState, n: NodeId) -> bool {
    h.doc
        .attribute(n, atom::REL)
        .is_some_and(|rel| rel.split_ascii_whitespace().any(|t| t.eq_ignore_ascii_case("alternate")))
}

/// Fetches (once) and parses the sheet at `href`.
pub(crate) fn fetch_sheet(h: &mut HostState, href: &str) -> Option<Rc<feather_css::Stylesheet>> {
    if let Some(known) = h.sheet_texts.get(href) {
        return known.clone();
    }
    // A sheet that failed to load is an empty one (as browsers do for an
    // HTTP error); without a loader there is none.
    let fetched = h.loader.as_mut().map(|l| match l.fetch(href) {
        Ok(text) => Rc::new(feather_css::parse_stylesheet(text.trim_start_matches('\u{feff}'))),
        Err(_) => Rc::new(feather_css::parse_stylesheet("")),
    });
    if h.sheet_texts.len() < 256 {
        h.sheet_texts.insert(href.to_string(), fetched.clone());
    }
    fetched
}

/// The address of a link's sheet.
fn link_href(h: &HostState, n: NodeId) -> Option<String> {
    let href = h.doc.attribute(n, atom::HREF)?;
    let base = crate::util::base_url_of(h, h.node_document(n));
    base.join(href).ok().map(|u| u.href().to_string())
}

/// The owner's own sheet (not what script made of it) and the key it is
/// known by.
pub(crate) fn owner_sheet(h: &mut HostState, n: NodeId) -> Option<(u64, Rc<feather_css::Stylesheet>, Option<String>)> {
    match owner_kind(h, n)? {
        false => {
            let text = element_text(h, n);
            let key = key_of(&text);
            Some((key, Rc::new(feather_css::parse_stylesheet(&text)), None))
        }
        true => {
            let href = link_href(h, n)?;
            let sheet = fetch_sheet(h, &href)?;
            Some((key_of(&href), sheet, Some(href)))
        }
    }
}

/// The key of the owner's current sheet without parsing it.
fn owner_key(h: &mut HostState, n: NodeId) -> Option<u64> {
    match owner_kind(h, n)? {
        false => Some(key_of(&element_text(h, n))),
        true => {
            let href = link_href(h, n)?;
            fetch_sheet(h, &href)?;
            Some(key_of(&href))
        }
    }
}

/// What styling uses for the owner `n` whose own sheet has `key`: the
/// sheet script left (`Some(Some)`), nothing because script disabled it
/// (`Some(None)`), or the owner's own (`None`). Also the media script set.
pub(crate) fn override_for(h: &HostState, n: NodeId, key: u64) -> Option<(Option<Rc<feather_css::Stylesheet>>, Option<String>, bool)> {
    let o = h.cssom.as_ref()?.overrides.get(&n.get())?;
    if o.key != key {
        return None;
    }
    Some((o.sheet.clone(), o.media.clone(), o.disabled))
}

/// The sheets adopted by document `doc`, in order, enabled ones only.
pub(crate) fn adopted_for(h: &HostState, doc: NodeId) -> Vec<(Rc<feather_css::Stylesheet>, Option<String>)> {
    h.cssom
        .as_ref()
        .and_then(|c| c.adopted.get(&doc.get()))
        .map(|list| list.iter().map(|a| (a.sheet.clone(), a.media.clone())).collect())
        .unwrap_or_default()
}

/// What script did to the main document's sheets, for a host that
/// styles the page itself: see [`crate::ScriptSheets`].
pub(crate) fn script_sheets(h: &HostState) -> Option<crate::ScriptSheets> {
    let c = h.cssom.as_ref()?;
    let mut overrides = Vec::new();
    for (&id, o) in c.overrides.iter() {
        let Some(n) = NodeId::from_raw(id) else {
            continue;
        };
        if h.doc.kind(n) != NodeKind::Element || !h.doc.is_connected(n) {
            continue;
        }
        let key = match owner_kind(h, n) {
            Some(false) => key_of(&element_text(h, n)),
            Some(true) => match link_href(h, n) {
                Some(href) => key_of(&href),
                None => continue,
            },
            None => continue,
        };
        if key != o.key {
            continue;
        }
        overrides.push(crate::SheetOverride {
            owner: n,
            text: o.text.clone(),
            media: o.media.clone(),
            disabled: o.disabled,
        });
    }
    let adopted = c
        .adopted
        .get(&h.doc.root().get())
        .map(|list| list.iter().map(|a| (a.text.clone(), a.media.clone())).collect())
        .unwrap_or_default();
    Some(crate::ScriptSheets {
        epoch: c.epoch,
        overrides,
        adopted,
    })
}

/// The CSSOM epoch (0 until script touched a sheet).
pub(crate) fn epoch(h: &HostState) -> u64 {
    h.cssom.as_ref().map_or(0, |c| c.epoch)
}

// ----- JSON -----

fn json_string(s: &str, out: &mut String) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
}

fn json_opt(s: &Option<String>, out: &mut String) {
    match s {
        Some(s) => json_string(s, out),
        None => out.push_str("null"),
    }
}

fn json_strings(list: &[String], out: &mut String) {
    out.push('[');
    for (i, s) in list.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        json_string(s, out);
    }
    out.push(']');
}

fn json_decls(list: &[CssomDeclaration], out: &mut String) {
    out.push('[');
    for (i, d) in list.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push('[');
        json_string(&d.name, out);
        out.push(',');
        json_string(&d.value, out);
        out.push_str(if d.important { ",true]" } else { ",false]" });
    }
    out.push(']');
}

fn json_rules(rules: &[CssomRule], out: &mut String, depth: usize) {
    out.push('[');
    for (i, r) in rules.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        json_rule(r, out, depth);
    }
    out.push(']');
}

/// One rule as `[kind, ...]`; `cssom.js` reads these.
fn json_rule(rule: &CssomRule, out: &mut String, depth: usize) {
    if depth > 40 {
        out.push_str("[\"style\",\"*\",[],[]]");
        return;
    }
    let d = depth + 1;
    out.push('[');
    match rule {
        CssomRule::Style { selector, declarations, rules } => {
            out.push_str("\"style\",");
            json_string(selector, out);
            out.push(',');
            json_decls(declarations, out);
            out.push(',');
            json_rules(rules, out, d);
        }
        CssomRule::Import { href, layer, supports, media } => {
            out.push_str("\"import\",");
            json_string(href, out);
            out.push(',');
            json_opt(layer, out);
            out.push(',');
            json_opt(supports, out);
            out.push(',');
            json_strings(media, out);
        }
        CssomRule::Media { media, rules } => {
            out.push_str("\"media\",");
            json_strings(media, out);
            out.push(',');
            json_rules(rules, out, d);
        }
        CssomRule::Supports { condition, rules } | CssomRule::Container { condition, rules } | CssomRule::Scope { prelude: condition, rules } => {
            out.push_str(match rule {
                CssomRule::Supports { .. } => "\"supports\",",
                CssomRule::Container { .. } => "\"container\",",
                _ => "\"scope\",",
            });
            json_string(condition, out);
            out.push(',');
            json_rules(rules, out, d);
        }
        CssomRule::LayerBlock { name, rules } => {
            out.push_str("\"layer-block\",");
            json_string(name, out);
            out.push(',');
            json_rules(rules, out, d);
        }
        CssomRule::LayerStatement { names } => {
            out.push_str("\"layer-statement\",");
            json_strings(names, out);
        }
        CssomRule::StartingStyle { rules } => {
            out.push_str("\"starting-style\",");
            json_rules(rules, out, d);
        }
        CssomRule::FontFace { declarations } | CssomRule::NestedDeclarations { declarations } => {
            out.push_str(if matches!(rule, CssomRule::FontFace { .. }) { "\"font-face\"," } else { "\"nested-declarations\"," });
            json_decls(declarations, out);
        }
        CssomRule::Page { selector: name, declarations }
        | CssomRule::CounterStyle { name, declarations }
        | CssomRule::Property { name, declarations }
        | CssomRule::FontPaletteValues { name, declarations } => {
            out.push_str(match rule {
                CssomRule::Page { .. } => "\"page\",",
                CssomRule::CounterStyle { .. } => "\"counter-style\",",
                CssomRule::Property { .. } => "\"property\",",
                _ => "\"font-palette-values\",",
            });
            json_string(name, out);
            out.push(',');
            json_decls(declarations, out);
        }
        CssomRule::Keyframes { name, keyframes } => {
            out.push_str("\"keyframes\",");
            json_string(name, out);
            out.push_str(",[");
            for (i, (key, decls)) in keyframes.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push('[');
                json_string(key, out);
                out.push(',');
                json_decls(decls, out);
                out.push(']');
            }
            out.push(']');
        }
        CssomRule::Namespace { prefix, uri } => {
            out.push_str("\"namespace\",");
            json_string(prefix, out);
            out.push(',');
            json_string(uri, out);
        }
    }
    out.push(']');
}

fn rules_json(sheet: &feather_css::Stylesheet) -> String {
    let rules = feather_style::cssom_rules(sheet);
    let mut out = String::new();
    json_rules(&rules, &mut out, 0);
    out
}

/// Reads the `[[prefix, uri], ...]` namespaces `cssom.js` passes (the
/// first entry with an empty prefix is the default).
fn namespaces_arg(cx: &mut Cx<'_>, args: &Args, i: usize) -> JsResult<Namespaces> {
    let mut ns = Namespaces::default();
    let text = arg_string(cx, args, i)?;
    // A list of strings separated by NUL: prefix, uri, prefix, uri ...
    let parts: Vec<&str> = text.split('\0').collect();
    for pair in parts.chunks(2) {
        if let [p, u] = pair {
            if p.is_empty() {
                ns.default = Some((*u).to_string());
            } else {
                ns.prefixes.push(((*p).to_string(), (*u).to_string()));
            }
        }
    }
    Ok(ns)
}

// ----- natives -----

/// `owners(document)`: the elements of `document` that own a sheet, in
/// tree order.
fn n_owners(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let v = args.get(cx, 0);
    let root = node_of(cx, v);
    let list = {
        let h = host!(cx);
        let mut list = Vec::new();
        if let Some(root) = root {
            let doc = &h.doc;
            let mut at = doc.first_child(root);
            let mut steps = 0usize;
            while let Some(n) = at {
                steps += 1;
                if steps > 2_000_000 || list.len() > 10_000 {
                    break;
                }
                if owner_kind(h, n).is_some() {
                    list.push(n);
                }
                at = crate::util::next_in_tree(doc, root, n);
            }
        }
        list
    };
    let mark = cx.roots_mark();
    let mut values = Vec::with_capacity(list.len());
    for n in list {
        let w = wrap(cx, n);
        cx.root(w);
        values.push(w);
    }
    let array = cx.array_from(&values);
    cx.reset_roots(mark);
    Ok(Value::object(array))
}

/// `ownerInfo(element)`: `null` when the element has no sheet, else
/// JSON `{key, href, media, title, alternate}`.
fn n_owner_info(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let v = args.get(cx, 0);
    let Some(n) = node_of(cx, v) else {
        return Ok(Value::NULL);
    };
    let text = {
        let h = host!(cx);
        if !h.doc.is_connected(n) && !h.owners.contains_key(&n.get()) {
            return Ok(Value::NULL);
        }
        if !crate::util::is_inclusive_ancestor(&h.doc, crate::util::root_of(&h.doc, n), n) {
            return Ok(Value::NULL);
        }
        let root = crate::util::root_of(&h.doc, n);
        if h.doc.kind(root) != NodeKind::Document {
            return Ok(Value::NULL);
        }
        let Some(link) = owner_kind(h, n) else {
            return Ok(Value::NULL);
        };
        let Some(key) = owner_key(h, n) else {
            return Ok(Value::NULL);
        };
        let href = if link { link_href(h, n) } else { None };
        let media = h.doc.attribute(n, atom::MEDIA).map(str::to_string);
        let title = h.doc.attribute(n, atom::TITLE).map(str::to_string);
        let alternate = link && is_alternate(h, n);
        let mut out = String::from("{\"key\":\"");
        out.push_str(&key.to_string());
        out.push_str("\",\"href\":");
        json_opt(&href, &mut out);
        out.push_str(",\"media\":");
        json_opt(&media, &mut out);
        out.push_str(",\"title\":");
        json_opt(&title, &mut out);
        out.push_str(if alternate { ",\"alternate\":true}" } else { ",\"alternate\":false}" });
        out
    };
    Ok(cx.string(&text))
}

/// `ownerRules(element)`: JSON rules of the element's own sheet.
fn n_owner_rules(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let v = args.get(cx, 0);
    let Some(n) = node_of(cx, v) else {
        return Ok(Value::NULL);
    };
    let json = {
        let h = host!(cx);
        match owner_sheet(h, n) {
            Some((_, sheet, _)) => rules_json(&sheet),
            None => return Ok(Value::NULL),
        }
    };
    Ok(cx.string(&json))
}

/// `parse(text)`: JSON rules of a sheet's text (`replace`, `replaceSync`).
fn n_parse(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let text = arg_string(cx, &args, 0)?;
    let json = rules_json(&feather_css::parse_stylesheet(&text));
    Ok(cx.string(&json))
}

/// `parseRule(text, context, namespaces)`: one rule's JSON, or null for a
/// syntax error.
fn n_parse_rule(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let text = arg_string(cx, &args, 0)?;
    let c = args.get(cx, 1);
    let context = match cx.to_number(c)? as i32 {
        0 => RuleContext::Sheet,
        1 => RuleContext::Group,
        _ => RuleContext::Nested,
    };
    let ns = namespaces_arg(cx, &args, 2)?;
    match feather_style::cssom_parse_rule(&text, context, &ns) {
        Ok(rule) => {
            let mut out = String::new();
            json_rule(&rule, &mut out, 0);
            Ok(cx.string(&out))
        }
        Err(_) => Ok(Value::NULL),
    }
}

/// `importRules(href)`: the JSON rules of the sheet at the (absolute)
/// address, or null when it cannot be had.
fn n_import_rules(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let href = arg_string(cx, &args, 0)?;
    let json = {
        let h = host!(cx);
        match fetch_sheet(h, &href) {
            Some(sheet) => rules_json(&sheet),
            None => return Ok(Value::NULL),
        }
    };
    Ok(cx.string(&json))
}

/// `resolve(url, base)`: `url` against `base` (or the document's base).
fn n_resolve(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let url = arg_string(cx, &args, 0)?;
    let base = nullable_string(cx, args.get(cx, 1), true)?;
    let out = {
        let h = host!(cx);
        let base = match base.as_deref().and_then(|b| feather_url::Url::parse(b, None).ok()) {
            Some(b) => b,
            None => crate::util::base_url(h),
        };
        base.join(&url).ok().map(|u| u.href().to_string())
    };
    Ok(crate::util::string_or_null(cx, out.as_deref()))
}

fn n_selector(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let text = arg_string(cx, &args, 0)?;
    let ns = namespaces_arg(cx, &args, 1)?;
    let out = feather_style::cssom_selector(&text, &ns);
    Ok(crate::util::string_or_null(cx, out.as_deref()))
}

fn n_media(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let text = arg_string(cx, &args, 0)?;
    let mut out = String::new();
    json_strings(&feather_style::cssom_media(&text), &mut out);
    Ok(cx.string(&out))
}

fn n_keyframe_key(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let text = arg_string(cx, &args, 0)?;
    let out = feather_style::cssom_keyframe_selector(&text);
    Ok(crate::util::string_or_null(cx, out.as_deref()))
}

fn n_declarations(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let text = arg_string(cx, &args, 0)?;
    let descriptors = { let v = args.get(cx, 1); cx.to_boolean(v) };
    let mut out = String::new();
    json_decls(&feather_style::cssom_declarations(&text, descriptors), &mut out);
    Ok(cx.string(&out))
}

/// `commit(element, text | null, disabled, media | null)`: what styling
/// uses for the element's sheet from now on (text null: its own rules).
fn n_commit(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let v = args.get(cx, 0);
    let Some(n) = node_of(cx, v) else {
        return Ok(Value::UNDEFINED);
    };
    let text = nullable_string(cx, args.get(cx, 1), true)?;
    let disabled = { let v = args.get(cx, 2); cx.to_boolean(v) };
    let media = nullable_string(cx, args.get(cx, 3), true)?;
    let h = host!(cx);
    let Some(key) = owner_key(h, n) else {
        return Ok(Value::UNDEFINED);
    };
    let sheet = text.as_deref().map(|t| Rc::new(feather_css::parse_stylesheet(t)));
    let s = state(h);
    s.overrides.insert(
        n.get(),
        Override {
            key,
            sheet,
            text,
            media,
            disabled,
        },
    );
    s.epoch += 1;
    Ok(Value::UNDEFINED)
}

/// `adopt(document, [[text, media, disabled], ...])` as JSON.
fn n_adopt(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let v = args.get(cx, 0);
    let Some(d) = node_of(cx, v) else {
        return Ok(Value::UNDEFINED);
    };
    // Flat: text, media ("" none), text, media ... separated by NUL.
    let flat = arg_string(cx, &args, 1)?;
    let mut list = Vec::new();
    if !flat.is_empty() {
        let parts: Vec<&str> = flat.split('\0').collect();
        for pair in parts.chunks(2) {
            if let [text, media] = pair {
                list.push(Adopted {
                    text: (*text).to_string(),
                    sheet: Rc::new(feather_css::parse_stylesheet(text)),
                    media: (!media.is_empty()).then(|| (*media).to_string()),
                });
            }
        }
    }
    let h = host!(cx);
    let s = state(h);
    if list.is_empty() {
        s.adopted.remove(&d.get());
    } else {
        s.adopted.insert(d.get(), list);
    }
    s.epoch += 1;
    Ok(Value::UNDEFINED)
}

/// `block(declarations JSON, rule, descriptors)`: a new `CSSStyleDeclaration`
/// over a rule's declarations.
fn n_block(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let json = arg_string(cx, &args, 0)?;
    let owner = args.get(cx, 1);
    let descriptors = { let v = args.get(cx, 2); cx.to_boolean(v) };
    let decls = parse_decls_json(&json);
    let slot = {
        let h = host!(cx);
        let s = state(h);
        let block = Block { decls, owner, descriptors };
        match s.block_free.pop() {
            Some(slot) => {
                s.blocks[slot as usize] = Some(block);
                slot
            }
            None => {
                s.blocks.push(Some(block));
                (s.blocks.len() - 1) as u32
            }
        }
    };
    crate::collections::block_style(cx, slot)
}

/// `blockDecls(style)`: the block's declarations as JSON.
fn n_block_decls(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let v = args.get(cx, 0);
    let Some(slot) = crate::collections::block_slot(cx, v) else {
        return Ok(Value::NULL);
    };
    let out = {
        let h = host!(cx);
        let list = block_decls(h, slot);
        let decls: Vec<CssomDeclaration> = list
            .into_iter()
            .map(|(name, value, important)| CssomDeclaration { name, value, important })
            .collect();
        let mut out = String::new();
        json_decls(&decls, &mut out);
        out
    };
    Ok(cx.string(&out))
}

/// `setBlockDecls(style, JSON)`: replaces the declarations without
/// telling the rule.
fn n_set_block_decls(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let v = args.get(cx, 0);
    let json = arg_string(cx, &args, 1)?;
    let Some(slot) = crate::collections::block_slot(cx, v) else {
        return Ok(Value::UNDEFINED);
    };
    let decls = parse_decls_json(&json);
    let h = host!(cx);
    if let Some(Some(b)) = state(h).blocks.get_mut(slot as usize) {
        b.decls = decls;
    }
    Ok(Value::UNDEFINED)
}

fn n_hook(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let f = args.get(cx, 0);
    let h = host!(cx);
    state(h).hook = f;
    Ok(Value::UNDEFINED)
}

/// `docOf(node)`: the node's document.
fn n_doc_of(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let v = args.get(cx, 0);
    let Some(n) = node_of(cx, v) else {
        return Ok(Value::NULL);
    };
    let d = host!(cx).node_document(n);
    Ok(wrap(cx, d))
}

/// The declarations of block `slot`.
pub(crate) fn block_decls(h: &HostState, slot: u32) -> Vec<(String, String, bool)> {
    h.cssom
        .as_ref()
        .and_then(|c| c.blocks.get(slot as usize))
        .and_then(Option::as_ref)
        .map(|b| b.decls.clone())
        .unwrap_or_default()
}

/// Whether block `slot` holds descriptors (any name is kept).
pub(crate) fn block_is_descriptors(h: &HostState, slot: u32) -> bool {
    h.cssom
        .as_ref()
        .and_then(|c| c.blocks.get(slot as usize))
        .and_then(Option::as_ref)
        .is_some_and(|b| b.descriptors)
}

pub(crate) fn block_owner(h: &HostState, slot: u32) -> Value {
    h.cssom
        .as_ref()
        .and_then(|c| c.blocks.get(slot as usize))
        .and_then(Option::as_ref)
        .map_or(Value::NULL, |b| b.owner)
}

/// Stores block `slot`'s declarations and tells its rule.
pub(crate) fn write_block(cx: &mut Cx<'_>, slot: u32, list: Vec<(String, String, bool)>) -> JsResult<()> {
    let (hook, owner) = {
        let Some(h) = host_opt(cx) else {
            return Ok(());
        };
        let s = state(h);
        let Some(Some(b)) = s.blocks.get_mut(slot as usize) else {
            return Ok(());
        };
        b.decls = list;
        (s.hook, b.owner)
    };
    if cx.is_callable(hook) && owner.is_object() {
        cx.call(hook, Value::UNDEFINED, &[owner])?;
    }
    Ok(())
}

/// Reads the `[[name, value, important], ...]` JSON `json_decls` writes
/// (and `cssom.js` sends back).
fn parse_decls_json(json: &str) -> Vec<(String, String, bool)> {
    let mut out = Vec::new();
    let b = json.as_bytes();
    let mut i = 0;
    let mut strings: Vec<String> = Vec::new();
    while i < b.len() {
        match b[i] {
            b'"' => {
                let (s, next) = read_json_string(json, i + 1);
                strings.push(s);
                i = next;
                continue;
            }
            b't' if json[i..].starts_with("true") => {
                if strings.len() == 2 {
                    let value = strings.pop().unwrap_or_default();
                    let name = strings.pop().unwrap_or_default();
                    out.push((name, value, true));
                }
                strings.clear();
                i += 4;
                continue;
            }
            b'f' if json[i..].starts_with("false") => {
                if strings.len() == 2 {
                    let value = strings.pop().unwrap_or_default();
                    let name = strings.pop().unwrap_or_default();
                    out.push((name, value, false));
                }
                strings.clear();
                i += 5;
                continue;
            }
            _ => {}
        }
        i += 1;
    }
    out
}

/// A JSON string starting after its quote at byte `i`: the text and the
/// byte after its closing quote.
fn read_json_string(json: &str, mut i: usize) -> (String, usize) {
    let b = json.as_bytes();
    let mut out = String::new();
    let mut start = i;
    while i < b.len() {
        match b[i] {
            b'"' => {
                out.push_str(&json[start..i]);
                return (out, i + 1);
            }
            b'\\' => {
                out.push_str(&json[start..i]);
                let e = b.get(i + 1).copied().unwrap_or(b'\\');
                i += 2;
                match e {
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    b'b' => out.push('\u{8}'),
                    b'f' => out.push('\u{c}'),
                    b'u' => {
                        let hex = json.get(i..i + 4).unwrap_or("0000");
                        let mut code = u32::from_str_radix(hex, 16).unwrap_or(0xFFFD);
                        i += 4;
                        if (0xD800..0xDC00).contains(&code) && json.get(i..i + 2) == Some("\\u") {
                            let low = json.get(i + 2..i + 6).and_then(|h| u32::from_str_radix(h, 16).ok()).unwrap_or(0);
                            if (0xDC00..0xE000).contains(&low) {
                                code = 0x10000 + ((code - 0xD800) << 10) + (low - 0xDC00);
                                i += 6;
                            }
                        }
                        out.push(char::from_u32(code).unwrap_or('\u{FFFD}'));
                    }
                    other => out.push(other as char),
                }
                start = i;
            }
            _ => i += 1,
        }
    }
    out.push_str(json.get(start..).unwrap_or(""));
    (out, b.len())
}

/// The script half, compiled when first needed: returns its setup function.
fn n_load(cx: &mut Cx<'_>, _this: Value, _args: Args) -> JsResult<Value> {
    let realm = cx.current_realm();
    cx.eval_script_nested(CSSOM_JS, realm)
}

const CSSOM_JS: &str = include_str!("cssom.js");

static NATIVES: &[NativeSpec] = &[
    NativeSpec::function("load", 0, n_load),
    NativeSpec::function("owners", 1, n_owners),
    NativeSpec::function("ownerInfo", 1, n_owner_info),
    NativeSpec::function("ownerRules", 1, n_owner_rules),
    NativeSpec::function("parse", 1, n_parse),
    NativeSpec::function("parseRule", 3, n_parse_rule),
    NativeSpec::function("importRules", 1, n_import_rules),
    NativeSpec::function("resolve", 2, n_resolve),
    NativeSpec::function("selector", 2, n_selector),
    NativeSpec::function("media", 1, n_media),
    NativeSpec::function("keyframeKey", 1, n_keyframe_key),
    NativeSpec::function("declarations", 2, n_declarations),
    NativeSpec::function("commit", 4, n_commit),
    NativeSpec::function("adopt", 2, n_adopt),
    NativeSpec::function("block", 3, n_block),
    NativeSpec::function("blockDecls", 1, n_block_decls),
    NativeSpec::function("setBlockDecls", 2, n_set_block_decls),
    NativeSpec::function("hook", 1, n_hook),
    NativeSpec::function("docOf", 1, n_doc_of),
];

/// Puts the natives on the global as `__featherCss` for the prelude,
/// which takes them off again.
pub(crate) fn install(cx: &mut Cx<'_>) {
    let global = cx.global_object();
    let o = cx.new_object();
    cx.define_functions(o, NATIVES);
    cx.define_value(global, "__featherCss", Value::object(o), feather_js::ATTR_HIDDEN);
}
