//! Behaviour the html5lib suites do not pin down: the public API, and the
//! corners of `selectedcontent` mirroring beyond the four suite cases.

use feather_dom::{Document, Namespace, NodeId, QuirksMode, ShadowRootMode, SlotAssignmentMode};
use feather_html::{FragmentContext, ParseOptions, ScriptHook};

fn body_html(input: &str) -> String {
    let doc = feather_html::parse_document(input);
    let html = doc.last_child(doc.root()).expect("html element");
    let body = doc.last_child(html).expect("body element");
    doc.inner_html(body)
}

fn find(doc: &Document, from: NodeId, name: &str) -> Option<NodeId> {
    let name = doc.lookup_atom(name)?;
    let mut work = vec![from];
    while let Some(node) = work.pop() {
        if doc.is_html_element(node, name) {
            return Some(node);
        }
        let mut children: Vec<NodeId> = doc.children(node).collect();
        children.reverse();
        work.extend(children);
    }
    None
}

#[test]
fn document_api() {
    let doc = feather_html::parse_document("<!DOCTYPE html><title>T</title><p class=a>x");
    assert_eq!(doc.quirks_mode(), QuirksMode::NoQuirks);
    assert_eq!(
        doc.outer_html(doc.root()),
        "<!DOCTYPE html><html><head><title>T</title></head><body><p class=\"a\">x</p></body></html>"
    );
    assert_eq!(
        feather_html::parse_document("<p>x").quirks_mode(),
        QuirksMode::Quirks
    );
    let limited = "<!DOCTYPE html PUBLIC \"-//W3C//DTD XHTML 1.0 Transitional//EN\" \"x\">";
    assert_eq!(
        feather_html::parse_document(limited).quirks_mode(),
        QuirksMode::LimitedQuirks
    );

    let options = ParseOptions {
        collect_errors: true,
        ..ParseOptions::default()
    };
    let out = feather_html::parse_document_with("<p>\n</b>&amp", &options);
    let codes: Vec<&str> = out.errors.iter().map(|e| e.code.as_str()).collect();
    assert_eq!(
        codes,
        [
            "missing-doctype",
            "unexpected-end-tag",
            "missing-semicolon-after-character-reference"
        ]
    );
    let mut lines = feather_html::LineIndex::new("<p>\n</b>&amp");
    // A tree-construction error is placed just past the token it is about.
    let position = lines.position(out.errors[1].offset);
    assert_eq!((position.line, position.col), (2, 5));

    // An iframe srcdoc document without a DOCTYPE is not in quirks mode.
    let srcdoc = ParseOptions {
        iframe_srcdoc: true,
        collect_errors: true,
        ..ParseOptions::default()
    };
    let out = feather_html::parse_document_with("<p>x", &srcdoc);
    assert_eq!(out.document.quirks_mode(), QuirksMode::NoQuirks);
    assert!(out.errors.is_empty());

    // The scripting flag only changes how noscript is read.
    let scripting = ParseOptions {
        scripting: true,
        ..ParseOptions::default()
    };
    let out = feather_html::parse_document_with("<body><noscript><b>x</noscript>", &scripting);
    let doc = out.document;
    let noscript = find(&doc, doc.root(), "noscript").unwrap();
    assert_eq!(doc.text(doc.first_child(noscript).unwrap()), Some("<b>x"));
    assert_eq!(
        body_html("<body><noscript><b>x</noscript>"),
        "<noscript><b>x</b></noscript>"
    );
}

#[test]
fn fragment_api() {
    let parsed = feather_html::parse_fragment("<td>1<td>2", &FragmentContext::html("tr"));
    let doc = &parsed.document;
    assert_eq!(doc.inner_html(parsed.fragment), "<td>1</td><td>2</td>");
    assert_eq!(doc.first_child(doc.root()), None);
    assert_eq!(doc.parent(parsed.context), None);
    assert_eq!(doc.first_child(parsed.context), None);

    // The context decides the tokenizer state...
    let parsed = feather_html::parse_fragment("<b>&amp;</b>", &FragmentContext::html("title"));
    let text = parsed.document.first_child(parsed.fragment).unwrap();
    assert_eq!(parsed.document.text(text), Some("<b>&</b>"));
    // ...and the namespace of what is parsed.
    let parsed = feather_html::parse_fragment(
        "<circle/><foreignObject><p>x",
        &FragmentContext::new(Namespace::Svg, "g"),
    );
    assert_eq!(
        parsed.document.to_test_format(parsed.fragment),
        "| <svg circle>\n| <svg foreignObject>\n|   <p>\n|     \"x\""
    );
    // An annotation-xml context is an HTML integration point only with the
    // right encoding attribute.
    let plain = FragmentContext::new(Namespace::MathMl, "annotation-xml");
    let parsed = feather_html::parse_fragment("<x>", &plain);
    assert_eq!(
        parsed.document.to_test_format(parsed.fragment),
        "| <math x>"
    );
    let attributes = [("encoding", "text/HTML")];
    let html = FragmentContext {
        attributes: &attributes,
        ..plain
    };
    let parsed = feather_html::parse_fragment("<x>", &html);
    assert_eq!(parsed.document.to_test_format(parsed.fragment), "| <x>");

    // Into an existing document, for an element of that document: the form
    // owner is found among the context's ancestors, so a nested form start
    // tag is dropped.
    let mut doc = feather_html::parse_document("<!DOCTYPE html><form><div id=d></div></form>");
    let div = find(&doc, doc.root(), "div").unwrap();
    let before = doc.outer_html(doc.root());
    let (fragment, errors) = feather_html::parse_fragment_into(
        &mut doc,
        div,
        "<form><input></form>x",
        &ParseOptions::default(),
    );
    assert!(errors.is_empty());
    assert_eq!(doc.inner_html(fragment), "<input>x");
    assert_eq!(doc.outer_html(doc.root()), before);
    doc.reparent_children(fragment, div);
    assert_eq!(doc.inner_html(div), "<input>x");
    // A node that is not an element stands for a body element.
    let root = doc.root();
    let (fragment, _) =
        feather_html::parse_fragment_into(&mut doc, root, "<td>x", &ParseOptions::default());
    assert_eq!(doc.inner_html(fragment), "x");
}

#[test]
fn selectedcontent_mirrors_the_selected_option() {
    let mirror = "<select><button><selectedcontent></selectedcontent></button>";
    // The first option is selected when none says so.
    assert_eq!(
        body_html(&format!("{mirror}<option>one<option>two")),
        "<select><button><selectedcontent>one</selectedcontent></button>\
         <option>one</option><option>two</option></select>"
    );
    // The last option with the attribute wins; markup is copied deeply.
    assert_eq!(
        body_html(&format!(
            "{mirror}<option selected>one<option selected><b title=t>two</b><!--c--><option>three"
        )),
        "<select><button><selectedcontent><b title=\"t\">two</b><!--c--></selectedcontent></button>\
         <option selected=\"\">one</option>\
         <option selected=\"\"><b title=\"t\">two</b><!--c--></option>\
         <option>three</option></select>"
    );
    // Disabled options, and options of a disabled group, are passed over.
    assert_eq!(
        body_html(&format!(
            "{mirror}<option disabled>a<optgroup disabled><option>b</optgroup><optgroup><option>c"
        )),
        "<select><button><selectedcontent>c</selectedcontent></button>\
         <option disabled=\"\">a</option>\
         <optgroup disabled=\"\"><option>b</option></optgroup>\
         <optgroup><option>c</option></optgroup></select>"
    );
    // A list box (size other than 1) selects nothing by default.
    assert_eq!(
        body_html("<select size=4><selectedcontent></selectedcontent><option>a"),
        "<select size=\"4\"><selectedcontent></selectedcontent><option>a</option></select>"
    );
    for size in ["1", " +01x", "-1", "none", ""] {
        assert_eq!(
            body_html(&format!(
                "<select size='{size}'><selectedcontent></selectedcontent><option>a"
            )),
            format!(
                "<select size=\"{size}\"><selectedcontent>a</selectedcontent><option>a</option></select>"
            ),
            "size={size:?}"
        );
    }
    // Nor is a multiple select mirrored.
    assert_eq!(
        body_html("<select multiple><selectedcontent></selectedcontent><option selected>a"),
        "<select multiple=\"\"><selectedcontent></selectedcontent>\
         <option selected=\"\">a</option></select>"
    );
    // A mirror that arrives after the options is filled at once (what the
    // parser then finds inside it comes after the copy), and one inside an
    // option or another mirror is left alone.
    assert_eq!(
        body_html(
            "<select><option>a<selectedcontent>x</selectedcontent></option><option selected>b</option>\
             <div><selectedcontent>old<selectedcontent>"
        ),
        "<select><option>a<selectedcontent>x</selectedcontent></option>\
         <option selected=\"\">b</option>\
         <div><selectedcontent>bold<selectedcontent></selectedcontent></selectedcontent></div></select>"
    );
    // Scripts and embedded content are left out of the copy.
    assert_eq!(
        body_html(&format!(
            "{mirror}<option>a<script>s</script><span>b<iframe></iframe>\
             <svg><script>t</script><g/></svg></span><object></object>"
        )),
        "<select><button><selectedcontent>a<span>b<svg><g></g></svg></span></selectedcontent></button>\
         <option>a<script>s</script><span>b<iframe></iframe><svg><script>t</script><g></g></svg></span>\
         <object></object></option></select>"
    );
    // Only the first sixteen mirrors of a select are kept up to date.
    assert_eq!(
        body_html(&format!(
            "<select>{}<option>x",
            "<selectedcontent></selectedcontent>".repeat(17)
        )),
        format!(
            "<select>{}<selectedcontent></selectedcontent><option>x</option></select>",
            "<selectedcontent>x</selectedcontent>".repeat(16)
        )
    );
    // An option inside the mirror of its own select is removed with the
    // mirror's old contents the moment it becomes the selected one, as the
    // standard's steps have it.
    assert_eq!(
        body_html(
            "<select><selectedcontent><option>a</option><option>b</option></selectedcontent>"
        ),
        "<select><selectedcontent></selectedcontent></select>"
    );
    // Without a mirror nothing is copied anywhere.
    assert_eq!(
        body_html("<select><option selected>a<option>b</select><selectedcontent>x"),
        "<select><option selected=\"\">a</option><option>b</option></select>\
         <selectedcontent>x</selectedcontent>"
    );
}

#[test]
fn selectedcontent_in_templates_and_fragments() {
    // Inside a template nothing is connected, so insertion does nothing;
    // the selected option is still copied when its end is reached.
    let input = "<select><selectedcontent></selectedcontent><option>a<option selected>b";
    let expected = "<select><selectedcontent>b</selectedcontent><option>a</option>\
                    <option selected=\"\">b</option></select>";
    let doc = feather_html::parse_document(&format!("<template>{input}</select></template>"));
    let template = find(&doc, doc.root(), "template").unwrap();
    let contents = doc.template_contents(template).unwrap();
    assert_eq!(doc.inner_html(contents), expected);
    let parsed = feather_html::parse_fragment(input, &FragmentContext::html("div"));
    assert_eq!(parsed.document.inner_html(parsed.fragment), expected);
}

#[test]
fn selectedcontent_stress_stays_bounded() {
    // Every selected option replaces the copies of the one before: the
    // replaced copies are freed, so the document does not grow with the
    // number of replacements.
    let mut input = String::from("<select><selectedcontent></selectedcontent>");
    for i in 0..5_000 {
        input.push_str(&format!("<option selected><b>{i}</b><i>x</i>"));
    }
    let doc = feather_html::parse_document(&input);
    let mirror = find(&doc, doc.root(), "selectedcontent").unwrap();
    assert_eq!(doc.inner_html(mirror), "<b>4999</b><i>x</i>");
    // Five nodes per option, the copies of one option, and the shell.
    assert!(
        doc.node_count() < 5_000 * 5 + 50,
        "{} nodes",
        doc.node_count()
    );

    // Open elements inside a mirror that is being replaced stay usable.
    for input in [
        "<select><selectedcontent><span><option selected>a<option selected>b</span>c",
        "<select><selectedcontent></selectedcontent><div><selectedcontent><table>\
         <option selected>a<td><option selected>b<select><option>c",
        "<select><selectedcontent><b><option selected>a<p>x</b>y<option selected>z",
    ] {
        let doc = feather_html::parse_document(input);
        std::hint::black_box(doc.outer_html(doc.root()));
        let parsed = feather_html::parse_fragment(input, &FragmentContext::html("select"));
        std::hint::black_box(parsed.document.inner_html(parsed.fragment));
    }
}

/// The sizes the README states.
#[cfg(target_pointer_width = "64")]
#[test]
fn sizes() {
    assert_eq!(size_of::<feather_html::Token<'_>>(), 24);
    assert_eq!(size_of::<feather_html::ParseError>(), 16);
    assert_eq!(size_of::<feather_dom::Node>(), 32);
    assert_eq!(size_of::<Option<NodeId>>(), 4);
}

#[test]
fn declarative_shadow_dom_open_closed_and_attributes() {
    let doc = feather_html::parse_document(
        "<!DOCTYPE html>\
         <div id=a><template shadowrootmode=open><p>open</p></template></div>\
         <my-card id=b>\
           <template SHADOWROOTMODE=\"ClOsEd\" shadowrootdelegatesfocus shadowrootclonable shadowrootserializable shadowrootslotassignment=\"MANUAL\">\
             <span>closed</span>\
           </template>\
         </my-card>\
         <div id=c><template shadowrootmode=\"OPEN\" shadowrootslotassignment=\"named\"><slot></slot></template></div>\
         <div id=d><template shadowrootmode=\"invalid\"><p>plain</p></template></div>\
         <div id=e><template shadowrootmode=\"\"><p>empty</p></template></div>\
         <div id=f><template shadowrootmode=\" open \"><p>spaces</p></template></div>",
    );

    let a = doc.element_by_id("a").unwrap();
    let sr_a = doc.shadow_root(a).unwrap();
    assert_eq!(doc.open_shadow_root(a), Some(sr_a));
    assert_eq!(doc.shadow_host(sr_a), Some(a));
    let data_a = doc.shadow_root_data(sr_a).unwrap();
    assert_eq!(data_a.mode, ShadowRootMode::Open);
    assert!(!data_a.delegates_focus);
    assert!(!data_a.clonable);
    assert!(!data_a.serializable);
    assert_eq!(data_a.slot_assignment, SlotAssignmentMode::Named);
    assert_eq!(doc.inner_html(sr_a), "<p>open</p>");
    // Declarative <template> is NOT left in the host's light tree.
    assert_eq!(doc.first_child(a), None);
    assert!(doc.is_connected(sr_a));
    assert!(doc.is_connected(doc.first_child(sr_a).unwrap()));

    let b = doc.element_by_id("b").unwrap();
    let sr_b = doc.shadow_root(b).unwrap();
    assert_eq!(doc.open_shadow_root(b), None);
    let data_b = doc.shadow_root_data(sr_b).unwrap();
    assert_eq!(data_b.mode, ShadowRootMode::Closed);
    assert!(data_b.delegates_focus);
    assert!(data_b.clonable);
    assert!(data_b.serializable);
    assert_eq!(data_b.slot_assignment, SlotAssignmentMode::Manual);
    assert_eq!(doc.inner_html(sr_b).trim(), "<span>closed</span>");
    // Only surrounding whitespace text nodes remain in `b`'s light tree, no <template>.
    assert!(doc.children(b).all(|c| !doc.is_html_element(c, feather_dom::atom::TEMPLATE)));

    let c = doc.element_by_id("c").unwrap();
    let sr_c = doc.shadow_root(c).unwrap();
    assert_eq!(
        doc.shadow_root_data(sr_c).unwrap().slot_assignment,
        SlotAssignmentMode::Named
    );
    assert_eq!(doc.inner_html(sr_c), "<slot></slot>");

    // Non-matching shadowrootmode values stay ordinary <template> elements.
    for id in ["d", "e", "f"] {
        let el = doc.element_by_id(id).unwrap();
        assert_eq!(doc.shadow_root(el), None, "{id} should not get a shadow root");
        let tpl = doc.first_child(el).unwrap();
        assert!(doc.is_html_element(tpl, feather_dom::atom::TEMPLATE));
        assert!(doc.template_contents(tpl).is_some());
    }
}

#[test]
fn declarative_shadow_dom_light_dom_slotting() {
    let doc = feather_html::parse_document(
        "<!DOCTYPE html>\
         <div id=host>\
           <span id=before slot=head>title</span>\
           <template shadowrootmode=open>\
             <header><slot name=head></slot></header>\
             <main><slot>fallback</slot></main>\
           </template>\
           <p id=after>body</p>\
         </div>",
    );
    let host = doc.element_by_id("host").unwrap();
    let before = doc.element_by_id("before").unwrap();
    let after = doc.element_by_id("after").unwrap();
    let sr = doc.shadow_root(host).unwrap();

    // Light tree keeps `before` and `after`, never the declarative `<template>`.
    let light_elements: Vec<NodeId> = doc
        .children(host)
        .filter(|&n| doc.kind(n) == feather_dom::NodeKind::Element)
        .collect();
    assert_eq!(light_elements, vec![before, after]);

    // Shadow tree slots receive the light-DOM children cleanly.
    let header = doc.first_child(sr).unwrap();
    let head_slot = doc.first_child(header).unwrap();
    let main = doc.next_sibling(header).unwrap();
    let default_slot = doc.first_child(main).unwrap();
    assert_eq!(doc.assigned_elements(head_slot, false), vec![before]);
    assert_eq!(doc.assigned_elements(default_slot, false), vec![after]);
    assert_eq!(doc.flat_tree_children(host), vec![header, main]);
    assert_eq!(doc.flat_tree_children(head_slot), vec![before]);
    assert_eq!(doc.flat_tree_children(default_slot), vec![after]);
}

#[test]
fn declarative_shadow_dom_nested_and_inert_templates() {
    let doc = feather_html::parse_document(
        "<!DOCTYPE html>\
         <div id=outer>\
           <template shadowrootmode=open>\
             <section id=inner>\
               <template shadowrootmode=closed>\
                 <em id=deep>nested</em>\
               </template>\
               <span id=inner-light>slotted</span>\
             </section>\
             <template shadowrootmode=open><p>direct-child-stays-template</p></template>\
           </template>\
         </div>\
         <template id=inert>\
           <div id=in-inert><template shadowrootmode=open><b>inside-inert</b></template></div>\
         </template>",
    );

    let outer = doc.element_by_id("outer").unwrap();
    let outer_sr = doc.shadow_root(outer).unwrap();
    // IDs inside shadow trees are scoped to their shadow roots.
    assert_eq!(doc.element_by_id("inner"), None);
    assert_eq!(doc.element_by_id("deep"), None);
    let inner = doc.shadow_root_element_by_id(outer_sr, "inner").unwrap();
    let inner_sr = doc.shadow_root(inner).unwrap();
    assert_eq!(doc.open_shadow_root(inner), None);
    let deep = doc.shadow_root_element_by_id(inner_sr, "deep").unwrap();
    assert_eq!(doc.inner_html(deep), "nested");
    assert!(doc.is_connected(deep));
    assert_eq!(doc.composed_root(deep), doc.root());

    // Direct `<template shadowrootmode=open>` inside a ShadowRoot has a
    // DocumentFragment parent (not an element), so it stays a normal `<template>`.
    let direct_tpl = doc
        .children(outer_sr)
        .find(|&n| doc.is_html_element(n, feather_dom::atom::TEMPLATE))
        .expect("direct shadowrootmode template inside ShadowRoot stays a <template>");
    let direct_contents = doc.template_contents(direct_tpl).unwrap();
    assert_eq!(doc.inner_html(direct_contents), "<p>direct-child-stays-template</p>");

    // Inside an inert `<template>`, an element host STILL attaches its shadow root
    // per WHATWG HTML (disconnected until the template contents are inserted).
    let inert = doc.element_by_id("inert").unwrap();
    let inert_contents = doc.template_contents(inert).unwrap();
    let in_inert = doc
        .children(inert_contents)
        .find(|&n| doc.is_html_element(n, feather_dom::atom::DIV))
        .unwrap();
    let inert_sr = doc.shadow_root(in_inert).unwrap();
    assert_eq!(doc.inner_html(inert_sr), "<b>inside-inert</b>");
    assert!(!doc.is_connected(inert_sr));
}

#[test]
fn declarative_shadow_dom_invalid_hosts_and_duplicates() {
    let doc = feather_html::parse_document(
        "<!DOCTYPE html>\
         <head><template shadowrootmode=open><meta name=x></template></head>\
         <body>\
           <button id=btn><template shadowrootmode=open><span>no</span></template></button>\
           <a id=lnk><template shadowrootmode=open><span>no</span></template></a>\
           <table id=tbl><template shadowrootmode=open><tr><td>no</td></tr></template></table>\
           <svg id=svg><foreignObject id=fo><template shadowrootmode=open><p>no</p></template></foreignObject></svg>\
           <div id=dup>\
             <template shadowrootmode=open><p>first</p></template>\
             <template shadowrootmode=open><p>second</p></template>\
           </div>\
           <div id=void-host><input><template shadowrootmode=open><p>on-div-not-input</p></template></div>\
         </body>",
    );

    // <head> cannot host a shadow root.
    let head = find(&doc, doc.root(), "head").unwrap();
    assert_eq!(doc.shadow_root(head), None);
    assert!(doc.children(head).any(|c| doc.is_html_element(c, feather_dom::atom::TEMPLATE)));

    // Invalid HTML / SVG hosts keep <template> as an ordinary element.
    for id in ["btn", "lnk", "tbl", "fo"] {
        let el = doc.element_by_id(id).unwrap();
        assert_eq!(doc.shadow_root(el), None, "{id} must not host a shadow root");
        assert!(
            doc.children(el)
                .any(|c| doc.is_html_element(c, feather_dom::atom::TEMPLATE)),
            "{id} should retain its <template>"
        );
    }

    // Duplicate declarative shadow root: first wins, second remains a normal <template>.
    let dup = doc.element_by_id("dup").unwrap();
    let dup_sr = doc.shadow_root(dup).unwrap();
    assert_eq!(doc.inner_html(dup_sr), "<p>first</p>");
    let second_tpl = doc
        .children(dup)
        .find(|&c| doc.is_html_element(c, feather_dom::atom::TEMPLATE))
        .expect("second template stays in light DOM");
    let second_contents = doc.template_contents(second_tpl).unwrap();
    assert_eq!(doc.inner_html(second_contents), "<p>second</p>");

    // `<input>` is a void element so the following `<template>` is a child of `div#void-host`.
    let void_host = doc.element_by_id("void-host").unwrap();
    let input = doc.first_child(void_host).unwrap();
    assert!(doc.is_html_element(input, feather_dom::atom::INPUT));
    assert_eq!(doc.shadow_root(input), None);
    let void_sr = doc.shadow_root(void_host).unwrap();
    assert_eq!(doc.inner_html(void_sr), "<p>on-div-not-input</p>");

    // `<body>` IS a valid shadow host per WHATWG DOM.
    let body_doc = feather_html::parse_document(
        "<!DOCTYPE html><body><template shadowrootmode=open><p>body-shadow</p></template></body>",
    );
    let body = find(&body_doc, body_doc.root(), "body").unwrap();
    let body_sr = body_doc.shadow_root(body).unwrap();
    assert_eq!(body_doc.inner_html(body_sr), "<p>body-shadow</p>");
    assert_eq!(body_doc.first_child(body), None);
}

#[test]
fn declarative_shadow_dom_scope_foster_unclosed_and_select() {
    // Scope & formatting isolation: `</div>` inside shadow root cannot close outer host
    // (so `<b>` stays open inside the shadow root and foster-parented `text` lands inside `<b>`),
    // while `</template>` clears active formatting elements so `<b>` never leaks to light DOM.
    let doc = feather_html::parse_document(
        "<!DOCTYPE html>\
         <div id=host>\
           <template shadowrootmode=open><b></div><table>text<tr><td>c</td></tr></table></template>\
           <span id=light>after</span>\
         </div>",
    );
    let host = doc.element_by_id("host").unwrap();
    let sr = doc.shadow_root(host).unwrap();
    assert_eq!(
        doc.inner_html(sr),
        "<b>text<table><tbody><tr><td>c</td></tr></tbody></table></b>"
    );
    // `span#light` is still a direct child of `host` and NOT wrapped in `<b>`.
    let light = doc.element_by_id("light").unwrap();
    assert_eq!(doc.parent(light), Some(host));
    assert_eq!(doc.inner_html(host), "<span id=\"light\">after</span>");

    // Unclosed declarative `<template>` at EOF attaches cleanly and leaves no leaked scaffolding node.
    let unclosed = feather_html::parse_document(
        "<!DOCTYPE html><div id=u><template shadowrootmode=open><p>eof",
    );
    let u = unclosed.element_by_id("u").unwrap();
    let u_sr = unclosed.shadow_root(u).unwrap();
    assert_eq!(unclosed.inner_html(u_sr), "<p>eof</p>");
    assert_eq!(unclosed.first_child(u), None);
    // Only live nodes remain (document, doctype, html, head, body, div, shadow_root, p, text = 9);
    // the scaffolding <template> slot was destroyed and returned to the free list.
    assert_eq!(unclosed.live_node_count(), 9);

    // `<select><selectedcontent>` inside a declarative shadow root mirrors cleanly.
    let sel_doc = feather_html::parse_document(
        "<!DOCTYPE html>\
         <div id=s>\
           <template shadowrootmode=open>\
             <select><selectedcontent></selectedcontent><option>a</option><option selected>b</option></select>\
           </template>\
         </div>",
    );
    let s = sel_doc.element_by_id("s").unwrap();
    let s_sr = sel_doc.shadow_root(s).unwrap();
    assert_eq!(
        sel_doc.inner_html(s_sr),
        "<select><selectedcontent>b</selectedcontent><option>a</option><option selected=\"\">b</option></select>"
    );
}

#[test]
fn declarative_shadow_dom_options_and_fragments() {
    let markup = "<div id=h><template shadowrootmode=open><p>shadow</p></template></div>";

    // Document parsing disables DSD when explicitly turned off (`DOMParser.parseFromString`).
    let no_dsd = ParseOptions::default().with_declarative_shadow_roots(false);
    let doc_off = feather_html::parse_document_with(markup, &no_dsd).document;
    let h_off = doc_off.element_by_id("h").unwrap();
    assert_eq!(doc_off.shadow_root(h_off), None);
    assert!(doc_off.is_html_element(
        doc_off.first_child(h_off).unwrap(),
        feather_dom::atom::TEMPLATE
    ));

    // Fragment parsing disables DSD by default (`innerHTML`).
    let frag_default = feather_html::parse_fragment(markup, &FragmentContext::html("body"));
    let h_default = frag_default.document.first_child(frag_default.fragment).unwrap();
    assert_eq!(frag_default.document.shadow_root(h_default), None);
    assert!(frag_default.document.is_html_element(
        frag_default.document.first_child(h_default).unwrap(),
        feather_dom::atom::TEMPLATE
    ));

    // Fragment parsing with DSD enabled (`setHTMLUnsafe`) attaches shadow roots to child hosts.
    let unsafe_opts = ParseOptions::default().with_declarative_shadow_roots(true);
    let frag_unsafe =
        feather_html::parse_fragment_with(markup, &FragmentContext::html("body"), &unsafe_opts);
    let h_unsafe = frag_unsafe.document.first_child(frag_unsafe.fragment).unwrap();
    let sr = frag_unsafe.document.shadow_root(h_unsafe).unwrap();
    assert_eq!(frag_unsafe.document.inner_html(sr), "<p>shadow</p>");
    assert_eq!(frag_unsafe.document.first_child(h_unsafe), None);

    // Top-level `<template shadowrootmode=open>` in `parse_fragment_into` never mutates `context_element`.
    let mut doc = feather_html::parse_document("<!DOCTYPE html><div id=ctx></div>");
    let ctx = doc.element_by_id("ctx").unwrap();
    let (frag, _) = feather_html::parse_fragment_into(
        &mut doc,
        ctx,
        "<template shadowrootmode=open><p>top</p></template>\
         <section><template shadowrootmode=open><p>child</p></template></section>",
        &unsafe_opts,
    );
    assert_eq!(doc.shadow_root(ctx), None);
    let first = doc.first_child(frag).unwrap();
    assert!(doc.is_html_element(first, feather_dom::atom::TEMPLATE));
    let second = doc.next_sibling(first).unwrap();
    let sec_sr = doc.shadow_root(second).unwrap();
    assert_eq!(doc.inner_html(sec_sr), "<p>child</p>");
}

#[test]
fn declarative_shadow_dom_scripted_streaming_pause_resume() {
    struct StreamingProbe {
        saw_shadow_during_script: bool,
        saw_before_in_shadow: bool,
        saw_after_in_shadow: bool,
        script_was_connected: bool,
        script_was_in_shadow: bool,
        host_had_no_template_child: bool,
    }

    impl ScriptHook for StreamingProbe {
        fn script_end_tag(&mut self, document: &mut Document, script: NodeId) -> Option<String> {
            let host = document.element_by_id("host").unwrap();
            let sr = document.shadow_root(host);
            self.saw_shadow_during_script = sr.is_some();
            if let Some(sr) = sr {
                self.saw_before_in_shadow =
                    document.shadow_root_element_by_id(sr, "before").is_some();
                self.saw_after_in_shadow =
                    document.shadow_root_element_by_id(sr, "after").is_some();
            }
            self.script_was_connected = document.is_connected(script);
            self.script_was_in_shadow = document.is_in_shadow_tree(script);
            self.host_had_no_template_child = document
                .children(host)
                .all(|c| !document.is_html_element(c, feather_dom::atom::TEMPLATE));
            Some("<em id=written>from-write</em>".to_string())
        }
    }

    let mut probe = StreamingProbe {
        saw_shadow_during_script: false,
        saw_before_in_shadow: false,
        saw_after_in_shadow: false,
        script_was_connected: false,
        script_was_in_shadow: false,
        host_had_no_template_child: false,
    };
    let options = ParseOptions {
        scripting: true,
        ..ParseOptions::default()
    };
    let html = "<!DOCTYPE html>\
                <div id=host>\
                  <template shadowrootmode=open>\
                    <p id=before>1</p>\
                    <script>window.x = 1;</script>\
                    <p id=after>2</p>\
                  </template>\
                  <span id=light>3</span>\
                </div>";
    let out = feather_html::parse_document_scripted(html, &options, &mut probe);
    assert!(probe.saw_shadow_during_script);
    assert!(probe.saw_before_in_shadow);
    assert!(!probe.saw_after_in_shadow);
    assert!(probe.script_was_connected);
    assert!(probe.script_was_in_shadow);
    assert!(probe.host_had_no_template_child);

    let doc = out.document;
    let host = doc.element_by_id("host").unwrap();
    let sr = doc.shadow_root(host).unwrap();
    assert!(doc.shadow_root_element_by_id(sr, "before").is_some());
    assert!(doc.shadow_root_element_by_id(sr, "written").is_some());
    assert!(doc.shadow_root_element_by_id(sr, "after").is_some());
    assert_eq!(doc.parent(doc.element_by_id("light").unwrap()), Some(host));
}
