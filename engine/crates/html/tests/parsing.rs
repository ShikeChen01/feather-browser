//! Behaviour the html5lib suites do not pin down: the public API, and the
//! corners of `selectedcontent` mirroring beyond the four suite cases.

use feather_dom::{Document, Namespace, NodeId, QuirksMode};
use feather_html::{FragmentContext, ParseOptions};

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
