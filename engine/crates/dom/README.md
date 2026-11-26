# feather-dom

Stores a parsed web page as a compact, arena-backed tree of elements, attributes, text, comments, doctypes, and processing instructions. In the engine pipeline ([`docs/ARCHITECTURE.md`](../../docs/ARCHITECTURE.md)), both `crates/html` and `crates/xml` build a `Document` here, and `crates/viewer`, `crates/style`, and `crates/layout` read it.

The document tree of the Feather engine: one arena per document, nodes
addressed by 32-bit ids, interned names. `std` only, `#![forbid(unsafe_code)]`.

`feather-html` builds these trees; this crate knows nothing about parsing.

## Sizes

| Type | `size_of` |
|---|---|
| `Node` | 32 bytes |
| `NodeId`, `Option<NodeId>` | 4 bytes |
| `Atom` | 4 bytes |
| `Attribute` | 16 bytes |

`tests::sizes` in `src/lib.rs` asserts them.

A node is five links (parent, first child, last child, previous sibling, next
sibling; 4 bytes each, `NodeId` wraps `NonZeroU32`) and 12 bytes of data:

* element: namespace, interned local name, and where its attributes are;
* text, comment: a span of the document's string buffer;
* doctype, processing instruction: an index into a side table (their data is
  three, respectively two, boxed strings; a document has few of them);
* document, document fragment: nothing.

No node owns a heap allocation in the common case, and there is no
`Rc`/`RefCell` anywhere: a `Document` is a handful of vectors.

## How the data is stored

* **Nodes**: `Vec<Node>`. Destroyed nodes go on a free list and their slots
  are reused.
* **Text, comment data, attribute values**: one `String` for the whole
  document. Appending to the text node that was written last (what a parser
  does all day) extends the buffer in place. A text node that grows after
  something else was written behind it moves to a `String` of its own, so
  growth never becomes quadratic.
* **Attributes**: one `Vec<Attribute>` for the whole document; an element
  holds a start and a 16-bit length. An attribute is 16 bytes: interned name,
  namespace, prefix, and the span of its value. An element whose list grows
  after another element's attributes were written, or beyond 65,534 entries,
  moves to a `Vec` of its own.
* **Names**: `Atom`. The 622 names every document uses (the element and
  attribute names of HTML, SVG and MathML that the standard or the parser
  mention, with the mixed-case SVG forms) are a table compiled into the
  program, sorted for binary search, each with a constant in
  `feather_dom::atom` so code can `match` on them. Any other name is interned
  per document: stored once in a buffer, found through an open-addressing
  table keyed with a random seed.
* **Template contents**: a side map from the `template` element to its
  contents fragment, so the other elements do not pay for the field.

Limits: 2^32 - 1 nodes, and 4 GiB for the shared string buffer (text beyond
that is dropped rather than wrapped). The string buffer is an arena: the text
of destroyed nodes is not reclaimed before the document is dropped.

## API

```rust
let mut doc = Document::new();          // holds the document node, doc.root()

// Creating (all detached)
doc.create_element(ns, atom) / create_text(&str) / create_comment(&str)
doc.create_doctype(name, public_id, system_id)
doc.create_processing_instruction(target, data) / create_fragment()
doc.clone_element_shallow(element) / clone_subtree(node)
doc.destroy_node(node) / destroy_subtree(node)

// Reading
doc.kind(id) -> NodeKind
doc.parent(id) / first_child(id) / last_child(id) / prev_sibling(id) / next_sibling(id)
doc.children(id) -> impl Iterator<Item = NodeId>
doc.element_name(id) -> Option<ElementName { ns, local }>
doc.is_element(id, ns, atom) / is_html_element(id, atom)
doc.text(id) / comment(id) / doctype(id) / processing_instruction(id)
doc.attributes(id) -> &[Attribute] / attr_value(&Attribute) / attribute(id, atom) / has_attribute(id, atom)
doc.template_contents(id)
doc.quirks_mode()

// Changing
doc.append_child(parent, child) / insert_before(parent, child, reference) / detach(id)
doc.reparent_children(from, to)             // "move all children"
doc.insert_text(parent, reference, data)    // merges with an adjacent text node
doc.append_to_text(text_node, data)
doc.push_attribute(element, ns, prefix, name, value) / set_attribute(element, name, value)
doc.set_template_contents(template, fragment) / set_quirks_mode(mode)

// Names
doc.intern(&str) -> Atom / lookup_atom(&str) -> Option<Atom> / atom_str(atom) -> &str

// Text out
doc.to_test_format(root)                    // the html5lib tree-construction dump
doc.inner_html(node) / outer_html(node)     // HTML serialization (13.3 of the standard)

// Measuring
doc.node_count() / heap_bytes()
```

Every function takes ids, and none panics on an id that is stale, of the
wrong kind, or from another document: readers return `None` or an empty
value, and a writer given a node of the wrong kind does nothing. (An id that
has no node in this document reads as a destroyed node; linking one into the
tree leaves a child that reads as empty.) An id is only meaningful for the
document that made it, and a destroyed node's id may be handed out again.
Inserting a node under one of its own descendants is not checked; the parser
never does it.

`to_test_format` prints the children of `root` the way the html5lib
tree-construction tests write them (namespace prefixes on foreign elements
and attributes, attributes sorted by UTF-16 code unit, `content` for template
contents, processing instructions as `<?target data?>`). `inner_html` and
`outer_html` follow the standard's fragment serialization algorithm,
including void elements, the raw text elements, and the escaping rules. All
three walk the tree with an explicit stack, as do `clone_subtree` and
`destroy_subtree`, so depth is bounded by memory and not by the call stack.
(The test format indents two spaces per level; on a tree 100,000 levels deep
its output alone is gigabytes. That is the format, not the walk.)

## Elements and attributes of XML documents

`Namespace` has three values because that is all the HTML parser can produce.
`feather-xml` meets elements in other namespaces and in none, and attributes
with any prefix. Those are recorded beside the nodes, in a map that stays
empty for an HTML document:

```rust
doc.create_element_ns(namespace_uri, prefix, local)   // "" for no namespace, no prefix
doc.known_namespace(id) -> Option<Namespace>          // None: not XHTML, SVG or MathML
doc.namespace_uri(id) -> Option<&str>                 // None: in no namespace
doc.element_prefix(id) -> Option<&str>
doc.push_attribute_ns(element, namespace_uri, prefix, local, value)
doc.attr_namespace_uri(&Attribute) -> Option<&str> / attr_prefix(&Attribute) -> Option<&str>
Namespace::from_uri(uri) -> Option<Namespace>
```

An element outside the three namespaces is never `is_element(..)` or
`is_html_element(..)`, whatever its name, and both serializers print it
truthfully (`<{uri} local>` in the test format, its qualified name in HTML).
Its `element_name().ns` is a placeholder (`MathMl`): ask `known_namespace`
before trusting that field. An attribute whose namespace or prefix is not one
of the enums' values has `AttrNamespace::Other` or `AttrPrefix::Other`, and
the two `attr_` functions give the strings. `Attribute` is still 16 bytes: the
(namespace, prefix) pair is a 16-bit index, so a document can record 65,535
different pairs, and an attribute beyond that keeps its qualified name as its
name and has no namespace.

## Files

```text
src/lib.rs          Document, nodes, tree operations
src/atom.rs         Atom and the per-document interner
src/atom_table.rs   the static names (generated)
src/serialize.rs    test format and HTML serialization
tools/gen_atoms.py  writes src/atom_table.rs
```

`python crates/dom/tools/gen_atoms.py` regenerates the table. Adding a name
shifts the numbers of the static atoms after it, which is harmless: nothing
stores them outside a running program.

## Tests

```text
cargo test -p feather-dom --target-dir target/html
```
