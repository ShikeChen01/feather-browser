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
* **Template contents & Shadow DOM**: template contents live in a side map,
  and Shadow DOM trees (`ShadowRoot` links, metadata, and manual `<slot>`
  assignments) live in a lazily allocated `Option<Box<ShadowStore>>` (8 bytes
  total per `Document`, 0 B/node on documents without shadow roots). A
  `ShadowRoot` is stored as a `NodeKind::DocumentFragment` node (matching
  WHATWG DOM `nodeType == 11`) so `NodeKind` stays unchanged and `Node` stays
  32 bytes.
* **Reclaimable arenas**: dead bytes in the shared string buffer, shared
  attribute vector, and side tables (`owned_text`, `owned_attrs`, `doctypes`,
  `pis`) are tracked accurately across node destruction and in-place mutations
  (`dead_bytes()`). `compact()` compacts all arenas in place while preserving
  every live `NodeId`, shadow root, tree order, and `mutation_epoch()`;
  `maybe_compact()` runs automatically in amortized O(1) when dead bytes cross
  the threshold (default 64 KiB, >= 50% dead, and amortized against
  `node_count()`).
* **Trimmed after parsing**: the arenas grow by doubling, so a freshly
  parsed document is about half unused capacity. `shrink_to_fit()` (what
  `compact()` does: reclaim dead bytes, then give back the unused capacity of
  the node, text and attribute arenas, the side tables, the id index and the
  name interner) is called once by `feather_html::parse_document_with`,
  `parse_document_scripted` and `feather_xml::parse_document_with` when they
  finish. Fragment parsing (`parse_fragment_into`, `innerHTML`) does not
  call it: it may run many times on a live document.

  Measured with the viewer's breakdown tool on the memory page set
  (2026-11-29, Rust bytes freed when the document is dropped, median of 3
  runs; `node tools/memory-breakdown.mjs --runs 3 --exe <memory_breakdown.exe>`):
  wikipedia-table 3,914 -> 2,670 KB, whatwg-parsing 4,168 -> 2,481 KB,
  novel-single-page 1,844 -> 1,196 KB, wikipedia-article 988 -> 768 KB,
  bbc-news 690 -> 413 KB; 12.9 -> 8.5 MB over the 12 pages. What is left
  above the contents is mostly the `id` index (a `Box<str>` copy of every
  id) and the interner's lookup table.
* **Incremental invalidation & lookups**: a monotonic `mutation_epoch()`, an
  out-of-line 1-bit-per-node dirty bitset (`take_dirty_nodes()`,
  `clear_dirty()`, toggleable via `enable_dirty_tracking(bool)`), an
  out-of-line connectivity bitset (`is_connected()`, shadow-including per
  WHATWG DOM §4.2.2), and a live `id` index for O(1) `element_by_id()` scoped
  strictly to the document light tree (shadow-tree IDs never leak into
  `element_by_id()`; use `shadow_root_element_by_id()` for scoped lookups).
  All kept outside `Node` so `Node` stays 32 bytes and `Document` stays
  `Send + Sync`.

Limits: 2^32 - 1 nodes, and 4 GiB for the shared string buffer (text beyond
that is dropped rather than wrapped).

## API

```rust
let mut doc = Document::new();          // holds the document node, doc.root()

// Creating (all detached)
doc.create_element(ns, atom) / create_text(&str) / create_comment(&str)
doc.create_doctype(name, public_id, system_id)
doc.create_processing_instruction(target, data) / create_fragment()
doc.create_document_node()   // a second document node (feather-runtime: one per extra document); not connected to root
doc.clone_element_shallow(element) / clone_subtree(node)
doc.destroy_node(node) / destroy_subtree(node)

// Reading & lookup
doc.kind(id) -> NodeKind
doc.parent(id) / first_child(id) / last_child(id) / prev_sibling(id) / next_sibling(id)
doc.children(id) -> impl Iterator<Item = NodeId>
doc.is_connected(id) -> bool
doc.element_by_id(id) -> Option<NodeId>     // connected elements only, tree-order first
doc.elements_by_tag_name(root, tag) -> Vec<NodeId>
doc.elements_by_class_name(root, classes) -> Vec<NodeId>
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
doc.append_to_text(text_node, data) / set_text(text_node, data) / set_comment(comment_node, data)
doc.push_attribute(element, ns, prefix, name, value)
doc.set_attribute(element, name, value) / remove_attribute(element, name)
doc.set_template_contents(template, fragment) / set_quirks_mode(mode)

// Invalidation & compaction
doc.mutation_epoch() -> u64
doc.enable_dirty_tracking(bool) / is_dirty_tracking_enabled()
doc.has_dirty_nodes() / is_dirty(id) / take_dirty_nodes() -> Vec<NodeId> / clear_dirty()
doc.dead_bytes() -> usize / compact() / shrink_to_fit() / maybe_compact() -> bool
doc.auto_compact_threshold() / set_auto_compact_threshold(min_dead_bytes)

// Shadow DOM & Slotting (WHATWG DOM §4.2.2, §4.8, §2.9)
feather_dom::is_valid_shadow_host_name(local) -> bool
doc.attach_shadow(host, ShadowRootInit) -> Result<NodeId, ShadowError>
doc.shadow_root(host) / open_shadow_root(host) / shadow_host(root) / shadow_root_data(root)
doc.is_shadow_root(node) / is_in_shadow_tree(node) / root_node(node) / composed_root(node)
doc.shadow_root_element_by_id(shadow_root, id) -> Option<NodeId>
doc.is_shadow_including_inclusive_ancestor(ancestor, node) -> bool
doc.retarget(a, b) -> NodeId
doc.is_slot(node) / assign_slot_manual(slot, &[NodeId]) / find_slot(slottable, open_only)
doc.assigned_nodes(slot, flatten) / assigned_elements(slot, flatten)
doc.flat_tree_children(node) / flat_tree_parent(node)

// Names
doc.intern(&str) -> Atom / lookup_atom(&str) -> Option<Atom> / atom_str(atom) -> &str

// Text out
doc.to_test_format(root)                    // the html5lib tree-construction dump
doc.inner_html(node) / outer_html(node)     // HTML serialization (13.3 of the standard)

// Measuring
doc.node_count() / live_node_count() / heap_bytes()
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
src/shadow.rs       Shadow DOM trees, retargeting, slotting, flat-tree traversal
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
