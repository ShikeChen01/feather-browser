# feather-xml

Parses XML and XHTML documents into the same `feather_dom::Document` tree that the HTML parser builds, rejecting any well-formedness error. In the engine pipeline ([`docs/ARCHITECTURE.md`](../../docs/ARCHITECTURE.md)), `crates/viewer` routes responses with XML media types (such as `application/xhtml+xml` and `.xht` test pages) here instead of `crates/html`, right after `crates/encoding` decodes the bytes.

The XML parser of the Feather engine: XML 1.0 (Fifth Edition) with Namespaces
in XML 1.0 (Third Edition), non-validating, written from the two
recommendations and producing a `feather_dom::Document`. It is what the
engine reads XHTML pages with (`.xht`, `application/xhtml+xml`).

No XML crate is used. The library depends on `feather-dom`, on `feather-html`
(for one thing: the table of HTML named character references), and on `std`.
The crate is `#![forbid(unsafe_code)]`.

## Scores

### W3C XML Conformance Test Suite (xmlts20130923)

A non-validating parser must accept the `valid` and the `invalid` documents
(an invalid document is well-formed) and reject the `not-wf` ones.

| Collection | Passed | Of | valid | invalid | not-wf | Left out |
|---|---|---|---|---|---|---|
| xmltest (James Clark) | 299 | 299 | 118/118 | 0/0 | 181/181 | 66 |
| sun | 101 | 101 | 14/14 | 37/37 | 50/50 | 58 |
| oasis (OASIS/NIST) | 323 | 323 | 33/33 | 54/54 | 236/236 | 25 |
| ibm | 527 | 527 | 104/104 | 34/34 | 389/389 | 609 |
| eduni (University of Edinburgh) | 477 | 477 | 332/332 | 50/50 | 95/95 | 88 |
| japanese (Fuji Xerox) | 0 | 0 | 0/0 | 0/0 | 0/0 | 12 |
| **Total** | **1,727** | **1,727** | 601/601 | 175/175 | 951/951 | 858 |

The catalogue has 2,585 tests. The 858 left out of the total:

| Why | xmltest | sun | oasis | ibm | eduni | japanese | All |
|---|---|---|---|---|---|---|---|
| The catalogue says the result depends on external entities (`ENTITIES` is not `none`); this parser never reads one | 64 | 57 | 24 | 93 | 15 | 12 | 265 |
| For XML 1.1 or Namespaces 1.1 | 0 | 0 | 0 | 208 | 66 | 0 | 274 |
| For editions 1 to 4 of XML 1.0 only (the older definition of names; the Fifth Edition makes these documents well-formed) | 2 | 0 | 0 | 307 | 1 | 0 | 310 |
| `TYPE="error"`: an error a processor may report or not | 0 | 1 | 1 | 1 | 6 | 0 | 9 |

So all twelve tests of the japanese collection are left out: each one needs
an external parameter entity.

Three further figures, none of them in the total:

* The 265 external-entity tests were run anyway. Of the 181 documents to be
  accepted, 181 are (the references to what was not read are skipped). Of
  the 66 to be rejected, 7 are. I did not go through the other 59 one by
  one; a document whose error is inside an entity that is not read cannot
  be rejected.
* 262 of the accepted documents come with an expected output in canonical
  form. The parser's tree gives exactly that output for 261. The other one
  (`ibm-valid-P29-ibm29v01`) expects a processing instruction that stands in
  the internal subset, which this parser checks and does not put in the tree.
* With `ParseOptions::strict_entities` (what browsers do, see below) the
  total is 1,726 of 1,727: `rmt-e3e-13`, which tests the rule the option
  turns off, is rejected.

Tests are run the way the catalogue says: with namespace processing unless
`NAMESPACE="no"`, and decoded first by the harness, which treats an encoding
it cannot honour as XML does (a fatal error). A test passes on the outcome
alone, so the 951 rejection messages were also read against the tests'
descriptions, to see that each document is rejected for the reason its test
is about (`--rejections` prints that list).

### The `.xht` pages of the CSS 2 reference tests

`engine/conformance/wpt-css2/css/CSS2` holds 10,501 `.xht` files (tests,
references and support pages).

| | Pages | |
|---|---|---|
| Parse without error | 10,501 of 10,501 | 100% |
| Same tree as `feather_html::parse_document` builds from the same text | 7,387 of 10,501 | 70.35% |

No page is rejected, and none should be: no page is deliberately malformed.
expat, an independent parser, also finds all of them well-formed (all but
one that it cannot decode). Three pages declare `iso-8859-15` and one
`shift-JIS` (it is all ASCII); the harness decodes those itself.

Trees are compared node by node: document type, comments, processing
instructions, elements with namespace and local name, attributes by
qualified name and value, text. Text nodes of white space only are ignored,
and so is the comment the HTML parser makes of an XML declaration
(`<!--?xml version="1.0"?-->`, in 153 pages). The 3,114 pages that differ,
by the cause of the first difference:

| Pages | Cause |
|---|---|
| 2,169 | **CDATA section in `<style>` or `<script>`.** XML: the section's content is the text. HTML: these are raw text elements, so `<![CDATA[` and `]]>` are part of the style sheet |
| 605 | **Implied `<tbody>`.** HTML wraps `<tr>` children of a `<table>` in one; XML builds what is written |
| 107 | **Character or entity reference in `<style>` or `<script>`** (`&gt;`). Decoded in XML, literal in HTML |
| 99 | **Attribute value normalisation.** A line break or tab in an attribute value is a space in XML (3.3.3) and itself in HTML |
| 42 | **Prefixed element** (`<svg:svg xmlns:svg="...">`). XML: element `svg` in the SVG namespace. HTML: an HTML element named `svg:svg` |
| 35 | **Implied `<colgroup>`** around `<col>` |
| 20 | **White space after `</body>`.** HTML appends it to the body's last text node; in XML it is a child of `<html>` |
| 16 | **Empty-element tag on a non-void element** (`<span />`, `<div/>`). Closed in XML; in HTML the slash is ignored and the element stays open |
| 7 | **Text directly inside a table.** HTML moves it in front of the table (foster parenting); XML leaves it where it is |
| 4 | **Newline right after `<pre>` or `<textarea>`.** Dropped by HTML, kept by XML |
| 3 | **Markup inside `<iframe>` or `<noframes>`.** Elements in XML, text in HTML |
| 2 | **Reference to a C1 control character** (`&#x80;`). HTML maps it through windows-1252 (`€`); XML takes the number as written |
| 1 | **CDATA section in ordinary content.** Text in XML, a comment (`<!--[CDATA[E]]-->`) in HTML |
| 1 | **DOCTYPE name.** `<!DOCTYPE HTML>`: HTML lower-cases the name |
| 1 | **Comment in `<style>`.** A comment node in XML, part of the style sheet in HTML |
| 1 | **No `<head>` in the source.** HTML supplies one |
| 1 | **Text in `<head>` after `</style>`.** HTML ends the head and opens `<body>` for it; XML leaves it in `<head>` |

Each cause is the two languages disagreeing, not one of the parsers being
wrong. The causes are assigned by a classifier (`classify` in
`tests/support/mod.rs`) from the two lines that differ; I read examples of
every cause, not every page, and none of the 3,114 falls into its catch-all
groups. A page counts once, under its first difference, so the rows say how
often a cause is the first one, not how often it occurs. The first two matter to
whoever renders these tests: a page read as HTML would get `<![CDATA[` in
its style sheet and a `tbody` the test did not write.

With `strict_entities` the same 10,501 pages parse: none of them depends on
an undeclared entity being skipped.

### Running

From `engine/`:

```text
cargo run -p feather-xml --example conformance --release --target-dir target/xml
cargo run -p feather-xml --example conformance --release --target-dir target/xml -- --failures
```

prints the per-collection lines, the page counts and the table of causes.
`--failures` adds every failing suite test, every page that does not parse,
and examples of each cause (`--examples N` for N of them per cause).
`--suite` or `--pages` runs one half, `--rejections` lists every rejected
suite document with the parser's message next to the test's description, and
`--strict-entities` runs everything with that option.

```text
cargo test -p feather-xml --target-dir target/xml
```

runs the same as tests (`tests/conformance.rs` asserts the numbers above,
except the agreement with the HTML parser, which is held to a floor and to
having no unexplained difference), plus `tests/parsing.rs` and
`tests/robustness.rs`. A test whose data is not there passes with a note.

### Where the suite comes from

`https://www.w3.org/XML/Test/xmlts20130923.tar.gz`, the latest release
listed on `https://www.w3.org/XML/Test/` (641,522 bytes, SHA-256
`9b61db9f5dbffa545f4b8d78422167083a8568c59bd1129f94138f936cf6fc1f`). I did
not find a git mirror maintained by the W3C.

It is pinned in `conformance/suites.json` by that checksum and fetched with
the other suites:

```text
node conformance/fetch.mjs        # unpacks it into conformance/xmlconf/xmlconf
```

The harness looks for `xmlconf.xml` in `conformance/xmlconf`, then
`conformance/xmlconf/xmlconf`, then `target/xmlconf/xmlconf`;
`FEATHER_XMLCONF` names another directory. `FEATHER_CSS2` does the same for
the pages. The catalogue is read with this parser. Its master file pulls
the collections in as external entities, which this parser does not read, so
the harness parses each collection's catalogue file itself. (One entry of
the master file carries a wrong `xml:base`; taking each test's `URI`
relative to its own catalogue file avoids it.)

## API

```rust
pub fn parse_document(input: &str) -> Result<Document, XmlError>;
pub fn parse_document_with(input: &str, options: &ParseOptions) -> Parsed;

pub struct XmlError { pub line: u32, pub column: u32, pub message: String }
pub struct Parsed { pub document: Document, pub error: Option<XmlError> }

pub struct ParseOptions {
    pub namespaces: bool,             // true
    pub strict_entities: bool,        // false
    pub max_entity_expansion: usize,  // 10,000,000 bytes
    pub max_entity_depth: usize,      // 32 (at most 64)
    pub max_element_depth: usize,     // usize::MAX
}

pub fn detect_encoding(bytes: &[u8]) -> Option<&str>;
pub fn encoding_declaration_conflicts(bytes: &[u8]) -> bool;
```

`parse_document` is all-or-nothing, as XML is: the first well-formedness
error is fatal. `parse_document_with` returns the tree built up to the error
next to the error, for a browser that shows both. `XmlError` implements
`Display` (`3:14: end tag </p> does not match start tag <br>`) and `Error`.
Lines and columns count from 1; a column is a character, not a byte; CR LF
is one line end. An error inside the replacement text of an entity is
reported at the reference in the document.

The input is the decoded document. A U+FEFF at its start is skipped, so the
caller may leave the byte-order mark in or take it out. (A document with two
marks is not well-formed. The parser sees that only if the first one was
left in.)

The XML declaration is checked, and its `encoding` is not acted on: decoding
is the loader's job, and `detect_encoding` tells it what the document says
about itself. It returns `UTF-8`, `UTF-16BE`, `UTF-16LE`, `UTF-32BE` or `UTF-32LE` for a
byte-order mark or for a document that starts with `<?` or `<` in one of the
wide forms (XML 1.0, Appendix F), otherwise the `encoding` label as written,
otherwise `None` (UTF-8, unless HTTP says otherwise). A byte-order mark wins
over the declaration, as in browsers. XML calls that contradiction a fatal
error, and `encoding_declaration_conflicts` is there for a loader that wants
to say so.

### The tree

* The children of the document node, in document order: the `DocumentType`
  (name, public and system identifier), comments, processing instructions,
  and the root element. The XML declaration is not a node. Quirks mode
  stays `NoQuirks`.
* Text is kept as written, white space included; a CDATA section is text
  (the DOM has no CDATA node kind) and merges with the text around it.
* Namespace declarations (`xmlns`, `xmlns:p`) stay on the element as
  attributes in the `xmlns` namespace, as the DOM has them. Specified
  attributes come first, in source order; then the defaults the DTD
  supplies, in declaration order.
* The children of an HTML `template` element go into its contents fragment
  (`Document::template_contents`), as the HTML standard asks of an XML
  parser.

### Namespaces in the tree

Elements in the XHTML, SVG and MathML namespaces are created with
`feather_dom::Namespace::{Html, Svg, MathMl}` and are indistinguishable from
those the HTML parser makes, except that names keep their case (`<DIV>` in
the XHTML namespace is an element `DIV`, not `div`) and a prefix is
remembered. Attributes in the XLink, XML and `xmlns` namespaces likewise use
the existing `AttrNamespace` values.

`feather_dom::Namespace` is a closed three-variant enum that the HTML tree
builder matches exhaustively, and the task ruled out changing `feather-html`,
so an element in **any other namespace, or in none**, is recorded on the
side. `feather-dom` gained (additions only):

```rust
doc.create_element_ns(namespace_uri, prefix, local) -> NodeId   // "" for none
doc.known_namespace(id) -> Option<Namespace>   // None: not XHTML, SVG or MathML
doc.namespace_uri(id) -> Option<&str>          // None: in no namespace
doc.element_prefix(id) -> Option<&str>
doc.push_attribute_ns(id, namespace_uri, prefix, local, value)
doc.attr_namespace_uri(&attr) -> Option<&str> / doc.attr_prefix(&attr) -> Option<&str>
Namespace::from_uri(uri) -> Option<Namespace>
AttrNamespace::Other, AttrPrefix::Other        // the answer is in the two functions above
```

`is_element` and `is_html_element` are false for such an element whatever
its name, and `to_test_format` / `outer_html` print it truthfully. **The one
thing that is not truthful is `element_name(id).ns`**, which has to hold some
`Namespace` and holds `MathMl` as a placeholder; code that reads that field
directly must ask `known_namespace` first. The clean fix is two more
`Namespace` variants (none, other) and three more match arms in
`crates/html/src/tree_builder.rs`.

## What is implemented

* **Documents** (production 1): prolog, exactly one root element, trailing
  comments and processing instructions; nothing else outside the root.
* **XML declaration**: `version` (`1.0`, and any `1.x` read as 1.0, as the
  Fifth Edition says), `encoding` (syntax checked), `standalone`; in that
  order, only at the very start.
* **Characters**: every character is checked against `Char`; names against
  the Fifth Edition's `NameStartChar` and `NameChar`.
* **Line ends**: CR LF and CR become LF before anything else (2.11).
* **Elements and attributes**: start, end and empty-element tags; end tag
  must match; no attribute twice; no `<` in a value, directly or out of an
  entity; `&` only as a reference.
* **Attribute value normalisation** (3.3.3): white space to spaces, character
  references kept as they are, entity text normalised recursively; and for
  an attribute the DTD declares with a type other than `CDATA`, leading,
  trailing and repeated spaces removed.
* **References**: decimal and hexadecimal character references (to a `Char`
  only); the five predefined entities; internal general entities, in content
  and in attribute values, with their replacement text parsed as content of
  its own (an element cannot start in an entity and end outside it).
  Recursion is an error.
* **CDATA sections, comments** (no `--` inside), **processing instructions**
  (target not `xml` in any case; no colon with namespaces on). `]]>` in
  text is an error.
* **DOCTYPE declaration**: name, external identifier, internal subset. The
  subset's declarations are parsed in full and checked: `<!ELEMENT>` with
  its content model, `<!ATTLIST>` with types, enumerations and defaults,
  `<!ENTITY>` (general and parameter, internal, external, unparsed),
  `<!NOTATION>`, comments, processing instructions.
  * Internal general entities and attribute defaults are **honoured**; the
    first declaration of a name wins.
  * **Parameter entities**: a reference between declarations includes the
    entity's replacement text, which is parsed as declarations (conditional
    sections `INCLUDE` and `IGNORE` are allowed there, as in an external
    entity). A reference inside a declaration is the error it is in the
    internal subset. Character references in an entity's literal value are
    resolved when it is declared, and so are parameter-entity references
    where they are allowed (in a declaration that itself comes out of a
    parameter entity).
  * **What a non-validating processor must stop doing** (5.1): after a
    reference to a parameter entity that is not read (external, or not
    declared), later entity and attribute-list declarations are checked and
    no longer used, unless the document says `standalone="yes"`.
* **Well-formedness constraints**: Element Type Match, Unique Att Spec, No
  External Entity References, No `<` in Attribute Values, Legal Character,
  Entity Declared, Parsed Entity, No Recursion, PEs in Internal Subset, PE
  Between Declarations (as far as it applies without external entities).
* **Entity Declared**, precisely: a reference to an undeclared entity is an
  error if the document has no external subset and no parameter-entity
  references, or says `standalone="yes"`; otherwise it is skipped, because
  the declaration may be where this parser does not look. Chromium and
  Firefox do not make that distinction (they never read an external subset
  either, and report the error); `strict_entities` does as they do.
* **Namespaces**: prefix declarations and scopes, the default namespace
  (elements only), undeclaring the default (`xmlns=""`), the reserved `xml`
  and `xmlns` prefixes and namespace names, unbound prefixes, names that are
  not QNames, two attributes with one expanded name, colons in entity,
  notation and processing-instruction names. Declarations that come from
  attribute defaults count. `namespaces: false` turns all of it off: names
  are then just names, in no namespace.
* **The XHTML entity rule** of the HTML standard: when the DOCTYPE has one of
  the eleven listed public identifiers (XHTML 1.0 Strict, Transitional and
  Frameset, XHTML 1.1, XHTML Basic 1.0, the two XHTML plus MathML ones,
  MathML 2.0, XHTML Mobile 1.0, 1.1 and 1.2), the 2,125 HTML named character
  references are entities. They are looked up through
  `feather_html::named_character_reference` (a new public accessor to that
  crate's table: nothing is copied), exact names only, after the document's
  own declarations. The standard states the rule as a DTD; that every name
  gives the same text and the same attribute value through this parser's
  rule as through the standard's DTD is what
  `html_entities_match_the_standards_dtd` checks when it is given the DTD
  (`FEATHER_XML_ENTITIES_DTD=<file>`; it passed on the DTD of the standard
  as fetched on 2026-11-24).
* **Limits**: text made out of entity references and attribute defaults is
  counted, and parsing stops with an error beyond `max_entity_expansion`
  (10 MB by default), which bounds a "billion laughs" document in time and
  in memory, in content, in attribute values, through defaults and through
  parameter entities. Entity references nest at most `max_entity_depth`
  deep (32 by default, never more than 64: following a reference is the one
  place where the parser recurses). Elements nest as deep as memory allows;
  `max_element_depth` is there for callers who walk the tree recursively.

## How it was checked

* **The suite and the pages**, above.
* **Against expat.** `examples/canonical.rs` prints the canonical form of
  every document, with qualified names or with names expanded to
  `{namespace}local`; the same form was produced with Python's `pyexpat`
  and compared. Of the 10,501 pages, 10,499 are identical in both forms.
  The other two are the page expat cannot decode and a page with `&nbsp;` in
  an attribute value, which that script cannot supply. Of the suite's 3,078
  `.xml` files, the two parsers both accept 1,321, and 1,320 of those are
  identical; the other is the example of Appendix D (`sun/valid/pe02.xml`),
  where expat as configured does not expand a parameter entity and the
  suite's expected output is this parser's. The files only one of them
  accepts are all explained by expat implementing the Fourth Edition's
  names, by XML 1.1 documents, and by three documents the suite itself says
  to reject or allows to be rejected.
* **Robustness** (`tests/robustness.rs`): no panic, under four settings of
  the options (the default, namespaces off, strict entities, small limits),
  on every file of the suite decoded three ways; on prefixes of those files
  and of the pages; on pseudo-random strings (markup pieces
  in any order, documents with pieces inserted, removed and repeated, and
  arbitrary characters); on elements, templates, content models and
  conditional sections nested 50,000 to 500,000 deep; on entity chains
  deeper than the limit, run on a 256 KiB stack; on documents built to
  expand to a gigabyte; and on inputs 200,000 items long in each dimension
  that could be quadratic. Beyond not panicking the tests check that the
  options which only add errors only add errors, that an error's line is
  inside the text, and that a prefix of a well-formed document is accepted
  only if it has the whole root element. `cargo test` samples the prefixes
  (640,000 of them); with `FEATHER_XML_EXHAUSTIVE=1` and `--release` it cuts
  every page at every character and every suite file up to 64 KiB at every
  character, and tries 400,000 random strings. That run (14,415,903
  prefixes of pages, 899,832 of suite files, six minutes) passed on the
  code as delivered.

## What is missing

* **External entities and the external subset are never read.** A reference
  to an external general entity is skipped in content and is an error in an
  attribute value (as XML has it). What only the external DTD declares is
  unknown: its entities (other than through the XHTML rule above) and its
  attribute defaults (`<a shape="rect">` of the XHTML DTDs, say; browsers
  do not supply those either).
* **No validation**: content models, attribute types, IDs, required
  attributes and the other validity constraints are parsed for
  well-formedness and otherwise ignored.
* **XML 1.1 and Namespaces 1.1** are not implemented. A document that says
  `version="1.1"` is read by the 1.0 rules, so `xmlns:p=""` is an error.
* **Not incremental.** The whole document is a `&str`; there is no parsing
  as bytes arrive, no pausing for scripts, and no fragment parsing (the XML
  `innerHTML`).
* **The tree is less than a DOM in three places**: comments and processing
  instructions inside the DOCTYPE declaration are checked and dropped
  (as far as I know Chromium keeps the processing instructions and Firefox
  does not); notations and unparsed entities are checked and dropped; CDATA
  sections become text.
* **Nothing is done with** `xml:space`, `xml:base`, `xml:id` or the
  `<?xml-stylesheet?>` instruction: they are ordinary attributes and an
  ordinary node, for the layers above.
* **Elements outside the three known namespaces** carry a placeholder in
  `element_name().ns` (see "Namespaces in the tree"). `crates/style` reads
  that field: to ask whether an element is an HTML element, which the
  placeholder answers correctly, and to compare two elements' names, where
  same-named elements of two unknown namespaces would look alike. At most
  65,535 different (namespace, prefix) pairs can be recorded for attributes
  of one document; beyond that an attribute keeps its qualified name and
  loses its namespace.
* **Error positions** count a byte-order mark left in the input as a
  character, and count characters, not UTF-16 code units.
* **Speed**, measured once by `examples/speed.rs` on the 10,494 `.xht`
  pages of the CSS2 tests that are valid UTF-8 (14.4 MB): 63 ms, about
  230 MB/s and 6 microseconds a page, against 101 ms for the HTML parser on
  the same text. Nothing was profiled or tuned.
* **Not tested here**: what Chromium and Firefox do, which this file states
  in several places from knowledge of them, not from running them.

## Files

```text
src/lib.rs        the public API
src/parser.rs     documents, content, tags, references, attribute values, namespaces
src/dtd.rs        the DOCTYPE declaration and what it declares
src/chars.rs      character classes and scanning
src/encoding.rs   detect_encoding
tests/support/    the suite harness, the page comparison, the canonical form
tests/conformance.rs, parsing.rs, robustness.rs
examples/conformance.rs   the report
examples/canonical.rs     canonical forms, for comparing with another parser
```

Lines of Rust: 2,924 in `src/` (222 of them unit tests), 3,053 in `tests/`,
334 in `examples/`.
