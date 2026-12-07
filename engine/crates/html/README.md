# feather-html

Turns decoded HTML text into a document tree by implementing the WHATWG HTML tokenizer and tree builder. In the engine pipeline ([`docs/ARCHITECTURE.md`](../../docs/ARCHITECTURE.md)), it sits directly after `crates/encoding` (which decodes network bytes to UTF-8) and produces a `feather_dom::Document` consumed by `crates/viewer`, `crates/style`, and `crates/layout`.

This diagram shows how decoded HTML text moves through the tokenizer, insertion modes, and helper stacks to produce a `feather-dom` document tree.

```mermaid
flowchart TD
    input["Decoded HTML text<br/>from crates/encoding"] --> tok["Tokenizer states and entities<br/>src/tokenizer.rs"]
    tok --> tb["Tree builder insertion modes<br/>src/tree_builder.rs and modes.rs"]
    tb <--> open["Stack of open elements<br/>NodeId vector"]
    tb <--> fmt["Active formatting elements<br/>adoption agency"]
    tb --> sel["Selectedcontent mirroring<br/>src/tree_builder/select.rs"]
    tb --> dom["Document tree<br/>crates/dom"]
```

The HTML parser of the Feather engine: the tokenizer and the tree construction
stage of the WHATWG HTML standard, section 13.2, written from the standard's
text (as fetched on 2026-11-24) and producing a `feather_dom::Document`.

No parsing crate is used; the library depends on `feather-dom` and `std`
only (`serde_json` is a dev-dependency, to read the test files). The crate
is `#![forbid(unsafe_code)]`.

## Scores

Measured by the two html5lib suites pinned in `engine/conformance/`.

| Suite | Passed | Of | |
|---|---|---|---|
| Tokenizer, tokens | 6,817 | 6,824 | 99.90% |
| Tokenizer, tokens and error list (code, line, column) | 6,801 | 6,824 | 99.66% |
| Tree construction, scripting off | 1,780 | 1,784 | 99.78% |

The tree-construction suite has 1,792 cases; the 8 marked `#script-on` are
left out of the total as agreed. Run with the scripting flag on, all 8 pass
(none of them needs a script to actually run), which the harness prints as a
separate line.

The 4 tree-construction cases that fail are a disagreement between the
pinned suite and the current standard, not a missing feature: see below. The
same harness run over the copy of these tests that now lives in
web-platform-tests (`html/syntax/parsing/resources`, master as of 2026-11-24,
last changed by commit 8746bafe on 2026-11-16) gives 1,911 of 1,911, with 13
`#script-on` cases left out (6 of which need a script to run).

### Running the harness

From `engine/`:

```text
cargo run -p feather-html --example conformance --release --target-dir target/html
cargo run -p feather-html --example conformance --release --target-dir target/html -- --failures
cargo run -p feather-html --example conformance --release --target-dir target/html -- --errors
cargo run -p feather-html --example conformance --release --target-dir target/html -- --tree-dir <directory of .dat files>
```

It prints `file: passed/total` for every file and the totals. `--failures`
lists each failing case with the expected and the actual output, `--errors`
lists the tokenizer cases whose error list differs, and `--tree-dir` runs the
tree-construction part over another directory (a web-platform-tests checkout,
say) instead of the pinned suite.

What it prints, with the files that are at 100% removed (every file not
listed here passes completely):

```text
== tokenizer: html5lib-tests/tokenizer/*.test ==
test3.test: 1606/1606  (error lists also match: 1590)
unicodeCharsProblematic.test: 1/5  (error lists also match: 1)
xmlViolation.test: 1/4  (error lists also match: 1)
tokenizer total: 6817/6824 (99.90%)
tokenizer error lists (code, line, col) matching: 6801/6824 (99.66%)

== tree construction: html5lib-tests-tree/tree-construction/*.dat (scripting off) ==
html5test-com.dat: 23/24
tests1.dat: 109/112
tree construction total: 1780/1784 (99.78%), 8 #script-on cases skipped
tree construction, parse error count equal to the #errors count (informational): 1720/1784
#script-on cases run with the scripting flag on (informational, not in the total): 8/8
```

The tokenizer cases honour `initialStates` (each state is a separate run:
6,824 cases are 7,050 runs, and a case passes only if all its runs do),
`lastStartTag` and `doubleEscaped`. Error lists are compared regardless of
order, each error as (code, line, column). Tree-construction cases with a
`#document-fragment` section go through the fragment parsing algorithm with
that context element.

The same suites run as tests (`tests/conformance.rs`), which fail if any case
outside the lists below fails, or if one of the listed cases starts to pass:

```text
cargo test -p feather-html --target-dir target/html
```

### Failing cases, by cause

**Tokenizer: input that a `&str` cannot hold (4 cases).**
`unicodeCharsProblematic.test`: "Invalid Unicode character U+DFFF", "Invalid
Unicode character U+D800", "... U+DFFF with valid preceding character",
"... U+D800 with valid following character". The input is a lone surrogate.
Decoding bytes is outside this crate, and a decoder never produces one; they
are counted as failures rather than left out.

**Tokenizer: XML infoset coercion (3 cases).** `xmlViolation.test`:
"Non-XML character", "Non-XML space", "Double hyphen in comment". They expect
the optional rewriting of 13.2.9 ("coercing an HTML DOM into an infoset"),
which a browser does not apply. The fourth case of the file passes.

**Tokenizer error lists only: 16 cases in `test3.test`.** The tokens match;
the position of one error does not. These are the generated cases for an end
of file inside a processing instruction after a space (`<?a a`, `<?Z Z?`,
...). The suite gives column 4 for every one of them, whatever the length of
the input, and several have a description that differs from their input.
This crate reports an end-of-file error at the end of the input, which is
what the suite expects everywhere else. (The other 7 of the 23 error-list
mismatches are the 7 failing cases above.)

**Tree construction: processing instructions (4 cases).**
`html5test-com.dat` line 129 (`<?import namespace="foo"
implementation="#bar">`), `tests1.dat` lines 551 (`<?`), 603 (`<?COMMENT?>`)
and 642 (`<?COM--MENT?>`). The pinned snapshot expects `<?...>` to become a
comment. The standard now tokenizes it as a processing instruction and
inserts a `ProcessingInstruction` node (and drops an unterminated one), the
pinned *tokenizer* suite already tests exactly that, and the newer copy of
these four cases in web-platform-tests expects what this crate produces. A
legacy mode for the old behaviour was not added.
`tests/conformance.rs` checks the output for these inputs separately.

## What is implemented

**Input stream (13.2.3.5).** CR and CRLF become LF while reading, without
copying the input. The input-stream errors (surrogates cannot occur;
noncharacters and controls) are reported by a separate pass,
`input_stream_errors`, only when errors are collected.

**Tokenizer (13.2.5).** Every state: data, RCDATA, RAWTEXT, script data
with its escaped and double-escaped states, PLAINTEXT, tags and attributes,
comments, DOCTYPE with public and system identifiers, CDATA sections, the
processing instruction states, and character references with the full named
table (2,231 entries, including the legacy names without a semicolon and the
attribute-value exception). All tokenizer parse errors carry the standard's
codes and a byte offset; `LineIndex` turns an offset into the line and
column the suite uses (columns in UTF-16 code units, CRLF one newline).

The tokenizer can be used on its own: implement `TokenSink`, set the initial
state and the last start tag if wanted, and call `run`. Tokens borrow from
the tokenizer's buffers or straight from the input, and the buffers are
reused, so a token costs no allocation (a tag with more than 16 attributes
allocates to find duplicates). Text is delivered in runs.

**Tree construction (13.2.6).** All insertion modes; the stack of open
elements with every scope variant; the list of active formatting elements
with markers, the Noah's Ark clause and reconstruction; the adoption agency
algorithm; foster parenting; implied end tags; the rules for foreign content
with the SVG and MathML tag-name and attribute adjustments and both kinds of
integration point; `template` with its contents fragment, declarative shadow
roots (`<template shadowrootmode="open|closed">` with `shadowrootdelegatesfocus`,
`shadowrootclonable`, `shadowrootserializable`, and `shadowrootslotassignment`),
and the stack of template insertion modes; framesets and the frameset-ok flag;
quirks and limited-quirks detection from the DOCTYPE; `select`, `option`,
`optgroup`, `hr` and `input` handled in the "in body" mode as the standard now
has it (the "in select" modes are gone); processing instructions in every mode;
the scripting flag (off by default; on, `noscript` is read as raw text); the
`iframe srcdoc` flag.

**Fragment parsing (13.4).** `parse_fragment` and `parse_fragment_into`,
with the tokenizer state chosen from the context element, the form owner
found among its ancestors, and foreign and integration-point contexts.

**`selectedcontent`.** Removing an element from the stack of open elements
"finishes parsing its children", and for an `option` that copies its contents
into the `selectedcontent` elements of its `select`. This is element
behaviour, but the parser triggers it and the suite tests it, so it is
implemented (`src/tree_builder/select.rs`): selectedness as it is without
scripts or user input, the insertion steps of `option` and `selectedcontent`,
and the copy with `script`, `frame`, `iframe`, `embed` and `object` left out.

**Errors.** Tokenizer errors are the standard's. Tree-construction errors
are not named by the standard; this crate reports them under eight codes of
its own (`missing-doctype`, `non-conforming-doctype`, `unexpected-doctype`,
`unexpected-start-tag`, `unexpected-end-tag`, `unclosed-elements`,
`unexpected-character`, `unexpected-eof`), at the offset just past the token
that caused them. Collecting errors is off by default and never changes the
tree.

## Not implemented

* Decoding bytes, encoding sniffing, and changing the encoding on `meta`:
  the input is a `&str`.
* Running scripts, and with it `document.write`, the script nesting level
  and the parser pause flag. A `script` element is parsed as the raw text
  element it is.
* The sanitizer hooks and content patching (`<template for>`).
* Coercion to an XML infoset (13.2.9).
* Lone surrogates in the input (not representable).
* Form owner association and the other element-level consequences of
  insertion, apart from `selectedcontent` above. The form element pointer
  itself is kept, because it decides how `<form>` tags are parsed.

Liberties taken, all in the `selectedcontent` code: an `option` or a
`selectedcontent` element inside a copy takes no part in the mirroring, and a
`select` keeps at most 16 `selectedcontent` elements up to date.

## API

```rust
// A whole document.
pub fn parse_document(input: &str) -> feather_dom::Document;
pub fn parse_document_with(input: &str, options: &ParseOptions) -> ParseOutput;
pub struct ParseOptions { pub scripting: bool, pub iframe_srcdoc: bool, pub collect_errors: bool,
                          pub allow_declarative_shadow_roots: Option<bool> }
pub struct ParseOutput { pub document: Document, pub errors: Vec<ParseError> }

// Scripts: the parser stops after each </script> and asks the hook to run it; text the
// hook returns (document.write) is parsed next, before the rest of the input.
pub trait ScriptHook { fn script_end_tag(&mut self, document: &mut Document, script: NodeId) -> Option<String>; }
pub fn parse_document_scripted(input: &str, options: &ParseOptions, hook: &mut dyn ScriptHook) -> ParseOutput;

// The fragment parsing algorithm.
pub fn parse_fragment(input: &str, context: &FragmentContext) -> ParsedFragment;
pub fn parse_fragment_with(input: &str, context: &FragmentContext, options: &ParseOptions) -> ParsedFragment;
pub fn parse_fragment_into(document: &mut Document, context_element: NodeId, input: &str,
                           options: &ParseOptions) -> (NodeId, Vec<ParseError>);
pub struct FragmentContext<'a> { pub namespace: Namespace, pub local_name: &'a str,
                                 pub attributes: &'a [(&'a str, &'a str)], pub quirks_mode: QuirksMode }
pub struct ParsedFragment { pub document: Document, pub context: NodeId, pub fragment: NodeId,
                            pub errors: Vec<ParseError> }

// The tokenizer on its own.
pub struct Tokenizer<'i>;   // new(input), set_state(State), set_last_start_tag(&str), run(&mut sink)
pub trait TokenSink { fn process_token(&mut self, token: Token<'_>, offset: usize) -> SinkResult; ... }
pub enum Token<'a> { Doctype(&'a Doctype), StartTag(&'a Tag), EndTag(&'a Tag), Comment(&'a str),
                     ProcessingInstruction(&'a ProcessingInstruction), Characters(&'a str), Eof }

// Errors.
pub struct ParseError { pub code: ErrorCode, pub offset: usize }
pub struct LineIndex;       // new(input), position(offset) -> Position { line, col }
pub fn input_stream_errors(input: &str, report: impl FnMut(ParseError));
```

`parse_fragment` builds a document of its own that holds the context element
and the resulting fragment. `parse_fragment_into` parses for an element of
an existing document and returns a fragment in that document; the caller
moves its children where they belong (`Document::reparent_children`).

## Memory and speed

* `size_of::<Token>()` is 24 bytes; a token is a borrow, not an owned value.
  `size_of::<ParseError>()` is 16.
* The tree builder keeps ids only: the stack of open elements is a
  `Vec<NodeId>` (4 bytes each), the list of active formatting elements a
  `Vec<Option<NodeId>>` (4 bytes each, `None` is a marker). "The token an
  element was created for" is not stored: the element's own attributes serve.
* Nodes are 32 bytes each in `feather-dom`; names are interned; text and
  attributes go into shared buffers. See `../dom/README.md`.
* Nothing recurses on the input. Nesting depth is bounded by memory; the
  robustness tests parse 100,000 nested elements on a 256 KiB stack.

A rough figure, release build, one run on the development machine while
other work was running on it: a 10.2 MB page of ordinary markup (1.32
million nodes) parses in about 0.2 s, some 47 MiB/s, into about 70 MiB of
document (capacity of all buffers, 53 bytes per node with text and
attributes included).

Known cost: like the algorithms of the standard themselves, scope checks
walk the stack of open elements, so input built for it (tens of thousands of
open elements, then tags that each look for an element that is not in scope)
takes time quadratic in the depth: 20,000 open `span`s behind a `td` followed
by 20,000 `div` start tags take about a second. Browsers bound this with a
limit on nesting depth; this parser has none yet.

## Tests

* `tests/conformance.rs`: the two suites, with the exact lists of known
  failures; the processing-instruction outputs; the `#script-on` cases with
  the scripting flag on.
* `tests/parsing.rs`: the API, fragment contexts, error positions, the sizes
  stated above, and `selectedcontent` beyond the four suite cases.
* `tests/robustness.rs`: no panic on every input of both suites (as a
  document and as a fragment, the tree-construction inputs in sixteen
  contexts and with the scripting flag both ways, the tokenizer inputs
  through the bare tokenizer in six initial states); on every prefix of
  every suite input cut at a character boundary (about 143,000 prefixes,
  none sampled away); on 12,000 pseudo-random strings built from markup
  fragments and arbitrary characters; on nesting 100,000 deep, tables,
  templates, selects and misnested formatting 20,000 deep, a tag with
  100,000 attributes, million-character tokens of every kind, and
  `selectedcontent` mirroring under load, all on a 256 KiB stack.

## Layout

```text
src/lib.rs                   the API
src/tokenizer.rs             13.2.5
src/charref.rs, entities.rs  named character references (entities.rs is generated)
src/error.rs                 error codes, positions, input-stream errors
src/tree_builder.rs          13.2.6: state and shared algorithms
src/tree_builder/modes.rs    the insertion modes, foreign content, adoption agency
src/tree_builder/select.rs   selectedcontent mirroring
tools/gen_entities.py        writes src/entities.rs
examples/conformance.rs      the harness
tests/                       conformance, API and robustness tests
```

`src/entities.rs` is generated by `python crates/html/tools/gen_entities.py`
from Python's `html.entities.html5`, which holds the same 2,231 entries as
the standard's `entities.json`; `namedEntities.test` (4,210 cases) checks
every one of them.
