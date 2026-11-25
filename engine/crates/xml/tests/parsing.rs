//! What the parser builds and what it rejects, case by case. The suites
//! (`tests/conformance.rs`) say whether documents are accepted; these say
//! what comes out.

mod support;

use feather_dom::{AttrNamespace, AttrPrefix, Document, Namespace, NodeId, NodeKind, atom};
use feather_xml::{ParseOptions, XmlError, parse_document, parse_document_with};

const XHTML: &str = "http://www.w3.org/1999/xhtml";
const STRICT: &str = "<!DOCTYPE html PUBLIC \"-//W3C//DTD XHTML 1.0 Strict//EN\" \
                      \"http://www.w3.org/TR/xhtml1/DTD/xhtml1-strict.dtd\">";

fn parse(input: &str) -> Document {
    parse_document(input).unwrap_or_else(|e| panic!("{e}\nin: {input}"))
}

/// The tree in the line format of `support::comparable`.
fn tree(input: &str) -> String {
    support::comparable(&parse(input)).join("\n")
}

fn error(input: &str) -> XmlError {
    match parse_document(input) {
        Ok(_) => panic!("accepted: {input}"),
        Err(e) => e,
    }
}

/// Line and column of the error for `input`.
fn at(input: &str) -> (u32, u32) {
    let e = error(input);
    (e.line, e.column)
}

fn root_element(doc: &Document) -> NodeId {
    doc.children(doc.root())
        .find(|&c| doc.kind(c) == NodeKind::Element)
        .expect("a root element")
}

/// The text of the root element's first text child.
fn root_text(input: &str) -> String {
    let doc = parse(input);
    let root = root_element(&doc);
    doc.children(root)
        .find_map(|c| doc.text(c))
        .unwrap_or("")
        .to_string()
}

/// The value of attribute `name` (in no namespace) of the root element.
fn root_attr(input: &str, name: &str) -> String {
    let doc = parse(input);
    let root = root_element(&doc);
    let atom = doc.lookup_atom(name).expect("the attribute name");
    doc.attribute(root, atom)
        .expect("the attribute")
        .to_string()
}

#[test]
fn a_small_page() {
    let input = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n{STRICT}\n\
         <!-- before -->\n\
         <html xmlns=\"{XHTML}\" xml:lang=\"en\">\n\
         <head><title>T &amp; t</title><?go now?></head>\n\
         <body class=\"a\"><p>one<br/>two</p><![CDATA[<raw> & ]]></body>\n\
         </html>\n<!-- after --><?end?>"
    );
    assert_eq!(
        tree(&input),
        "<!DOCTYPE html \"-//W3C//DTD XHTML 1.0 Strict//EN\" \"http://www.w3.org/TR/xhtml1/DTD/xhtml1-strict.dtd\">\n\
         <!-- before -->\n\
         <html>\n\
         \x20 @xml:lang=\"en\"\n\
         \x20 @xmlns=\"http://www.w3.org/1999/xhtml\"\n\
         \x20 <head>\n\
         \x20   <title>\n\
         \x20     \"T & t\"\n\
         \x20   <?go now?>\n\
         \x20 <body>\n\
         \x20   @class=\"a\"\n\
         \x20   <p>\n\
         \x20     \"one\"\n\
         \x20     <br>\n\
         \x20     \"two\"\n\
         \x20   \"<raw> & \"\n\
         <!-- after -->\n\
         <?end ?>"
    );
    let doc = parse(&input);
    let html = root_element(&doc);
    assert!(doc.is_html_element(html, atom::HTML));
    assert_eq!(doc.namespace_uri(html), Some(XHTML));
    // White space between elements is kept, as XML requires.
    assert_eq!(doc.text(doc.first_child(html).unwrap()), Some("\n"));
    // An XML document is never in quirks mode.
    assert_eq!(doc.quirks_mode(), feather_dom::QuirksMode::NoQuirks);
    // The same tree as HTML serialization writes it.
    assert_eq!(
        doc.outer_html(html),
        "<html xmlns=\"http://www.w3.org/1999/xhtml\" xml:lang=\"en\">\n\
         <head><title>T &amp; t</title><?go now?></head>\n\
         <body class=\"a\"><p>one<br>two</p>&lt;raw&gt; &amp; </body>\n</html>"
    );
}

#[test]
fn namespaces_of_elements() {
    let doc = parse(
        "<html xmlns='http://www.w3.org/1999/xhtml' xmlns:s='http://www.w3.org/2000/svg' \
               xmlns:m='http://www.w3.org/1998/Math/MathML' xmlns:o='urn:other'>\
           <s:svg><s:rect/><desc xmlns='http://www.w3.org/2000/svg'/></s:svg>\
           <m:math><m:mi/></m:math>\
           <o:thing><inner/></o:thing>\
           <none xmlns=''><child/><o:deep/></none>\
           <x:div xmlns:x='http://www.w3.org/1999/xhtml'/>\
           <xml:odd/>\
         </html>",
    );
    assert_eq!(
        support::comparable(&doc).join("\n"),
        "<html>\n\
         \x20 @xmlns:m=\"http://www.w3.org/1998/Math/MathML\"\n\
         \x20 @xmlns:o=\"urn:other\"\n\
         \x20 @xmlns:s=\"http://www.w3.org/2000/svg\"\n\
         \x20 @xmlns=\"http://www.w3.org/1999/xhtml\"\n\
         \x20 <svg svg>\n\
         \x20   <svg rect>\n\
         \x20   <svg desc>\n\
         \x20     @xmlns=\"http://www.w3.org/2000/svg\"\n\
         \x20 <math math>\n\
         \x20   <math mi>\n\
         \x20 <{urn:other} thing>\n\
         \x20   <inner>\n\
         \x20 <{} none>\n\
         \x20   @xmlns=\"\"\n\
         \x20   <{} child>\n\
         \x20   <{urn:other} deep>\n\
         \x20 <div>\n\
         \x20   @xmlns:x=\"http://www.w3.org/1999/xhtml\"\n\
         \x20 <{http://www.w3.org/XML/1998/namespace} odd>"
    );
    let html = root_element(&doc);
    let children: Vec<NodeId> = doc
        .children(html)
        .filter(|&c| doc.kind(c) == NodeKind::Element)
        .collect();
    let [svg, math, thing, none, div, odd] = children[..] else {
        panic!("six children expected");
    };
    assert!(doc.is_element(svg, Namespace::Svg, atom::SVG));
    assert_eq!(doc.element_prefix(svg), Some("s"));
    assert!(doc.is_element(math, Namespace::MathMl, atom::MATH));
    // An element in another namespace, or in none, is no known element,
    // whatever its name.
    assert_eq!(doc.known_namespace(thing), None);
    assert_eq!(doc.namespace_uri(thing), Some("urn:other"));
    assert_eq!(doc.element_prefix(thing), Some("o"));
    assert_eq!(doc.known_namespace(none), None);
    assert_eq!(doc.namespace_uri(none), None);
    assert_eq!(doc.element_prefix(none), None);
    // The default namespace applies to an unprefixed child of a prefixed
    // element.
    let inner = doc.first_child(thing).unwrap();
    assert!(doc.is_html_element(inner, doc.lookup_atom("inner").unwrap()));
    assert!(doc.is_html_element(div, atom::DIV));
    assert_eq!(doc.element_prefix(div), Some("x"));
    assert_eq!(
        doc.namespace_uri(odd),
        Some("http://www.w3.org/XML/1998/namespace")
    );
    // Local names keep their case: this is not an HTML `div`.
    let doc = parse(&format!("<DIV xmlns='{XHTML}'/>"));
    let root = root_element(&doc);
    assert_eq!(doc.known_namespace(root), Some(Namespace::Html));
    assert!(!doc.is_html_element(root, atom::DIV));
}

#[test]
fn namespaces_of_attributes() {
    let doc = parse(
        "<a xmlns='urn:d' xmlns:p='urn:p' xmlns:xlink='http://www.w3.org/1999/xlink' \
            xmlns:xl='http://www.w3.org/1999/xlink' \
            plain='1' p:q='2' xml:lang='en' xlink:href='#a' xl:title='#b'/>",
    );
    let root = root_element(&doc);
    let read: Vec<_> = doc
        .attributes(root)
        .iter()
        .map(|a| {
            (
                doc.attr_prefix(a),
                doc.atom_str(a.name),
                doc.attr_namespace_uri(a),
                doc.attr_value(a),
            )
        })
        .collect();
    let xmlns = Some("http://www.w3.org/2000/xmlns/");
    let xlink = Some("http://www.w3.org/1999/xlink");
    assert_eq!(
        read,
        [
            (None, "xmlns", xmlns, "urn:d"),
            (Some("xmlns"), "p", xmlns, "urn:p"),
            (
                Some("xmlns"),
                "xlink",
                xmlns,
                "http://www.w3.org/1999/xlink"
            ),
            (Some("xmlns"), "xl", xmlns, "http://www.w3.org/1999/xlink"),
            // The default namespace does not apply to attributes.
            (None, "plain", None, "1"),
            (Some("p"), "q", Some("urn:p"), "2"),
            (
                Some("xml"),
                "lang",
                Some("http://www.w3.org/XML/1998/namespace"),
                "en"
            ),
            (Some("xlink"), "href", xlink, "#a"),
            (Some("xl"), "title", xlink, "#b"),
        ]
    );
    // The same enum values the HTML parser uses for the attributes it
    // knows.
    let kinds: Vec<_> = doc
        .attributes(root)
        .iter()
        .map(|a| (a.ns, a.prefix))
        .collect();
    assert_eq!(kinds[0], (AttrNamespace::Xmlns, AttrPrefix::None));
    assert_eq!(kinds[1], (AttrNamespace::Xmlns, AttrPrefix::Xmlns));
    assert_eq!(kinds[4], (AttrNamespace::None, AttrPrefix::None));
    assert_eq!(kinds[5], (AttrNamespace::Other, AttrPrefix::Other));
    assert_eq!(kinds[6], (AttrNamespace::Xml, AttrPrefix::Xml));
    assert_eq!(kinds[7], (AttrNamespace::XLink, AttrPrefix::XLink));
    assert_eq!(kinds[8], (AttrNamespace::XLink, AttrPrefix::Other));
    assert_eq!(
        doc.attribute(root, doc.lookup_atom("plain").unwrap()),
        Some("1")
    );
    assert_eq!(doc.attribute(root, atom::HREF), None);
}

#[test]
fn namespace_scopes() {
    // A declaration holds for its element and what is inside, and an inner
    // one hides it until that element ends.
    let doc = parse(
        "<a xmlns:p='urn:1'><p:b xmlns:p='urn:2'><p:c/></p:b><p:d/>\
         <e xmlns='urn:3'><f/><g xmlns=''/><h/></e><i/></a>",
    );
    let found: Vec<String> = support::comparable(&doc)
        .into_iter()
        .filter(|l| l.trim_start().starts_with('<'))
        .map(|l| l.trim_start().to_string())
        .collect();
    assert_eq!(
        found,
        [
            "<{} a>",
            "<{urn:2} b>",
            "<{urn:2} c>",
            "<{urn:1} d>",
            "<{urn:3} e>",
            "<{urn:3} f>",
            "<{} g>",
            "<{urn:3} h>",
            "<{} i>",
        ]
    );
    // An empty-element tag's declarations end with the tag.
    assert!(parse_document("<a><b xmlns:p='urn:p'/><p:c/></a>").is_err());
    // A declaration is in scope for the attributes written before it.
    parse("<a p:x='1' xmlns:p='urn:p'/>");
}

#[test]
fn namespace_errors() {
    for bad in [
        "<p:a/>",
        "<a p:b='1'/>",
        "<a:b:c xmlns:a='urn:a'/>",
        "<a xmlns:p='urn:p' p:b:c='1'/>",
        "<:a/>",
        "<a:/>",
        "<a :b='1'/>",
        "<a xmlns:='urn:a'/>",
        "<a xmlns:p=''/>",
        "<a xmlns:xmlns='urn:a'/>",
        "<a xmlns:xmlns='http://www.w3.org/2000/xmlns/'/>",
        "<a xmlns:p='http://www.w3.org/2000/xmlns/'/>",
        "<a xmlns='http://www.w3.org/2000/xmlns/'/>",
        "<a xmlns:xml='urn:a'/>",
        "<a xmlns:p='http://www.w3.org/XML/1998/namespace'/>",
        "<a xmlns='http://www.w3.org/XML/1998/namespace'/>",
        "<xmlns:a xmlns:b='urn:b'/>",
        // Two names for the same attribute.
        "<a xmlns:p='urn:p' xmlns:q='urn:p' p:x='1' q:x='2'/>",
        "<a x='1' x='2'/>",
        "<a xmlns:p='urn:p' xmlns:p='urn:p'/>",
        "<?a:b?><a/>",
        "<!DOCTYPE a [<!ENTITY a:b 'c'>]><a/>",
        "<!DOCTYPE a [<!NOTATION a:b SYSTEM 'c'>]><a/>",
        "<!DOCTYPE a:b:c><a/>",
        "<a>&a:b;</a>",
    ] {
        assert!(parse_document(bad).is_err(), "accepted: {bad}");
    }
    for good in [
        "<a xmlns:xml='http://www.w3.org/XML/1998/namespace' xml:lang='en'/>",
        "<a xmlns:p='urn:p' xmlns:q='urn:q' p:x='1' q:x='2' x='3'/>",
        "<a xmlns='urn:a' xmlns:p='urn:a' x='1' p:x='2'/>",
        "<a xmlns=''/>",
    ] {
        parse(good);
    }
    // Without namespace processing a name is just a name.
    let plain = ParseOptions {
        namespaces: false,
        ..ParseOptions::default()
    };
    for input in [
        "<a:b:c d:e:f='1' :='2'/>",
        "<:/>",
        "<p:a/>",
        "<?a:b?><a xmlns:xmlns='x'/>",
    ] {
        let parsed = parse_document_with(input, &plain);
        assert!(parsed.error.is_none(), "{input}: {:?}", parsed.error);
        let root = root_element(&parsed.document);
        assert_eq!(parsed.document.known_namespace(root), None);
        assert_eq!(parsed.document.namespace_uri(root), None);
    }
    let parsed = parse_document_with("<a:b:c d:e:f='1'/>", &plain);
    assert_eq!(
        support::canonical_form(&parsed.document),
        "<a:b:c d:e:f=\"1\"></a:b:c>"
    );
    assert!(
        parse_document_with("<a x='1' x='2'/>", &plain)
            .error
            .is_some()
    );
}

#[test]
fn character_data_and_references() {
    assert_eq!(
        root_text("<a>x &lt;&gt;&amp;&apos;&quot; y</a>"),
        "x <>&'\" y"
    );
    assert_eq!(
        root_text("<a>&#65;&#x42;&#x63;&#x1F600;&#9;&#xA;&#13;</a>"),
        "ABc\u{1F600}\t\n\r"
    );
    assert_eq!(
        root_text("<a>a<![CDATA[<b>&amp;]]]]><![CDATA[>]]>c</a>"),
        "a<b>&amp;]]>c"
    );
    assert_eq!(root_text("<a><![CDATA[]]></a>"), "");
    assert_eq!(root_text("<a>]] > ]>&#62;</a>"), "]] > ]>>");
    // A character reference is never markup.
    assert_eq!(root_text("<a>&#60;b&#62;&#38;amp;</a>"), "<b>&amp;");
    // Characters XML allows that look odd.
    assert_eq!(
        root_text("<a>\u{85}\u{2028}\u{7f}\u{FFFD}\u{10FFFF}</a>"),
        "\u{85}\u{2028}\u{7f}\u{FFFD}\u{10FFFF}"
    );
    for bad in [
        "<a>&#0;</a>",
        "<a>&#8;</a>",
        "<a>&#xB;</a>",
        "<a>&#xD800;</a>",
        "<a>&#xFFFE;</a>",
        "<a>&#xFFFF;</a>",
        "<a>&#x110000;</a>",
        "<a>&#99999999999999999999999999;</a>",
        "<a>&#xFFFFFFFFFFFFFFFFFFFFFFFFFF;</a>",
        "<a>&#;</a>",
        "<a>&#x;</a>",
        "<a>&#X41;</a>",
        "<a>&#65</a>",
        "<a>&#6 5;</a>",
        "<a>&#x4G;</a>",
        "<a>&lt</a>",
        "<a>& lt;</a>",
        "<a>&;</a>",
        "<a>&</a>",
        "<a>a & b</a>",
        "<a>]]></a>",
        "<a>x]]]></a>",
        "<a>\u{0}</a>",
        "<a>\u{1}</a>",
        "<a>\u{b}</a>",
        "<a>\u{c}</a>",
        "<a>\u{1f}</a>",
        "<a>\u{FFFE}</a>",
        "<a>\u{FFFF}</a>",
        "<a><![CDATA[\u{FFFF}]]></a>",
        "<a><!--\u{1}--></a>",
        "<a><?p \u{1}?></a>",
        "<a b='\u{FFFE}'/>",
        "<a><![CDATA[x</a>",
        "<a><![cdata[x]]></a>",
        "<![CDATA[x]]><a/>",
    ] {
        assert!(parse_document(bad).is_err(), "accepted: {bad:?}");
    }
}

#[test]
fn line_ends() {
    // CR LF and CR are one line feed, before anything else.
    assert_eq!(root_text("<a>1\r\n2\r3\n4\r\r\n5</a>"), "1\n2\n3\n4\n\n5");
    assert_eq!(root_attr("<a b='1\r\n2\r3\n4\t5'/>", "b"), "1 2 3 4 5");
    assert_eq!(root_text("<a><![CDATA[1\r\n2]]></a>"), "1\n2");
    let doc = parse("<a><!--1\r\n2--><?p 1\r2?></a>");
    let root = root_element(&doc);
    let comment = doc.first_child(root).unwrap();
    assert_eq!(doc.comment(comment), Some("1\n2"));
    let pi = doc.next_sibling(comment).unwrap();
    assert_eq!(&*doc.processing_instruction(pi).unwrap().data, "1\n2");
    // A character reference to CR is a CR.
    assert_eq!(root_text("<a>1&#13;\n2</a>"), "1\r\n2");
    // Positions count a CR LF as one line end.
    assert_eq!(at("<a>\r\n\r\n  <b></a>"), (3, 6));
    assert_eq!(at("<a>\r\r  <b></a>"), (3, 6));
}

#[test]
fn attribute_values() {
    assert_eq!(root_attr("<a b=\"x'y\"/>", "b"), "x'y");
    assert_eq!(root_attr("<a b='x\"y'/>", "b"), "x\"y");
    assert_eq!(root_attr("<a b = '1' />", "b"), "1");
    assert_eq!(root_attr("<a b=''/>", "b"), "");
    // White space is a space; a character reference is what it says.
    assert_eq!(root_attr("<a b=' x\t\ny  '/>", "b"), " x  y  ");
    assert_eq!(
        root_attr("<a b='&#9;&#10;&#13;&#32;&lt;&amp;&#38;&#60;'/>", "b"),
        "\t\n\r <&&<"
    );
    assert_eq!(
        root_attr("<a b='\u{F900}\u{FFFD}\u{E000}'/>", "b"),
        "\u{F900}\u{FFFD}\u{E000}"
    );
    for bad in [
        "<a b/>",
        "<a b=/>",
        "<a b=1/>",
        "<a b='1\"/>",
        "<a b='<'/>",
        "<a b='&'/>",
        "<a b='&c;'/>",
        "<a b='1'c='2'/>",
        "<a b='1' b='2'/>",
        "<a 'b'='1'/>",
        "<a b='1' / >",
        "<a b='1'",
        "<a b='1",
        "<a b",
        "<a ='1'/>",
        "<a b='\u{1}'/>",
    ] {
        assert!(parse_document(bad).is_err(), "accepted: {bad:?}");
    }
}

#[test]
fn attribute_defaults_and_types() {
    let dtd = "<!DOCTYPE a [\n\
        <!ATTLIST a  def CDATA 'dv'  fix CDATA #FIXED 'fv'  req CDATA #REQUIRED\n\
                     imp CDATA #IMPLIED  tok NMTOKENS ' x  y '  id ID #IMPLIED\n\
                     e (one|two) 'one'  given CDATA 'no'>\n\
        <!ATTLIST a  def CDATA 'second declaration loses'  later CDATA 'lv'>\n\
        <!ATTLIST b  xmlns CDATA 'urn:b'  xmlns:p CDATA 'urn:p'>\n\
        ]>";
    let doc = parse(&format!(
        "{dtd}<a given='yes' id='  i  d  ' imp=' kept '><b><p:c/></b></a>"
    ));
    let a = root_element(&doc);
    let read: Vec<(String, String)> = doc
        .attributes(a)
        .iter()
        .map(|x| {
            (
                doc.atom_str(x.name).to_string(),
                doc.attr_value(x).to_string(),
            )
        })
        .collect();
    let expected = [
        // Specified attributes first, in source order; a value whose
        // declared type is not CDATA loses its extra spaces.
        ("given", "yes"),
        ("id", "i d"),
        ("imp", " kept "),
        // Then the defaults, in declaration order.
        ("def", "dv"),
        ("fix", "fv"),
        ("tok", "x y"),
        ("e", "one"),
        ("later", "lv"),
    ];
    assert_eq!(read, expected.map(|(n, v)| (n.to_string(), v.to_string())));
    // A defaulted namespace declaration declares.
    let b = doc.first_child(a).unwrap();
    assert_eq!(doc.namespace_uri(b), Some("urn:b"));
    assert_eq!(
        doc.namespace_uri(doc.first_child(b).unwrap()),
        Some("urn:p")
    );
    // Defaults see the entities declared before them, and only those.
    assert_eq!(
        root_attr(
            "<!DOCTYPE a [<!ENTITY e 'v'><!ATTLIST a b CDATA 'x&e;&#10;y'>]><a/>",
            "b"
        ),
        "xv\ny"
    );
    assert!(
        parse_document("<!DOCTYPE a [<!ATTLIST a b CDATA '&e;'><!ENTITY e 'v'>]><a/>").is_err()
    );
    assert!(parse_document("<!DOCTYPE a [<!ATTLIST a b CDATA '<'>]><a/>").is_err());
}

#[test]
fn internal_entities() {
    let dtd = "<!DOCTYPE a [\n\
        <!ENTITY text 'T'>\n\
        <!ENTITY first 'one'><!ENTITY first 'two'>\n\
        <!ENTITY nested '(&text;&text;)'>\n\
        <!ENTITY markup '<b c=\"&text;\">in</b><!--c--><?p d?>'>\n\
        <!ENTITY lt2 '&#38;#60;'>\n\
        <!ENTITY quotes '\"&#39;'>\n\
        <!ENTITY space ' &#9;&#10;\n'>\n\
        <!ENTITY cr '&#38;#13;'>\n\
        <!ENTITY unused '</not><well formed ]]>'>\n\
        <!ENTITY % pe '<!ENTITY viape \"P\">'>\n\
        %pe;\n\
        ]>";
    let with = |body: &str| format!("{dtd}{body}");
    assert_eq!(
        root_text(&with("<a>&text;&first;&nested;&lt2;&viape;</a>")),
        "Tone(TT)<P"
    );
    assert_eq!(
        tree(&with("<a>x&markup;y</a>")),
        "<!DOCTYPE a \"\" \"\">\n<{} a>\n  \"x\"\n  <{} b>\n    @c=\"T\"\n    \"in\"\n  <!--c-->\n  <?p d?>\n  \"y\""
    );
    // In an attribute value the replacement text is normalised too, but a
    // character reference in it is not.
    assert_eq!(
        root_attr(&with("<a b='[&nested;&quotes;&lt2;&space;&cr;]'/>"), "b"),
        "[(TT)\"'<    \r]"
    );
    for bad in [
        // The replacement text must be content of its own: elements
        // balanced, references complete.
        "<!DOCTYPE a [<!ENTITY e '<b>'>]><a>&e;</b></a>",
        "<!DOCTYPE a [<!ENTITY e '</a><a>'>]><a>&e;</a>",
        "<!DOCTYPE a [<!ENTITY e '</b>'>]><a><b>&e;</a>",
        "<!DOCTYPE a [<!ENTITY e '&#38;'>]><a>&e;</a>",
        "<!DOCTYPE a [<!ENTITY e '&#60;'>]><a>&e;</a>",
        "<!DOCTYPE a [<!ENTITY e ']]>'>]><a>&e;</a>",
        "<!DOCTYPE a [<!ENTITY e '<![CDATA['>]><a>&e;]]></a>",
        "<!DOCTYPE a [<!ENTITY e '<?xml version=\"1.0\"?>x'>]><a>&e;</a>",
        // No '<' in an attribute value, however it gets there.
        "<!DOCTYPE a [<!ENTITY e '<'>]><a b='&e;'/>",
        "<!DOCTYPE a [<!ENTITY e '&#60;'>]><a b='&e;'/>",
        "<!DOCTYPE a [<!ENTITY e '&f;'><!ENTITY f '<b/>'>]><a b='&e;'/>",
        // Recursion.
        "<!DOCTYPE a [<!ENTITY e '&e;'>]><a>&e;</a>",
        "<!DOCTYPE a [<!ENTITY e '&f;'><!ENTITY f '&e;'>]><a>&e;</a>",
        "<!DOCTYPE a [<!ENTITY e '&f;'><!ENTITY f '&e;'>]><a b='&f;'/>",
        "<!DOCTYPE a [<!ENTITY e '<b c=\"&e;\"/>'>]><a>&e;</a>",
        // Declared too late for a default value; never declared.
        "<!DOCTYPE a []><a>&e;</a>",
        "<a>&nbsp;</a>",
        // Outside the root element.
        "<!DOCTYPE a [<!ENTITY e ' '>]>&e;<a/>",
        "<!DOCTYPE a [<!ENTITY e ' '>]><a/>&e;",
        // Malformed declarations.
        "<!DOCTYPE a [<!ENTITY e 'x%y;'>]><a/>",
        "<!DOCTYPE a [<!ENTITY e '100%'>]><a/>",
        "<!DOCTYPE a [<!ENTITY e 'a&b'>]><a/>",
        "<!DOCTYPE a [<!ENTITY e 'a&#0;'>]><a/>",
        "<!DOCTYPE a [<!ENTITY e>]><a/>",
        "<!DOCTYPE a [<!ENTITY e 'x' NDATA n>]><a/>",
        "<!DOCTYPE a [<!ENTITY % e SYSTEM 'x' NDATA n>]><a/>",
        "<!DOCTYPE a [<!ENTITY %e 'x'>]><a/>",
    ] {
        assert!(parse_document(bad).is_err(), "accepted: {bad}");
    }
    // An entity that is never used may hold anything that is a literal.
    parse(&with("<a/>"));
    // An element may open and close inside one entity, any number deep.
    assert_eq!(
        tree("<!DOCTYPE a [<!ENTITY e '<b>&f;</b>'><!ENTITY f '<c/>'>]><a>&e;&e;</a>"),
        "<!DOCTYPE a \"\" \"\">\n<{} a>\n  <{} b>\n    <{} c>\n  <{} b>\n    <{} c>"
    );
}

#[test]
fn external_and_undeclared_entities() {
    // An external entity is never fetched: a reference to it in content
    // yields nothing, in an attribute value it is an error.
    let dtd = "<!DOCTYPE a [<!ENTITY ext SYSTEM 'e.xml'><!ENTITY pub PUBLIC 'p' 'e.xml'>\
               <!NOTATION n SYSTEM 'n'><!ENTITY un SYSTEM 'u.gif' NDATA n>]>";
    assert_eq!(root_text(&format!("{dtd}<a>x&ext;&pub;y</a>")), "xy");
    assert!(parse_document(&format!("{dtd}<a b='&ext;'/>")).is_err());
    assert!(parse_document(&format!("{dtd}<a>&un;</a>")).is_err());
    assert!(parse_document(&format!("{dtd}<a b='&un;'/>")).is_err());
    // Naming an unparsed entity in an attribute value is what they are for.
    parse(&format!("{dtd}<a b='un'/>"));

    // "Entity Declared": an undeclared entity is an error where the
    // document cannot have declared it out of sight...
    for must_be_declared in [
        "<a>&e;</a>",
        "<!DOCTYPE a><a>&e;</a>",
        "<!DOCTYPE a [<!ELEMENT a ANY>]><a>&e;</a>",
        "<?xml version='1.0' standalone='yes'?><!DOCTYPE a SYSTEM 'a.dtd'><a>&e;</a>",
        "<?xml version='1.0' standalone='yes'?><!DOCTYPE a [<!ENTITY % p SYSTEM 'p'>%p;]><a>&e;</a>",
        "<a b='&e;'/>",
    ] {
        assert!(
            parse_document(must_be_declared).is_err(),
            "accepted: {must_be_declared}"
        );
    }
    // ... and skipped where an external subset or a parameter entity may
    // have declared it.
    for may_be_declared in [
        "<!DOCTYPE a SYSTEM 'a.dtd'><a>x&e;y</a>",
        "<!DOCTYPE a PUBLIC 'p' 'a.dtd'><a>x&e;y</a>",
        "<!DOCTYPE a [<!ENTITY % p SYSTEM 'p'>%p;]><a>x&e;y</a>",
        "<!DOCTYPE a [%undeclared;]><a>x&e;y</a>",
    ] {
        assert_eq!(root_text(may_be_declared), "xy", "{may_be_declared}");
        // Browsers make that an error as well; so does this option.
        let strict = ParseOptions {
            strict_entities: true,
            ..ParseOptions::default()
        };
        assert!(
            parse_document_with(may_be_declared, &strict)
                .error
                .is_some()
        );
    }
    assert_eq!(
        root_attr("<!DOCTYPE a SYSTEM 'a.dtd'><a b='x&e;y'/>", "b"),
        "xy"
    );

    // After a parameter entity that was not read, declarations no longer
    // count (they might have been overridden), unless the document says it
    // stands alone.
    let later = "<!DOCTYPE a [<!ENTITY before 'B'><!ENTITY % p SYSTEM 'p'>%p;\
                 <!ENTITY after 'A'><!ATTLIST a x CDATA 'd'>]><a>&before;&after;</a>";
    let doc = parse(later);
    assert_eq!(support::canonical_form(&doc), "<a>B</a>");
    let doc = parse(&format!("<?xml version='1.0' standalone='yes'?>{later}"));
    assert_eq!(support::canonical_form(&doc), "<a x=\"d\">BA</a>");
    // A standalone document cannot use an entity declared inside a
    // parameter entity.
    let in_pe = "<!DOCTYPE a [<!ENTITY % p '<!ENTITY e \"v\">'>%p;]><a>&e;</a>";
    assert_eq!(root_text(in_pe), "v");
    assert!(parse_document(&format!("<?xml version='1.0' standalone='yes'?>{in_pe}")).is_err());
}

#[test]
fn html_entities_for_xhtml_doctypes() {
    let page = |doctype: &str, body: &str| {
        format!("{doctype}<html xmlns='{XHTML}'><body title='{body}'>{body}</body></html>")
    };
    let body_of = |input: &str| {
        let doc = parse(input);
        let body = doc.first_child(root_element(&doc)).unwrap();
        (
            doc.attribute(body, atom::TITLE).unwrap().to_string(),
            doc.first_child(body)
                .and_then(|t| doc.text(t))
                .unwrap_or("")
                .to_string(),
        )
    };
    let refs =
        "&nbsp;&eacute;&copy;&hellip;&NotEqualTilde;&lt;&LT;&amp;&AMP;&nvlt;&quot;&apos;&gt;";
    let expected = "\u{a0}\u{e9}\u{a9}\u{2026}\u{2242}\u{338}<<&&<\u{20d2}\"'>";
    for public_id in [
        "-//W3C//DTD XHTML 1.0 Transitional//EN",
        "-//W3C//DTD XHTML 1.1//EN",
        "-//W3C//DTD XHTML 1.0 Strict//EN",
        "-//W3C//DTD XHTML 1.0 Frameset//EN",
        "-//W3C//DTD XHTML Basic 1.0//EN",
        "-//W3C//DTD XHTML 1.1 plus MathML 2.0//EN",
        "-//W3C//DTD XHTML 1.1 plus MathML 2.0 plus SVG 1.1//EN",
        "-//W3C//DTD MathML 2.0//EN",
        "-//WAPFORUM//DTD XHTML Mobile 1.0//EN",
        "-//WAPFORUM//DTD XHTML Mobile 1.1//EN",
        "-//WAPFORUM//DTD XHTML Mobile 1.2//EN",
    ] {
        let doctype = format!("<!DOCTYPE html PUBLIC \"{public_id}\" \"x.dtd\">");
        let (attribute, text) = body_of(&page(&doctype, refs));
        assert_eq!(text, expected, "{public_id}");
        assert_eq!(attribute, expected, "{public_id}");
    }
    // White space out of such an entity is a space in an attribute value,
    // as it is for an entity that the document declares.
    let (attribute, text) = body_of(&page(STRICT, "a&Tab;b&NewLine;c"));
    assert_eq!((attribute.as_str(), text.as_str()), ("a b c", "a\tb\nc"));
    // The document's own declarations come first.
    let own = "<!DOCTYPE html PUBLIC \"-//W3C//DTD XHTML 1.0 Strict//EN\" \"x.dtd\" [<!ENTITY nbsp 'mine'>]>";
    assert_eq!(body_of(&page(own, "&nbsp;&eacute;")).1, "mine\u{e9}");
    // Names are exact: no legacy forms without a semicolon, no prefixes,
    // no other letter case.
    for unknown in ["&nbsp", "&Nbsp;", "&nbs;", "&notit;", "&copyx;"] {
        let strict = ParseOptions {
            strict_entities: true,
            ..ParseOptions::default()
        };
        let input = page(STRICT, unknown);
        assert!(
            parse_document_with(&input, &strict).error.is_some(),
            "{unknown}"
        );
    }
    // Any other DOCTYPE, or none, declares nothing.
    for doctype in [
        "",
        "<!DOCTYPE html>",
        "<!DOCTYPE html SYSTEM \"about:legacy-compat\">",
        "<!DOCTYPE html PUBLIC \"-//W3C//DTD HTML 4.01//EN\" \"x.dtd\">",
        "<!DOCTYPE html PUBLIC \"-//w3c//dtd xhtml 1.0 strict//en\" \"x.dtd\">",
        "<!DOCTYPE html PUBLIC \" -//W3C//DTD XHTML 1.0 Strict//EN\" \"x.dtd\">",
    ] {
        let parsed = parse_document(&page(doctype, "&nbsp;"));
        match parsed {
            // No external subset: the reference is an error.
            Err(_) => assert!(!doctype.contains("PUBLIC") && !doctype.contains("SYSTEM")),
            // An external subset that is not read: the reference is skipped.
            Ok(doc) => {
                let body = doc.first_child(root_element(&doc)).unwrap();
                assert_eq!(doc.first_child(body), None, "{doctype}");
            }
        }
    }
}

#[test]
fn doctype_node() {
    let read = |input: &str| {
        let doc = parse(input);
        let node = doc.first_child(doc.root()).unwrap();
        let d = doc.doctype(node).expect("a doctype").clone();
        (
            d.name.to_string(),
            d.public_id.to_string(),
            d.system_id.to_string(),
        )
    };
    let s = |a: &str, b: &str, c: &str| (a.to_string(), b.to_string(), c.to_string());
    assert_eq!(read("<!DOCTYPE a><a/>"), s("a", "", ""));
    assert_eq!(read("<!DOCTYPE  a  ><a/>"), s("a", "", ""));
    assert_eq!(
        read("<!DOCTYPE HTML SYSTEM 'x y'><a/>"),
        s("HTML", "", "x y")
    );
    assert_eq!(
        read("<!DOCTYPE a PUBLIC \"p'q\" 's\"t' [ ] ><a/>"),
        s("a", "p'q", "s\"t")
    );
    assert_eq!(read("<!DOCTYPE p:a []><a/>"), s("p:a", "", ""));
    for bad in [
        "<!DOCTYPE><a/>",
        "<!DOCTYPEa><a/>",
        "<!DOCTYPE a b><a/>",
        "<!DOCTYPE a SYSTEM><a/>",
        "<!DOCTYPE a SYSTEM x><a/>",
        "<!DOCTYPE a PUBLIC 'p'><a/>",
        "<!DOCTYPE a PUBLIC 'p''s'><a/>",
        "<!DOCTYPE a PUBLIC 'p{' 's'><a/>",
        "<!DOCTYPE a SYSTEM 's' 't'><a/>",
        "<!DOCTYPE a [><a/>",
        "<!DOCTYPE a [<!ELEMENT a ANY>]",
        "<!DOCTYPE a [x]><a/>",
        "<!DOCTYPE a [<a/>]><a/>",
        "<!DOCTYPE a [<![INCLUDE[]]>]><a/>",
        "<!DOCTYPE a [<![CDATA[]]>]><a/>",
        "<!DOCTYPE a [&e;]><a/>",
        "<!DOCTYPE a><!DOCTYPE a><a/>",
        "<a/><!DOCTYPE a>",
        "<a><!DOCTYPE a></a>",
        "<!doctype a><a/>",
    ] {
        assert!(parse_document(bad).is_err(), "accepted: {bad}");
    }
}

#[test]
fn declarations_are_checked() {
    let subset = |decls: &str| format!("<!DOCTYPE a [{decls}]><a/>");
    for good in [
        "<!ELEMENT a EMPTY><!ELEMENT b ANY><!ELEMENT c (#PCDATA)><!ELEMENT d (#PCDATA)*>",
        "<!ELEMENT a (#PCDATA|b|c)*><!ELEMENT b ( #PCDATA | b )* >",
        "<!ELEMENT a (b)><!ELEMENT a (b,c)><!ELEMENT a (b|c)><!ELEMENT a (b?,c*,d+)?>",
        "<!ELEMENT a ((b|c)*,(d,(e|f)+)?,g)+><!ELEMENT a ( b , ( c | d ) ) >",
        "<!ATTLIST a><!ATTLIST a b CDATA #IMPLIED c ID #REQUIRED d IDREF #IMPLIED e IDREFS #IMPLIED>",
        "<!ATTLIST a f ENTITY #IMPLIED g ENTITIES #IMPLIED h NMTOKEN 'x' i NMTOKENS 'x y'>",
        "<!ATTLIST a j (x|y|1|-) 'x' k NOTATION (n|m) #IMPLIED l CDATA #FIXED 'v'>",
        "<!NOTATION n SYSTEM 's'><!NOTATION m PUBLIC 'p'><!NOTATION o PUBLIC 'p' 's'>",
        "<!ENTITY e 'v'><!ENTITY % p 'v'><!ENTITY f SYSTEM 's'><!ENTITY % q PUBLIC 'p' 's'>",
        "<!ENTITY g SYSTEM 's' NDATA n><!ENTITY h PUBLIC 'p' 's' NDATA n >",
        "<!-- c --><?p d?> <!ENTITY % p ''> %p; %p;",
        "<!ENTITY % p '<!ELEMENT b ANY> <!-- c --> <?p d?>'>%p;",
        // In the replacement text of a parameter entity, conditional
        // sections are allowed, and nest.
        "<!ENTITY % p '<![INCLUDE[<!ELEMENT b ANY><![ INCLUDE [<!ENTITY e \"v\">]]>]]>'>%p;",
        "<!ENTITY % p '<![IGNORE[ any <![ thing ]]> at all <!ELEMENT ]]>'>%p;",
        "<!ENTITY % p '<![IGNORE[]]><![INCLUDE[]]>'>%p;",
    ] {
        parse(&subset(good));
    }
    for bad in [
        "<!ELEMENT a>",
        "<!ELEMENT a empty>",
        "<!ELEMENT a ()>",
        "<!ELEMENT a (b,)>",
        "<!ELEMENT a (b|c,d)>",
        "<!ELEMENT a (b c)>",
        "<!ELEMENT a (b)?*>",
        "<!ELEMENT a (b ?)>",
        "<!ELEMENT a (#PCDATA|b)>",
        "<!ELEMENT a (#PCDATA,b)*>",
        "<!ELEMENT a (b|#PCDATA)*>",
        "<!ELEMENT a (#PCDATA)+>",
        "<!ELEMENT a ((b)>",
        "<!ELEMENT a (b))>",
        "<!ELEMENTa ANY>",
        "<!ELEMENT a ANY",
        "<!ATTLIST>",
        "<!ATTLIST a b>",
        "<!ATTLIST a b CDATA>",
        "<!ATTLIST a b cdata #IMPLIED>",
        "<!ATTLIST a b CDATA #implied>",
        "<!ATTLIST a b CDATA #FIXED>",
        "<!ATTLIST a b CDATA v>",
        "<!ATTLIST a b () #IMPLIED>",
        "<!ATTLIST a b (x,y) #IMPLIED>",
        "<!ATTLIST a b NOTATION #IMPLIED>",
        "<!ATTLIST a b NOTATION (1) #IMPLIED>",
        "<!ATTLIST a b CDATA #IMPLIEDc CDATA #IMPLIED>",
        "<!NOTATION n>",
        "<!NOTATION n 's'>",
        "<!NOTATION n SYSTEM>",
        "<!NOTATION n PUBLIC>",
        "<!ENTITY e SYSTEM>",
        "<!ENTITY e PUBLIC 'p'>",
        "<!ENTITY e SYSTEM 's' NDATA>",
        "<!ENTITY e SYSTEM 's'NDATA n>",
        "<!ENTITY e 'v' 'w'>",
        "<!FOO a>",
        "<!ELEMENT a %p;>",
        "<!ENTITY % p 'ANY'><!ELEMENT a %p;>",
        "<!ENTITY % p '<!ELEMENT b'>%p; ANY>",
        "<!ENTITY % p '<![INCLUDE[<!ELEMENT b ANY>'>%p;",
        "<!ENTITY % p '<![IGNORE[ <![ ]]>'>%p;",
        "<!ENTITY % p ']]>'>%p;",
        "<!ENTITY % p '<![include[]]>'>%p;",
        "<!ENTITY % p '&#37;p;'>%p;",
        "<!ENTITY % p '&#37;q;'><!ENTITY % q '&#37;p;'>%p;",
        "%p",
        "% p;",
        "<?xml version='1.0'?>",
        "<!-- a -- b -->",
    ] {
        assert!(parse_document(&subset(bad)).is_err(), "accepted: {bad}");
    }
}

#[test]
fn comments_and_processing_instructions() {
    assert_eq!(
        tree("<?a?><?b ?><?c  d e ?><!----><!-- - --><r><!--x--><?y z?></r><!---->"),
        "<?a ?>\n<?b ?>\n<?c d e ?>\n<!---->\n<!-- - -->\n<{} r>\n  <!--x-->\n  <?y z?>\n<!---->"
    );
    // Those of the DOCTYPE declaration are checked and not kept.
    assert_eq!(
        tree("<!DOCTYPE r [<!--x--><?y z?>]><r/>"),
        "<!DOCTYPE r \"\" \"\">\n<{} r>"
    );
    // A stylesheet instruction is an ordinary one.
    let doc = parse("<?xml-stylesheet href='a.css' type='text/css'?><r/>");
    let pi = doc
        .processing_instruction(doc.first_child(doc.root()).unwrap())
        .unwrap();
    assert_eq!(
        (&*pi.target, &*pi.data),
        ("xml-stylesheet", "href='a.css' type='text/css'")
    );
    // Unlike in HTML, `<!--->` does not end a comment.
    assert_eq!(tree("<!--->--><r/>"), "<!--->-->\n<{} r>");
    for bad in [
        "<!-- a -- b --><r/>",
        "<!-- a ---><r/>",
        "<!---><r/>",
        "<!-- a<r/>",
        "<r><!- a --></r>",
        "<? a?><r/>",
        "<?a<r/>",
        "<?a b><r/>",
        "<?a?b?><r/>",
        "<?1a?><r/>",
        "<r><?xml version='1.0'?></r>",
        "<?XML a?><r/>",
        "<?xMl?><r/>",
        " <?xml version='1.0'?><r/>",
        "<!-- c --><?xml version='1.0'?><r/>",
    ] {
        assert!(parse_document(bad).is_err(), "accepted: {bad}");
    }
}

#[test]
fn xml_declaration() {
    for good in [
        "<?xml version='1.0'?><a/>",
        "<?xml version=\"1.0\" ?><a/>",
        "<?xml  version = '1.0'  encoding = 'UTF-8'  standalone = 'no' ?><a/>",
        "<?xml version='1.0' standalone='yes'?><a/>",
        "<?xml version='1.0' encoding='x-A.b_c-1'?><a/>",
        // A 1.x document is read as 1.0.
        "<?xml version='1.1'?><a/>",
        "<?xml version='1.99'?><a/>",
        "\u{FEFF}<?xml version='1.0'?><a/>",
        "\u{FEFF}<a/>",
        "<?xml\nversion='1.0'\n?>\n<a/>",
    ] {
        parse(good);
    }
    for bad in [
        "<?xml?><a/>",
        "<?xml ?><a/>",
        "<?xml encoding='UTF-8'?><a/>",
        "<?xml version='1.0' standalone='yes' encoding='UTF-8'?><a/>",
        "<?xml version='1.0' version='1.0'?><a/>",
        "<?xml version='2.0'?><a/>",
        "<?xml version='1.'?><a/>",
        "<?xml version='1.0a'?><a/>",
        "<?xml version=''?><a/>",
        "<?xml version=1.0?><a/>",
        "<?xml version='1.0\"?><a/>",
        "<?xml version='1.0'encoding='UTF-8'?><a/>",
        "<?xml version='1.0' encoding=''?><a/>",
        "<?xml version='1.0' encoding='8bit'?><a/>",
        "<?xml version='1.0' encoding='a b'?><a/>",
        "<?xml version='1.0' standalone='true'?><a/>",
        "<?xml version='1.0' other='x'?><a/>",
        "<?xml version='1.0'><a/>",
        "<?xml version='1.0' ? ><a/>",
        "<?xml version='1.0'",
        "<?XML version='1.0'?><a/>",
        "\u{FEFF}\u{FEFF}<a/>",
    ] {
        assert!(parse_document(bad).is_err(), "accepted: {bad}");
    }
}

#[test]
fn one_root_element() {
    for bad in [
        "",
        " ",
        "<!-- only -->",
        "<?only?>",
        "text",
        "text<a/>",
        "<a/>text",
        "<a/><b/>",
        "<a></a><a></a>",
        "<a>",
        "<a><b></a>",
        "<a></b>",
        "</a>",
        "<a></a></a>",
        "<a/",
        "<a",
        "<",
        "<a></a",
        "<a></ a>",
        "< a/>",
        "<a></a b='1'>",
        "<1/>",
        "<-a/>",
        "<a/>&#32;",
        "<a/><![CDATA[]]>",
    ] {
        assert!(parse_document(bad).is_err(), "accepted: {bad:?}");
    }
    for good in [
        "<a/>",
        "<a></a>",
        " \n<a/>\n ",
        "<a ></a >",
        "<a\n/>",
        "<é\u{300}.-·/>",
        "<_/>",
    ] {
        parse(good);
    }
}

#[test]
fn error_positions() {
    assert_eq!(at("<a>\n  <b>\n</a>"), (3, 1));
    assert_eq!(at("<a b='1' b='2'/>"), (1, 10));
    assert_eq!(at("<a>x & y</a>"), (1, 6));
    assert_eq!(at("<a>é\u{1F600}\u{0}</a>"), (1, 6));
    assert_eq!(at("<a>\n<b c=\"<\"/></a>"), (2, 7));
    assert_eq!(at("<a/>\n\n x"), (3, 2));
    assert_eq!(at(""), (1, 1));
    assert_eq!(at("<a>"), (1, 4));
    assert_eq!(at("\u{FEFF}<a>&x;</a>"), (1, 5));
    // An error inside an entity is reported where the entity is used.
    assert_eq!(
        at("<!DOCTYPE a [<!ENTITY e '<b>'>]>\n<a>\n  &e;</a>"),
        (3, 3)
    );
    assert_eq!(
        at("<!DOCTYPE a [<!ENTITY e '&f;'><!ENTITY f '&#38;'>]>\n<a>12&e;</a>"),
        (2, 6)
    );
    assert_eq!(
        at("<!DOCTYPE a [\n<!ENTITY % p '<!ELEMENT'>\n  %p;\n]><a/>"),
        (3, 3)
    );
    let e = error("<a><b></a>");
    assert_eq!(
        e.to_string(),
        "1:7: end tag </a> does not match start tag <b>"
    );
    assert_eq!(e.message, "end tag </a> does not match start tag <b>");
}

#[test]
fn the_tree_up_to_the_error() {
    let parsed = parse_document_with(
        "<!-- c --><a x='1'><b>text</b><c><d/>more &amp; <e></c></a>",
        &ParseOptions::default(),
    );
    let error = parsed.error.expect("an error");
    assert_eq!((error.line, error.column), (1, 52));
    assert_eq!(
        support::comparable(&parsed.document).join("\n"),
        "<!-- c -->\n<{} a>\n  @x=\"1\"\n  <{} b>\n    \"text\"\n  <{} c>\n    <{} d>\n    \"more & \"\n    <{} e>"
    );
    // Nothing at all is still a document.
    let parsed = parse_document_with("", &ParseOptions::default());
    assert!(parsed.error.is_some());
    assert_eq!(parsed.document.first_child(parsed.document.root()), None);
}

#[test]
fn template_contents() {
    let doc = parse(&format!(
        "<html xmlns='{XHTML}'><template id='t'><p>in</p>text<template><b/></template></template>\
         <template/><t:template xmlns:t='urn:t'><i/></t:template></html>"
    ));
    let html = root_element(&doc);
    let children: Vec<NodeId> = doc.children(html).collect();
    let [template, empty, other] = children[..] else {
        panic!("three children expected");
    };
    // The children of an HTML template go to its contents.
    assert_eq!(doc.first_child(template), None);
    let contents = doc.template_contents(template).expect("contents");
    assert_eq!(doc.kind(contents), NodeKind::DocumentFragment);
    assert_eq!(
        doc.inner_html(template),
        "<p>in</p>text<template><b></b></template>"
    );
    let inner = doc.last_child(contents).unwrap();
    assert!(doc.template_contents(inner).is_some());
    assert_eq!(doc.first_child(inner), None);
    // An empty-element tag has nothing to redirect.
    assert_eq!(doc.template_contents(empty), None);
    // An element called template in another namespace is nothing special.
    assert_eq!(doc.template_contents(other), None);
    assert!(doc.first_child(other).is_some());
}

#[test]
fn limits() {
    // "Billion laughs": ten entities, each ten of the one before.
    let mut dtd = String::from("<!DOCTYPE a [<!ENTITY e0 'ha'>");
    for i in 1..=10 {
        let refs = format!("&e{};", i - 1).repeat(10);
        dtd.push_str(&format!("<!ENTITY e{i} '{refs}'>"));
    }
    dtd.push_str("]>");
    let bomb = format!("{dtd}<a>&e10;</a>");
    let started = std::time::Instant::now();
    let e = error(&bomb);
    assert_eq!(
        (e.line, e.column),
        (1, bomb.find("&e10;").unwrap() as u32 + 1)
    );
    assert!(e.message.contains("expands entities"), "{}", e.message);
    assert!(started.elapsed().as_secs() < 20);
    // The same in an attribute value, and through parameter entities.
    assert!(parse_document(&format!("{dtd}<a b='&e10;'/>")).is_err());
    let mut pes = String::from("<!DOCTYPE a [<!ENTITY % p0 '<!--ha-->'>");
    for i in 1..=10 {
        let refs = format!("&#37;p{};", i - 1).repeat(10);
        pes.push_str(&format!("<!ENTITY % p{i} '{refs}'>"));
    }
    assert!(parse_document(&format!("{pes}%p10;]><a/>")).is_err());
    // A smaller one is fine, and the limit is a setting.
    let small = format!("{dtd}<a>&e4;</a>");
    assert_eq!(root_text(&small).len(), 20_000);
    let tight = ParseOptions {
        max_entity_expansion: 1000,
        ..ParseOptions::default()
    };
    assert!(parse_document_with(&small, &tight).error.is_some());
    // Quadratic growth through attribute defaults is charged as well.
    let mut defaults = String::from("<!DOCTYPE a [<!ATTLIST b");
    for i in 0..2000 {
        defaults.push_str(&format!(" a{i} CDATA '{}'", "v".repeat(100)));
    }
    defaults.push_str(">]><a>");
    defaults.push_str(&"<b/>".repeat(2000));
    defaults.push_str("</a>");
    assert!(parse_document(&defaults).is_err());

    // Entities nested deeper than the limit.
    let mut chain = String::from("<!DOCTYPE a [<!ENTITY e0 'x'>");
    for i in 1..=40 {
        chain.push_str(&format!("<!ENTITY e{i} '&e{};'>", i - 1));
    }
    chain.push_str("]>");
    assert_eq!(root_text(&format!("{chain}<a>&e31;</a>")), "x");
    assert!(parse_document(&format!("{chain}<a>&e33;</a>")).is_err());
    assert!(parse_document(&format!("{chain}<a b='&e40;'/>")).is_err());

    // Element depth: unlimited unless asked.
    let deep = format!("{}{}", "<a>".repeat(1000), "</a>".repeat(1000));
    parse(&deep);
    let limited = ParseOptions {
        max_element_depth: 999,
        ..ParseOptions::default()
    };
    assert!(parse_document_with(&deep, &limited).error.is_some());
    let limited = ParseOptions {
        max_element_depth: 1000,
        ..ParseOptions::default()
    };
    assert!(parse_document_with(&deep, &limited).error.is_none());
}

#[test]
fn many_attributes() {
    // More than the small-list path of the uniqueness check, with and
    // without a repeat, and with attribute defaults.
    let attributes: String = (0..500).map(|i| format!(" a{i}='{i}'")).collect();
    let doc = parse(&format!("<a{attributes}/>"));
    assert_eq!(doc.attributes(root_element(&doc)).len(), 500);
    assert!(parse_document(&format!("<a{attributes} a250='again'/>")).is_err());
    let e = error(&format!("<a{attributes} a499='again'/>"));
    assert!(e.message.contains("a499"), "{}", e.message);
    assert_eq!(e.column as usize, 4 + attributes.len());
    let declared: String = (0..500)
        .map(|i| format!(" d{i} CDATA 'v{i}' a{i} NMTOKEN #IMPLIED"))
        .collect();
    let doc = parse(&format!(
        "<!DOCTYPE a [<!ATTLIST a{declared}>]><a{attributes}/>"
    ));
    let root = root_element(&doc);
    assert_eq!(doc.attributes(root).len(), 1000);
    assert_eq!(
        doc.attribute(root, doc.lookup_atom("d499").unwrap()),
        Some("v499")
    );
    assert_eq!(
        doc.attribute(root, doc.lookup_atom("a7").unwrap()),
        Some("7")
    );
}

/// The HTML standard states the XHTML entity rule as a DTD (a `data:` URL
/// in its section "Parsing XML documents") that the listed public
/// identifiers stand for. This parser does not read that DTD: it looks the
/// names up in the HTML parser's table. With `FEATHER_XML_ENTITIES_DTD`
/// naming a file that holds the standard's DTD, this checks that the two
/// are the same thing: every entity the DTD declares gives the same text
/// and the same attribute value either way.
#[test]
fn html_entities_match_the_standards_dtd() {
    let Some(path) = std::env::var_os("FEATHER_XML_ENTITIES_DTD") else {
        eprintln!("skipped: FEATHER_XML_ENTITIES_DTD is not set");
        return;
    };
    let dtd = std::fs::read_to_string(&path).expect("the DTD");
    let names: Vec<&str> = dtd
        .split("<!ENTITY ")
        .skip(1)
        .filter_map(|declaration| declaration.split_whitespace().next())
        .collect();
    assert_eq!(names.len(), 2125);
    let body: String = names
        .iter()
        .map(|name| format!("<e a='&{name};'>&{name};</e>\n"))
        .collect();
    let declared = parse(&format!("<!DOCTYPE r [{dtd}]><r>{body}</r>"));
    let built_in = parse(&format!("{STRICT}<r>{body}</r>"));
    let (declared, built_in) = (
        support::canonical_form(&declared),
        support::canonical_form(&built_in),
    );
    for (i, (a, b)) in declared.lines().zip(built_in.lines()).enumerate() {
        assert_eq!(a, b, "&{};", names.get(i).unwrap_or(&"?"));
    }
    assert_eq!(declared, built_in);
}

/// The tree numbers the (namespace, prefix) pairs of attributes with 16
/// bits. A document with more pairs than that still parses; the attributes
/// beyond keep their qualified names and lose their namespaces.
#[test]
fn more_prefixes_than_the_tree_can_number() {
    const N: usize = 70_000;
    let declarations: String = (0..N).map(|i| format!(" xmlns:p{i}='urn:{i}'")).collect();
    let attributes: String = (0..N).map(|i| format!(" p{i}:x='{i}'")).collect();
    let doc = parse(&format!("<a{declarations}{attributes}/>"));
    let attrs = doc.attributes(root_element(&doc));
    assert_eq!(attrs.len(), 2 * N);
    let read = |i: usize| {
        let a = &attrs[N + i];
        (
            doc.attr_prefix(a),
            doc.attr_namespace_uri(a),
            doc.atom_str(a.name),
            doc.attr_value(a),
        )
    };
    assert_eq!(read(0), (Some("p0"), Some("urn:0"), "x", "0"));
    assert_eq!(
        read(65_534),
        (Some("p65534"), Some("urn:65534"), "x", "65534")
    );
    assert_eq!(read(65_535), (None, None, "p65535:x", "65535"));
    assert_eq!(read(N - 1), (None, None, "p69999:x", "69999"));
    assert!(support::canonical_form(&doc).contains(" p69999:x=\"69999\""));
}
