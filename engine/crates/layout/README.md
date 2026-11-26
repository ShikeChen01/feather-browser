# feather-layout

Turns a styled document into positioned CSS boxes and a flat list of drawing commands that can be painted at any scroll offset. In the engine pipeline ([`docs/ARCHITECTURE.md`](../../docs/ARCHITECTURE.md)), it takes the document (`crates/dom`), computed styles (`crates/style`), and fonts and images (`crates/gfx`), and hands the finished `Page` to `crates/viewer` to paint onto a `Surface`.

This diagram shows how `crates/layout` turns a document and computed styles into a reusable `Page` with a flat display list.

```mermaid
flowchart TD
    in["Document and styles<br/>crates/dom and crates/style"] --> build["Build box tree and measure text<br/>src/build.rs and crates/gfx"]
    build --> place["Place blocks, floats, and tables<br/>src/layout.rs and src/table.rs"]
    place <--> inline["Break lines and reorder bidi<br/>src/inline.rs and src/bidi.rs"]
    place --> list["Emit Appendix E display list<br/>src/paint.rs"]
    list --> page["Reusable laid-out Page<br/>drops box tree"]
    page --> draw["Snap edges and paint on scroll<br/>crates/gfx Surface"]
```

Boxes, their positions, and painting them: CSS 2.1 layout for the Feather
engine. A document and its computed styles go in, a `Page` comes out that
can be painted any number of times and asked where every element is.

```rust
let page = feather_layout::layout(&Input { document, styles, viewport, fonts, images });
page.size();                 // what can be scrolled to, in CSS pixels
page.paint(&mut surface, scroll)?;
page.dump();                 // the box tree as indented text
page.border_box(node);       // getBoundingClientRect() with the page unscrolled
page.border_boxes(node);     // getClientRects()
page.memory();               // bytes held, boxes; what laying out took
page.timing();               // how long each step took
```

`border_box` is the smallest rectangle around all the border boxes of an
element in page coordinates: an inline box broken over lines gives the
rectangle around its pieces (and around the blocks it was broken around,
9.2.1.1), a `table` its wrapper box with the captions, `br` a box without
width. It is `None` for an element without a box (`display: none`, the
contents of `head`). `dump` writes one box per line: kind, element, what
takes it out of the flow, and `x,y widthxheight` of its border box.

## Scores (re-run by the coordinator, 2026-11-25)

| Judge | Result |
| --- | --- |
| CSS2 reference tests (web-platform-tests) | 5,634 of 5,828 counted passes (96.67%), 0 crashes, 1 flat-colour pass not counted |
| Element boxes against Chrome 159 (`getBoundingClientRect`, within 1 px) | every box right on 7,518 of 7,768 pages (96.8%); 60,092 of 61,640 boxes (97.5%) |

From `engine/`:

```sh
cargo run --release -p feather-reftest --target-dir target/reftest -j 2 -- run --compare target/reftest/baseline-skeleton.status.txt
cargo run --release -p feather-reftest --target-dir target/reftest -j 2 -- boxes
```

Written by a Claude worker (to 5,440 passes), then by agy in six rounds of
fixes; the largest groups still failing are text and white space (65),
visual formatting details (`visudet`, 15) and bidirectional text.

## How it works

1. `build.rs` walks the document once, without recursion, and makes the box
   tree (9.2, 17.2.1): anonymous block and inline boxes, inline boxes broken
   around blocks, table fix-ups, list markers, `::before`/`::after`,
   `::first-letter`, counters and quotes. It then turns the inline content
   of every block container into a flat list of items with white space
   collapsed (CSS Text 3, 4.1.1), `text-transform` applied and every
   character's advance measured. Fonts and pictures are touched only here,
   on the caller's thread; words are measured once per font.
2. `layout.rs` (blocks, margins, floats, positioning), `inline.rs` (line
   boxes), `table.rs`, `replaced.rs` and `intrinsic.rs` (preferred widths)
   place the boxes. `paint.rs` makes a flat display list in the order of
   Appendix E. These recurse over the box tree; a tree deeper than a few
   dozen boxes is laid out on a helper thread whose stack is sized for its
   depth, so nesting costs memory, never the call stack. Boxes nested deeper
   than 20,000 are attached to their ancestor at that depth.
3. The `Page` keeps the display list, the text, the fonts and pictures and
   one 32-byte record per box. The box tree is dropped.

Everything is in arenas addressed by `u32`: boxes, styles, items, advances,
lines, fragments. Formatting contexts are separate entry points
(`block_contents`, `inline_contents`, `table_layout`), which is where flex
and grid will plug in; until then flex and grid containers are laid out as
blocks that start a block formatting context.

## Pixels

Layout is in `f32` CSS pixels and nothing is rounded while laying out,
except border widths: a border is a whole number of pixels, at least one if
it is there at all (`0 < w < 1` is 1, otherwise `floor(w)`), and font
ascent, descent and line gap are rounded to whole pixels each, as browsers
do (the `normal` line height of 16px Times New Roman is 14 + 3 + 1 = 18).

Painting snaps every edge on its own, after scrolling, to the nearest
device pixel with halves going up: a rectangle from `x` to `x + w` covers
the pixels from `floor(x + 0.5)` to `floor(x + w + 0.5)`. So do borders,
backgrounds, pictures and clips. Text keeps its horizontal position (the
same glyph at the same place draws the same however the text is split into
runs) and has its baseline snapped the same way as an edge.

## What is implemented

* Boxes: `display` block, inline, inline-block, list-item, none, contents,
  flow-root and the table values; anonymous boxes; inline boxes broken
  around blocks.
* Block formatting: all the width and height cases of 10.3 and 10.6,
  `min-`/`max-` sizes, `box-sizing`, auto margins, margin collapsing (8.3.1,
  with clearance, 9.5.2). Margins that will collapse with a box's top
  margin through its first children are found by looking ahead, so floats
  inside are placed where they end up.
* Inline formatting: line boxes, breaking (see below), `text-align`
  (justify too), `vertical-align` (all values, aligned subtrees),
  `line-height` and the strut, `text-indent`, `letter-spacing`,
  `word-spacing`, `text-transform`, `white-space` (all five), tabs, `br`,
  `wbr`.
* Floats and `clear` (9.5): placement by the rules of 9.5.1, lines shortened
  by floats, boxes that start a formatting context kept beside floats.
* Positioning: relative, absolute, fixed; static positions; 10.3.7, 10.3.8,
  10.6.4, 10.6.5; `z-index` and stacking contexts; `overflow` clipping
  (nothing scrolls); `clip`.
* Replaced elements: `img`, `object`, `embed`, `input type=image` with
  intrinsic size and ratio, the table of 10.4, alternative text;
  `background-image` with repeat, position and attachment;
  `list-style-image`; `content: url()`.
* Lists and generated content: markers inside and outside, every
  `list-style-type` of CSS 2.1, `counter-reset`, `counter-increment`,
  `counter-set`, `counter()`, `counters()`, `quotes`, `::before`,
  `::after`, HTML's `start`, `reversed` and `value`.
* Tables (chapter 17): anonymous table boxes, automatic and fixed layout,
  spans, separated and collapsing borders with conflict resolution,
  captions, `empty-cells`, `vertical-align` in cells, backgrounds of rows,
  columns and their groups.
* `::first-letter` (the letter with its punctuation, inline or floated).
* Painting: canvas and root backgrounds (14.2), backgrounds, borders in
  every style, outlines, `visibility`, `text-decoration` with its
  propagation, Appendix E order.

Line breaking follows a reduced form of UAX #14, listed in `breaks.rs`:
breaks after spaces and zero width spaces, after hyphens between letters,
around ideographs; none around no-break characters, before closing and
after opening punctuation. Not done: dictionary breaking for Thai, Lao and
Khmer, the numeric rules (LB25), emoji sequences; a soft hyphen allows a
break but draws no hyphen.

## What is not

* `::first-line`.
* Bidirectional text (UAX #9): `direction` moves blocks, margins, table
  columns and the start of lines, but characters are not reordered.
* Quirks mode differences.
* Flex, grid, multi-column, transforms, scrolling, form controls, SVG.
* `visibility: collapse` for table rows and columns; percentages of an
  `auto` table height; baseline of an inline-block with `overflow`.
* `font-variant: small-caps` and other things the drawing layer does not
  offer; the hyphen of a soft hyphen.
* The static position of an absolutely positioned box is where an inline
  box would be when it is among inline content: the computed style no
  longer says whether the element was block-level before it was
  positioned, which is what 10.3.7 asks.
* `ex` and `ch` are what the style crate computes (half an em unless the
  caller gives it font metrics).
* Dotted and dashed borders are drawn as evenly spread marks without the
  corner treatment of CSS Backgrounds 3; dots are round from 2px.

## Tests and tools

`cargo test -p feather-layout` runs unit tests and, through the viewer,

* `tests/geometry.rs`: exact rectangles for the worked cases of 8.3.1,
  10.3, 10.6, 9.5, 9.4.2, 10.8, 10.3.7 and 17, with the Ahem font;
* `tests/robust.rs`: 10,000 levels of every kind of nesting, tables of
  10,000 cells, 50,000 floats, absurd lengths in every property, and pages
  of the conformance suite cut short and garbled (`FEATHER_MUTATE=1`: all
  of them);
* `tests/probe.rs`: `FEATHER_PROBE=<path or address>` prints the boxes of a
  page, its memory and timing; `FEATHER_PROBE_HTTP=floats/float-001.xht`
  does it for a page of the suite, served as the suite expects;
* `tests/chrome.rs`: `FEATHER_CHROME=<filter>` lists every page whose boxes
  differ from the ones Chrome measured (`feather-reftest chrome`), with the
  first differing element, into `target/layout/chrome-diff.txt`. It counts
  as `feather-reftest boxes` does; that command prints ten examples, this
  one the whole list.
