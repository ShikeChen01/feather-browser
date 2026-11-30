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
let page = feather_layout::layout(&Input { document, styles, viewport, fonts, images,
                                           forms: None, focus: None, keep_text: false });
page.size();                 // what can be scrolled to, in CSS pixels
page.paint_document(document, &mut surface, scroll)?;  // keep_text: page.paint(&mut surface, scroll)
page.dump_document(document); // the box tree as indented text (keep_text: page.dump())
page.document_changed(document); // laid out from an older version of it: lay out again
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

## Scores (re-run by the coordinator, 2026-11-25; CSS2 run again 2026-11-29)

| Judge | Result |
| --- | --- |
| CSS2 reference tests (web-platform-tests) | 5,635 of 5,828 counted passes (96.69%), 0 crashes, 1 flat-colour pass not counted (2026-11-29, with form controls and `<canvas>` drawn; 5,634 on 2026-11-25) |
| Element boxes against Chrome 159 (`getBoundingClientRect`, within 1 px) | every box right on 7,518 of 7,768 pages (96.8%); 60,092 of 61,640 boxes (97.5%) |
| css-flexbox reference tests (2026-11-30, l8) | 814 of 958 (84.97%), 0 crashes (809 before tables' percentages, aspect-ratio widths and clipping blocks' baselines; 769 before vertical writing modes, 696 on the first run); 70 more need JavaScript and are not run |
| css-flexbox boxes against Chrome 159 | every box right on 1,147 of 1,488 pages (77.1%); 17,990 of 20,264 boxes (88.8%) |
| css-grid reference tests (2026-11-30, l8) | 678 of 1,647 (41.17%), 0 crashes (668 before orthogonal subgrids, 639 before subgrid, 627 before vertical writing modes, 592 on the first run); 578 outside `grid-lanes/`, 66 of 102 in `subgrid/` (Grid Level 3 masonry, 908 tests, not done); 140 need JavaScript |
| css-grid boxes against Chrome 159 | every box right on 1,623 of 2,791 pages (58.2%); 38,948 of 62,534 boxes (62.3%) |
| css-writing-modes reference tests (2026-11-30, l8) | 974 of 1,130 (86.19%; 963 before hard gradient stops were whole pixels and combined text's letter spacing and right-to-left order, 957 before the viewer's upright `ch`), 0 crashes (347 before vertical layout, when only the style side was there); 41 need JavaScript |
| css-logical reference tests (2026-11-30) | 5 of 5 (1 before: `float` and `clear` `inline-start`/`inline-end` were left-to-right only); 1 needs JavaScript |

From `engine/`:

```sh
cargo run --release -p feather-reftest --target-dir target/reftest -j 2 -- run --compare target/reftest/baseline-skeleton.status.txt
cargo run --release -p feather-reftest --target-dir target/reftest -j 2 -- boxes
cargo run --release -p feather-reftest --target-dir target/reftest -j 2 -- run --suite css-flexbox --threads 4   # also css-grid
cargo run --release -p feather-reftest --target-dir target/reftest -j 2 -- chrome --suite css-flexbox            # then boxes --suite css-flexbox
```

Flex and grid suites: `node conformance/fetch.mjs wpt-features`. Largest
groups failing in css-flexbox: vertical writing modes (20 failing tests set
`writing-mode`, 66 before they were laid out),
`flex-wrap: balance` (`balance/`, 29), aspect-ratio items with SVG,
baselines of multi-line and `wrap-reverse` containers, `safe`
alignment, `visibility: collapse`. In css-grid outside
`grid-lanes/`: the items of an orthogonal subgrid sizing its parent's
tracks, baselines in subgrids, baseline self-alignment (`alignment/self-baseline/`,
33, most in vertical writing modes; 59 failing tests outside `grid-lanes/`
set `writing-mode`), `direction: rtl` grids. Of the 4 tests that
passed because vertical writing modes were ignored,
`subgrid/orthogonal-writing-mode-005` and `subgrid/repeat-auto-fill-007`
pass again with orthogonal subgrids; the two `grid-lanes/subgrid/` ones
are masonry. Two more `grid-lanes/` masonry tests passed only while an
orthogonal subgrid in their reference was a plain grid
(`grid-subgridded-to-grid-lanes/row-subgrid-orthogonal-writing-mode-001`
and `-002`: the test is a masonry container the engine does not lay out
as one). 3 `grid-lanes/subgrid/` tests
(masonry, not done) passed only while `subgrid` was not parsed: their
references are real subgrids, which now lay out
(`column-item-percentage-width-001`, `gap/column-subgrid-grid-gap-010`,
`track-sizing/column-subgrid-with-row-standalone-axis-size-003`). 13 tests that passed only because
vertical writing modes were ignored (`subgrid/standalone-axis-size-010` to `-013`
and their `grid-lanes/` copies) fail since `justify-self` keeps its
baseline and self values.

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
   character's advance measured. Fonts are touched and picture sizes are
   probed here, on the caller's thread; words are measured once per font.
2. `layout.rs` (blocks, margins, floats, positioning), `inline.rs` (line
   boxes), `flex.rs` (CSS Flexbox Level 1), `grid.rs` (CSS Grid Level 1),
   `table.rs`, `replaced.rs` and `intrinsic.rs` (preferred widths) place the
   boxes. `paint.rs` makes a flat display list in the order of Appendix E (and
   Flexbox/Grid `order` / stacking contexts), then puts a clip with the
   bounds of its content (transforms, scroll ranges and shadow blur
   included; text by a generous estimate, since its width is not kept) first
   inside every `opacity` group whose content stays put; groups with fixed
   or sticky content or a canvas-wide background are left alone. Painting
   skips a group whose bounds are out of view, and `feather-gfx` sizes the
   group's bitmap to them (see its README, "Opacity groups"). These recurse over the box tree;
   a tree deeper than a few dozen boxes is laid out on a helper thread whose
   stack is sized for its depth, so nesting costs memory, never the call stack.
   Boxes nested deeper than 20,000 are attached to their ancestor at that depth.
3. Back on the caller's thread, only the pictures actually referenced by
   painted commands in the display list are decoded, each at its drawn
   device-pixel size (`layout_scaled` accounts for DPI scale; hidden or
   unpainted pictures are never decoded). The `Page` keeps the display list,
   the text (or, without `keep_text`, where it is in the document), the
   fonts and decoded pictures and one 32-byte record per box.
   The box tree is dropped.

Everything is in arenas addressed by `u32`: boxes, styles, items, advances,
lines, fragments. Formatting contexts are separate entry points
(`block_contents`, `inline_contents`, `flex_contents`, `grid_contents`,
`table_layout`).

### Subgrids (`subgrid.rs`, CSS Grid Level 2 §9)

A grid item that is a grid with `subgrid` in `grid-template-columns`
and/or `-rows` (no layout or paint containment, at most 16 deep) has no
tracks of its own in those axes.
`place_grid` places its parent's items, then `flatten_subgrids` places
each subgrid's items in it (recursively, nested subgrids included) and
maps them onto the parent's lines: the subgrid's line names are its own
(`subgrid [a] repeat(auto-fill, [b])`, expanded to its span) plus the
parent's, there are no implicit tracks (items are clamped into the span),
and an item at a subgrid edge carries the subgrid's margin, border and
padding as extra margin, one between two lines half the difference of the
gaps. Those items size the parent's tracks with its own items; the
subgrid is then stretched over its area and handed the parent's track
sizes (`give_subgrid_tracks`), which it uses instead of sizing its own
(`justify`/`align-content` ignored there, `gap: normal` taking the
parent's). All of it lives in `Layout::subgrids`, a map that stays empty
on pages without subgrids; no box grows.

Definite lines past a subgridded axis are clamped into it before
anything is auto-placed (§9), so two items clamped onto one track do not
share a cell; the lines between a subgrid's tracks are kept inside its
content box, so where its padding takes more than its edge track has,
its last line (where `grid-column: x / -1` of an abspos box ends) is its
content edge.

A subgrid in another writing mode than its parent (`frame_in_outer` in
`vertical.rs`: whether its frame's axes are swapped and which run
against the parent's) subgrids the parent's axis its own axis lies
along: an orthogonal subgrid's `grid-template-rows: subgrid` takes the
parent's columns. Its tracks, line names and gaps come from those, in
the order its lines run on the page (`vertical-rl` rows from the right,
`direction: rtl` columns from the bottom, a parallel `vertical-lr` in
`vertical-rl` reversed), and its edges are the margin, border and padding
on those sides. Its items are measured in its frame, not the parent's,
so they do not size the parent's tracks one by one: the subgrid
contributes its size as a whole, as an orthogonal item does, spread over
the tracks it spans (its edges still count as above).

### Writing modes (`vertical.rs`)

Vertical and sideways writing modes (CSS Writing Modes 3) are laid out by
the same code as horizontal ones, in *frames*: every box lays its contents
out in a frame where x is its inline axis and y its block axis.
`vertical::prepare` runs first and does nothing (returns `None`, no
allocation) on a page where no style is vertical, so horizontal pages pay
one pass over the styles. Otherwise it gives the viewport the principal
writing mode (the `body`'s, else the root's, §8) and turns every box's
style into its frame: sides rotated (`vertical-rl` puts the physical right
side at the frame's top), `width`/`height`, their limits, the overflow
axes and `aspect-ratio` swapped (`border-spacing` and `caption-side`
are logical already). Characters that stand
upright (UAX #50 `U`/`Tu`, or `text-orientation: upright`) advance by the
em; `text-combine-upright: all` text (and `digits <n>`: a run of at most
n ASCII digits alone in its text with no digit next to it) takes one em,
without collapsible spaces at either end and without its letter and word
spacing (Writing Modes 3 §9.1.2; it is squeezed into the em when wider).
Right-to-left letters in it at an odd level are copied in visual order,
as it is drawn as one horizontal run. Layout or paint containment
(`contain`, `container-type`) on the root or the `body` keeps the body's
writing mode from the viewport.

A box whose writing mode differs from its parent's is a *boundary*: it
starts a formatting context and keeps two styles, the one in its parent's
frame (seen from outside) and the one in its own (for its contents);
`enter`/`leave` swap them. A parallel boundary (`vertical-lr` in
`vertical-rl`) only reverses the block direction. An orthogonal one is as
wide, in its parent's frame, as its contents are long: its inline size is
its height if definite, else fit-content within the room §7.3 gives (the
containing block's definite height, else the initial containing block's,
less its own margins and edges; percentages refer to the same), measured
by a throw-away layout of its contents. Hooks at the top of
`bfc_contents`, `flex_contents` and `grid_contents`, in
`content_intrinsic` and in the baselines (none across an orthogonal
boundary) do the rest, so blocks, lines, floats, abspos, flex and grid
work in either frame. In vertical text the line's baseline is central
(the font's ascent and descent are made equal), and boxes without a
baseline are centred on it (inline blocks, flex and grid items).

`vertical::finish` runs before `absolutize`: top-down, it turns each
box, line and fragment from its parent's frame into the parent's page
rectangle (`vertical-rl`: x = width - y - h, y = x), marks vertical
fragments (`frag_flag::VERTICAL`, and `UPWARD` for `sideways-lr`) and
puts the original styles back. Painting draws a turned run under a
quarter-turn transform from its baseline start, upright characters
unturned one by one through `Surface::draw_text_upright` (`Cmd::Upright`,
its records in `DisplayList::uprights`, empty on other pages): their
vertical forms where the font has them (`vert`/`vrt2`), placed by the
font's vertical metrics, else centred in their em cell as before; and
combined text squeezed into one em (text under a right-to-left override,
which the line copies in visual order, is still known to be combined). A
table cell orthogonal to its table aligns its contents (`vertical-align`)
in its own block axis.
Pages without vertical text never reach any of this.

## Memory

A line of one text box is one fragment, however many words it has: the
line breaker's pieces (a word and its spaces, mostly) of one item that
follow each other on a line are joined, so a line is one `Cmd::Text` and
one hit-test record, where it used to be one of each per word. The drawing
layer kerns across spaces in some fonts (Times New Roman and Arial kern a
space against the next letter) while layout measures words apart and
adds `text-align: justify` to every space, so a joined run is still drawn
piece by piece (a stretched one word by word), each piece exactly where it
was drawn before: while laying out, `Tree::joins` keeps where each joined
piece starts, computed and moved (`absolutize`, table cell shifts) by the
same arithmetic as a fragment's edge, and `words.rs` keeps for each drawn
unit of a run its byte offset (`u16`) and left edge (`f32`), 6 bytes, plus
16 bytes per run, beside the display list; the player looks a run up by its
text range. Its width also bounds opacity groups (`cmd_reach`). Pixels are
the same as before (every CSS2, flexbox and grid reference test gives the
result it gave). Letter-spaced text and right-to-left paragraphs are not
joined. The box tree's arenas are shrunk when it is built, the cache of
measured words is dropped then, and the display and hit-test lists are
shrunk when the page is made.

Records (asserted in `words.rs`): `LBox` 132 bytes and `Item` 20
(unchanged), `Frag` 48 (44 before), `Line` 24, `Cmd` 28, `HitCmd` 24, the
page's `Entry` 32, `words::Join` 12 (while laying out).

Layout memory per page (`tools/memory-breakdown.mjs --runs 3`, medians,
1280x800; record = `Page::memory().bytes`; transient = box tree, items,
advances, text, lines and fragments while laying out; peak = the Rust
heap's peak while styling, laying out and painting), before and after
2026-11-29:

| Page (MB) | Record before | after | Transient before | after | Rust peak before | after | Fragments before | after |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| blank | 0.00 | 0.00 | 0.00 | 0.00 | 4.12 | 4.00 | 0 | 0 |
| wikipedia-article | 0.95 | 0.63 | 3.27 | 1.91 | 7.81 | 6.86 | 8509 | 7289 |
| wikipedia-table | 2.03 | 1.57 | 6.66 | 4.31 | 16.04 | 11.59 | 19867 | 15895 |
| mdn-css-display | 0.56 | 0.31 | 1.12 | 0.88 | 7.03 | 6.14 | 4730 | 2364 |
| novel-single-page | 7.46 | 2.23 | 13.09 | 5.93 | 25.71 | 13.10 | 124922 | 9714 |
| whatwg-parsing | 7.86 | 3.23 | 17.81 | 8.51 | 32.18 | 17.09 | 66401 | 28311 |
| bbc-news | 0.38 | 0.23 | 0.47 | 0.43 | 7.41 | 6.59 | 1822 | 1133 |
| bootstrap-home | 0.04 | 0.03 | 0.06 | 0.06 | 7.56 | 5.72 | 211 | 131 |
| hacker-news | 0.12 | 0.10 | 0.41 | 0.26 | 4.46 | 4.25 | 1306 | 901 |
| css2-section-index | 0.27 | 0.14 | 0.74 | 0.50 | 4.67 | 4.36 | 1930 | 895 |
| css2-table-borders | 0.02 | 0.02 | 0.04 | 0.04 | 4.19 | 4.05 | 107 | 101 |
| css2-background-position | 0.03 | 0.02 | 0.03 | 0.03 | 4.23 | 4.08 | 14 | 1 |

From `engine/`:

```sh
bash target/cargo-locked.sh build --release -p feather-viewer --features mem-breakdown --example memory_breakdown --target-dir target/viewer -j 2
node tools/memory-breakdown.mjs --runs 3 --exe target/viewer/release/examples/memory_breakdown.exe --json out.json
```

### Text drawn from the document (`source.rs`, 2026-11-30)

A page laid out with `Input::keep_text: false` (what the viewer does,
for its pictures, its window, CDP and the runtime's geometry) keeps no
copy of its text. When the page is made, each text box's part of the
collapsed and transformed text (`Tree::text`) is matched against its
text node's data: equal bytes go together, white space in the data that
is not in the text was collapsed away, and a tab, line feed, carriage
return or form feed that became a space is taken as that space. The
page keeps, for the bytes something reads (drawn runs and pieces,
upright characters, the dump's text boxes), spans of 12 bytes (byte
offset, text node, offset in its data) and one small string for the
rest: generated content, list markers, counters, form controls,
`text-transform`, bidi-reordered lines, and pieces of a text node
shorter than 16 bytes (a table cell, a word between two elements),
which cost less as a copy that goes on from the copy before it than as
a span. Display list, words and hit-test records still address the text
by its offsets, so nothing else changed: a piece is one slice of the
document's data when it is one (most are; with a line feed in it, it is
put together with a space there in a buffer kept for the paint), and
every reference test gives the result it gave (CSS2 5,635, flexbox 809,
grid 668, writing modes 957 plus the 6 below, 0 lost).

`Page::paint_document`, `paint_document_with_scrolls` and
`dump_document` are given the document; `paint` and `dump` draw no
text of such a page. The page records the document's mutation epoch
(`Page::document_changed`) and a hash of the bytes under its spans: on
a document changed since, it draws the document's text only if those
bytes are still what they were (an attribute or another node changed),
and none of it otherwise (the copies are drawn as laid out); every slice
is checked, so a document that is not the one laid out cannot make it
read out of range. Hit testing reads no text. `tests/document_text.rs`
compares pixels and dumps with `keep_text` on eight pages of collapsed,
preserved, transformed, generated, first-letter, bidi, vertical and form
text, and checks a changed document.

Layout memory per page, before and after (same tool and runs as above,
2026-11-30; record = `Page::memory().bytes`; transient and Rust peak
did not change):

| Page (MB) | Record before | after | Private open before | after |
| --- | ---: | ---: | ---: | ---: |
| wikipedia-article | 0.63 | 0.62 | 15.54 | 16.09 |
| wikipedia-table | 1.57 | 1.57 | 21.75 | 21.66 |
| mdn-css-display | 0.31 | 0.30 | 16.65 | 16.31 |
| novel-single-page | 2.23 | 1.63 | 15.98 | 15.29 |
| whatwg-parsing | 3.23 | 3.15 | 18.13 | 18.05 |
| bbc-news | 0.23 | 0.22 | 28.02 | 28.11 |

(The novel: 626,803 bytes less, of the 0.69 MB its text took; its 5,480
spans take 66 KB and the copies 0.3 KB. Private bytes move by a few
hundred KB between runs.) Pages of short pieces save little:
`whatwg-parsing` 85 KB, the Wikipedia pages 6 to 7 KB.

Not done: advances stay `f32` per character while laying out (2.8 MB on
the novel, freed after): 1/64 px fixed point would move text by up to a
pixel over a line and change line breaks, and the pictures are compared
to the pixel; text in right-to-left paragraphs is still one fragment per
piece.

## Speed

Floats are kept per formatting context in placement order, which is the
order of their tops, with a segment tree over blocks of 16 floats per
side (`floats.rs`): what a band of a line or a float can touch is a
prefix of that list, less the floats ending above it, and each node
keeps its bottoms' range and the farthest edges and nearest bottom of
its floats, so a query takes whole nodes and looks at single floats only
where the band's top cuts through one (it first looks at up to 32
floats back from the end of the prefix, which is all most bands need,
as the list was scanned before). Lines beside 50,000 floats used
to scan every float above the line's bottom for each float placed on
the line (a line that is still empty places every float it meets at its
own top): 1.25 billion steps. The answers are maxima and minima of the
same numbers, checked against a scan of all floats in a unit test, and
no reference test changed. Looking ahead for text that cannot be broken
from a float now counts boxes against its budget of 4,000 as it counts
characters.

Layout time (`Page::timing().layout`, the box tree built and the display
list made but not painted; Windows, release and debug builds), before
and after 2026-11-29, `tests/speed.rs`:

| Page | Boxes | Release before | after | Debug before | after |
| --- | ---: | ---: | ---: | ---: | ---: |
| 50,000 floats, then a line of text | 50,004 | 1.5 s | 41 ms | 26.4 s | 385 ms |
| 20,000 words with a float after each | 40,004 | 9.7 ms | 15.3 ms | 131 ms | 125 ms |
| table of 100,000 rows of 2 cells | 500,006 | 258 ms | 292 ms | 2.8 s | 2.7 s |
| 10,000 flex items, wrapping | 20,004 | 14.0 ms | 12.7 ms | 156 ms | 203 ms |
| 10,000 grid items, `auto-fill` columns | 20,004 | 12.7 ms | 14.8 ms | 193 ms | 168 ms |
| novel-single-page (1280x800) | 9,549 | 17.8 ms | 18.6 ms | 233 ms | 231 ms |
| whatwg-parsing (1280x800) | 33,968 | 17.2 ms | 17.3 ms | 249 ms | 217 ms |
| 10,000 nested `position: relative` (2026-11-30) | 10,004 | | 12.6 ms | 2.8 s | 50 ms |
| 10,000 nested `position: absolute` (2026-11-30) | 10,004 | | 8.7 ms | 5.3 s | 57 ms |
| 5,000 nested `ul > li` (2026-11-30) | 15,004 | | 12.3 ms | | 36 ms |

"After" is the median of three runs, "before" one run; with other builds running on the machine, differences under about 30% are noise. `fifty_thousand_floats` in `tests/robust.rs` takes 0.7 s in a debug build (27 s before; its limit is 30 s). With the generated
pages 2, 4 and 8 times as large, layout time grows by the same factor
(release: the table 0.28, 0.52, 1.1, 2.6 s; 200,000 floats 150 ms),
so nothing left is quadratic in them. Intrinsic widths were already
kept per box (`Layout::intrinsic`), table columns are measured once per
cell, and a line tried again does not lay its boxes out again.

Deep nesting (`tests/robust.rs`, 10,000 levels) showed walks up the tree
made once per fragment or per text, each as long as the nesting is deep.
Past 32 steps they now keep what they found per box (a `u32` per box,
made only then): in `paint.rs` the positioned inline box a fragment is
painted with (`positioned_inline`) and the `text-decoration` lines that
reach a text, and a block's fragments are sorted by their positioned
inline box once instead of being looked through again for each such
box; in `build.rs` whether a `bidi-override` reaches a text. 10,000
nested `<q>`: 33.4 s to 0.40 s (debug, layout and display list), 10,000
nested `<span>`: 5.8 s to 75 ms. Then (2026-11-30) the last two:
`Painter::chain_until` walked the containing-block chain of every
positioned box to its stacking context; past 32 steps it now jumps over
the containers that add nothing to the chain (no scroll offset, clip or
`clip`, not fixed), each jump kept per box (`Memo::chain_skip`), and in
a tree deeper than 32 tells whether a container is inside the stacking
context by the depths of the two (both are ancestors of the box).
`Builder::settle_marker` walked down to the first line of every list
item; past 32 steps the block it reaches is kept for each block on the
way (`first_line_block`). 10,000 nested `position: relative` boxes:
2.8 s to 50 ms (debug; 12.6 ms release), `position: absolute`: 5.3 s to
57 ms (8.7 ms release), 10,000 nested `ul > li`: 1.9 s to 89 ms (debug),
`tests/speed.rs` `nested-relative`, `nested-absolute` and `nested-lists`
(5,000 `ul > li`: 36 ms debug, 12.3 ms release); twice as deep takes
twice as long.

From `engine/`:

```sh
FEATHER_SPEED=1 bash target/cargo-locked.sh test --release -p feather-layout --target-dir target/layout -j 2 --test speed -- --nocapture
FEATHER_SPEED=table,flex FEATHER_SPEED_SCALE=4 bash target/cargo-locked.sh test --release -p feather-layout --target-dir target/layout -j 2 --test speed -- --nocapture
```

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

* Boxes: `display` block, inline, inline-block, flex, inline-flex, grid,
  inline-grid, list-item, none, contents, flow-root and the table values;
  anonymous boxes; inline boxes broken around blocks.
* Block formatting: all the width and height cases of 10.3 and 10.6,
  `min-`/`max-` sizes, `box-sizing`, auto margins, margin collapsing (8.3.1,
  with clearance, 9.5.2). Margins that will collapse with a box's top
  margin through its first children are found by looking ahead, so floats
  inside are placed where they end up.
* Inline formatting: line boxes, breaking (see below), bidirectional
  reordering (UAX #9 in `bidi.rs`: explicit embeddings, overrides, isolates,
  weak/neutral resolution and visual run reordering), `text-align` (justify
  too), `vertical-align` (all values, aligned subtrees), `line-height` and
  the strut, `text-indent`, `letter-spacing`, `word-spacing`,
  `text-transform`, `white-space` (all five), tabs, `br`, `wbr`.
* Floats and `clear` (9.5): placement by the rules of 9.5.1, lines shortened
  by floats, boxes that start a formatting context kept beside floats.
* Positioning: relative, absolute, fixed; static positions; 10.3.7, 10.3.8,
  10.6.4, 10.6.5; `z-index` and stacking contexts; `overflow` clipping;
  `clip`; `position: sticky`.
* Scrolling: `overflow: scroll` and `auto` boxes are scroll containers
  (`Page::scroll_containers`, `scroll_container_at`); `paint_with_scrolls`
  and `hit_test_with_scrolls` take each container's offset, so scrolling
  repaints without laying out again.
* Replaced elements: `img`, `object`, `embed`, `input type=image` with
  intrinsic size and ratio, the table of 10.4, alternative text; SVG
  pictures and inline `<svg>` rasterised by the host at their drawn size
  (`Images::is_vector`, `inline_svg_size`, `inline_svg_scaled`);
  `background-image` with repeat, position and attachment;
  `list-style-image`; `content: url()`. Under CSS `zoom` (lengths come
  zoomed from `feather-style`) pictures' natural sizes, background
  pictures and the 300 by 150 default object size are multiplied by the
  element's effective zoom (`font.zoom`).
* Lists and generated content: markers inside and outside, every
  `list-style-type` of CSS 2.1, `counter-reset`, `counter-increment`,
  `counter-set`, `counter()`, `counters()`, `quotes`, `::before`,
  `::after`, HTML's `start`, `reversed` and `value`.
* Flexbox (CSS Flexible Box Layout Level 1): `flex` and `inline-flex`,
  anonymous flex items with whitespace dropping, `flex-direction` (with
  `direction: rtl`), `flex-wrap` (`nowrap`, `wrap`, `wrap-reverse`), `order`
  (layout and atomic painting order, plus static `z-index` stacking contexts),
  `flex-grow`, scaled `flex-shrink`, `flex-basis` (`auto`, `content`,
  lengths, percentages, `calc()`), automatic minimum sizes (`min-width: auto`
  / `min-height: auto`), iterative §9.7 freezing loop, `justify-content`,
  `align-items`, `align-self` (including `stretch` and `baseline`),
  `align-content`, auto margins on both axes, `row-gap` / `column-gap`,
  intrinsic sizing (§9.9: min-content and max-content contributions clamped
  by a definite flex basis, negative margins, column-wrap containers broken
  into columns at their height or `max-height`), container baselines,
  replaced flex items (flex base sizes honour cross-size limits through the
  ratio; only they have a transferred size suggestion), tables as flex items (sizes of the table box with its padding,
  border and captions, never below its min-content width or its rows,
  stretched and flexed tables fill their height), `aspect-ratio` items
  (cross size from the ratio, intrinsic widths from a stretched or definite
  height), and out-of-flow abspos static alignment (§4.1).
* CSS Sizing 3 and 4: `width`, `min-width` and `max-width` of
  `min-content`, `max-content` and `fit-content` on blocks, floats,
  inline-blocks, absolutely positioned boxes and in intrinsic
  contributions; `aspect-ratio` on non-replaced blocks, flex and grid
  containers (with an automatic minimum height), and widths from it: an
  `auto` (or intrinsic keyword) width with a definite height takes the
  ratio's width, never below the min-content width while `min-width` is
  `auto` (Sizing 4 §4.5), in layout and as its intrinsic sizes and
  contribution (`ratio_width`); compressible replaced
  elements (a percentage `width` or `max-width` gives a zero min-content
  contribution).
* Grid (CSS Grid Layout Level 1): `grid` and `inline-grid`, anonymous grid
  items with whitespace dropping, explicit track sizing (`px`, `%`, `calc()`,
  `fr`, `auto`, `min-content`, `max-content`, `minmax()`, `fit-content()`),
  `repeat(N | auto-fill | auto-fit, ...)` with empty `auto-fit` track
  collapsing, `grid-template-areas` and named lines, negative line indices and
  `span`, implicit tracks (`grid-auto-rows`/`columns`), `order`-sorted sparse
  and `dense` auto-placement (`row`/`column`), spanning item space
  distribution, `row-gap`/`column-gap`, `justify-items`/`self`,
  `align-items`/`self` (including `stretch` and `baseline` with row baseline
  shims), `justify-content`/`align-content`, auto margins on both axes,
  `direction: rtl`, intrinsic sizing (`grid_intrinsic`), container baselines,
  replaced `<img>` aspect ratios, items in rows of fixed size (percentage
  heights, stretched heights and aspect ratios count in column sizing),
  flexible rows in a grid of indefinite height (every item crossing a
  flexible track finds the `fr`, then the rows are sized again in the height
  found, also with a taller `min-height`), abspos grid-area containing
  blocks (§9), also for descendants that are not grid items (§9.1), static
  positions in the padding box of a grid that is the containing block and in
  its content box otherwise (§9.4), `justify-self` `auto` (as `normal` for
  absolutely positioned boxes), `self-start`, `self-end` and the baseline
  values (as `start` and `end`),
  `order`-modified atomic painting, and static `z-index` stacking contexts.
* Tables (chapter 17): anonymous table boxes, automatic and fixed layout
  (columns with percentages make a table's own preferred width as wide
  as their share needs, up to "infinite", but not what it contributes to
  its container's intrinsic sizes, as in browsers; a fixed-layout table
  with a percentage width prefers a million pixels),
  spans, separated and collapsing borders with conflict resolution,
  captions, `empty-cells`, `vertical-align` in cells, backgrounds of rows,
  columns and their groups.
* Form controls (`controls.rs`): text fields of every text type,
  `password` (bullets), `textarea`, checkboxes (with `indeterminate`), radio
  buttons, `submit`/`reset`/`button`/`file` inputs, drop-down `<select>`,
  list boxes (`multiple` or `size` > 1) and `range` are replaced boxes with
  an intrinsic size from their font (`size`, `cols`, `rows`, the widest
  option, the label), so `width`, borders, flex and grid items and hit
  testing work as for a picture. A text field, button or drop-down stands
  on the baseline of its text in a line (a textarea or list box on its
  first line, a checkbox, radio button or slider on its bottom margin
  edge). What they show comes from `Input::forms` (a `feather-forms`
  `FormState`: typed text, ticks, chosen options) or, without one, from
  their attributes; `Input::focus` draws the caret and selection of a
  focused text control. They are drawn into the display list (rectangles,
  rounded rectangles, ellipses, text, clips), in the user agent sheet's
  colours, muted when disabled; the placeholder is grey. An empty
  `<button>` is a line of its font tall. Pages without controls allocate
  nothing for them.
* `<canvas>`: a replaced box whose intrinsic size is its `width` and
  `height` attributes (300 by 150 when missing or invalid, at most 8,192
  each). When it is painted, layout asks `Images::canvas_bitmap` for its
  backing bitmap at those dimensions scaled down to at most 4,096 × 4,096
  pixels, and draws it over the content box, sized and centred by
  `object-fit` (`contain`, `cover` clipped to the box, `none`,
  `scale-down`) and placed by `object-position` (clipped to the box when
  it reaches out of it); the default gives none, which is a transparent
  canvas that holds no pixels (the viewer gives what the page's script
  drew).
* `<video>`: the same path. Its intrinsic size is its current frame's
  (`Images::video_size`, 300 by 150 before it has one), its picture comes
  from `Images::canvas_bitmap`, and the UA sheet's `object-fit: contain`
  letterboxes it.
* `::first-letter` (the letter with its punctuation, inline or floated).
* Painting: canvas and root backgrounds (14.2), backgrounds (with
  `background-size`, `-origin`, `-clip`), linear and radial gradients,
  borders in every style, `border-radius` (rounded backgrounds, borders and
  `overflow` clips), outer and inset `box-shadow`, `opacity` layers, 2D
  `transform` with `transform-origin`, outlines, `visibility`,
  `text-decoration` with its propagation, Appendix E order.

Line breaking follows a reduced form of UAX #14, listed in `breaks.rs`:
breaks after spaces and zero width spaces, after hyphens between letters,
around ideographs; none around no-break characters, before closing and
after opening punctuation. Not done: dictionary breaking for Thai, Lao and
Khmer, the numeric rules (LB25), emoji sequences; a soft hyphen allows a
break but draws no hyphen.

## What is not

* `::first-line` (only basic color and `line-height` overrides are handled).
* Quirks mode differences.
* The items of an orthogonal subgrid sizing its parent's tracks one by
  one (it contributes as a whole, so text in it can end up squeezed into
  tracks sized for its whole span: `subgrid/orthogonal-writing-mode-001`
  to `-004`), baselines shared across a subgrid, the edge pseudo-items
  spanning empty tracks (§9.5: the subgrid's edges go in its first and
  last tracks).
* Multi-column, 3D transforms, `filter`, `clip-path`, blend modes.
* `flex-wrap: balance`; grid masonry (`grid-lanes`); `justify-self:
  baseline` (as `start`).
* Writing modes: table cells orthogonal to their table are not sized by
  §7.3 against the row (`table-cell-align-006`); the
  line-breaking rules of `text-combine-upright` (`text-combine-upright-break-inside-001`);
  upright characters advance by ascent plus descent, not the font's `vmtx`
  advance; `ch` on the upright `0` is one em unless the style's
  `FontMetrics` provider answers `upright_zero_advance` (the viewer's
  does since 2026-11-30, with the font's rounded ascent plus rounded
  descent: `ch-units-vrl-001` to `-006` pass; `-007` and `-008` set
  `width: 5ch` on a `col` in a vertical writing mode, which table
  columns do not take yet); `unicode-bidi: plaintext` in vertical lines.
* Form controls: no native theme (one fixed look); a click puts the caret at
  the end of the text, not under the pointer; a drop-down `<select>` has no
  menu (a click chooses the next option); `::placeholder`, `accent-color`
  and `appearance` are not read; a control in a flex or grid container
  aligns by its box, not its text baseline; `type=color` and the date and
  time types are plain text fields.
* `image-rendering` is in the computed style but not in paint: pictures
  are always scaled with bilinear filtering (`pixelated` and
  `crisp-edges` need a nearest-neighbour mode in `feather-gfx`'s
  `draw_image`). A `<video>`'s `poster` is not drawn.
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
* `tests/flexbox.rs` and `tests/grid.rs`: exact-pixel geometry, alignment,
  painting-order, and hostile robustness tests for CSS Flexbox and CSS Grid;
  subgrids: tracks and gaps taken from the parent, items sizing the
  parent's tracks with the subgrid's padding, line names, nested subgrids,
  containment making a plain grid, and 200 nested subgrids; orthogonal
  subgrids taking their parent's columns as rows (`vertical-lr` and
  `vertical-rl`), clamped lines not sharing a cell, an abspos item ending
  at a subgrid's content edge; tables with percentages as flex and grid
  items, widths from `aspect-ratio` and a definite height, and a clipping
  block's first baseline in a flex item;
* `tests/writing_modes.rs`: vertical block flow both ways, vertical lines,
  orthogonal flows sized by §7.3, the principal writing mode from `body`
  and containment stopping it, logical properties, `text-combine-upright`
  (`all` and `digits`), `ch` on the upright `0`, orthogonal table cells'
  `vertical-align`, flex and grid containers in
  vertical modes, central baselines;
* `tests/controls.rs`: the size of every kind of control, text fields on
  the baseline, typed text, caret, placeholder and password bullets,
  checkboxes and radio buttons from attributes and from a `FormState`,
  selects, list boxes, ranges, the canvas bitmap hook (sizes, the 4,096 ×
  4,096 cap, asked for only when painted, blank canvases), and hostile
  controls (20,000 options, absurd `size`/`cols`/`rows`, 100,000
  characters);
* `tests/opacity_memory.rs`: what opacity costs to paint: of 200 faded
  boxes down a 20,000-pixel page only those in view get a bitmap, each the
  size of its box (also scrolled to the end and inside a scrolled
  container); a faded box of one item gets none; the bounds keep
  transformed children, far shadows and fixed children; 3,000 nested and
  3,000 sibling faded boxes stay within the layer budget;
* `tests/modern_paint.rs` and `tests/hit_test.rs`: pixel probes for
  rounded corners, gradients, shadows, opacity, transforms, scroll
  containers and sticky positioning, and hit testing;
* `tests/robust.rs`: 10,000 levels of every kind of nesting, tables of
  10,000 cells, 50,000 floats, absurd lengths in every property, and pages
  of the conformance suite cut short and garbled (`FEATHER_MUTATE=1`: all
  of them);
* `tests/speed.rs`: `FEATHER_SPEED=1` prints how long large generated
  pages (deep nesting of positioned boxes and lists among them) and the
  saved novel and WHATWG pages take to lay out (see "Speed");
* `tests/document_text.rs`: a page that draws its text from the document
  draws and dumps what one that keeps a copy does, and none of a
  document's text that changed since layout;
* `tests/probe.rs`: `FEATHER_PROBE=<path or address>` prints the boxes of a
  page, its memory and timing; `FEATHER_PROBE_HTTP=floats/float-001.xht`
  does it for a page of the suite, served as the suite expects;
* `tests/chrome.rs`: `FEATHER_CHROME=<filter>` lists every page whose boxes
  differ from the ones Chrome measured (`feather-reftest chrome`), with the
  first differing element, into `target/layout/chrome-diff.txt`. It counts
  as `feather-reftest boxes` does; that command prints ten examples, this
  one the whole list.
