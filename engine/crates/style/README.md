# feather-style

Selector matching, the cascade and computed values for the Feather engine.
Own code throughout; the only dependencies are `feather-css` (tokens, rules,
selector grammar) and `feather-dom` (the tree).

```text
cargo test  -p feather-style --target-dir target/style -- --nocapture   # scores
cargo run --release -p feather-style --target-dir target/style --example real -- <address>...
cargo run --release -p feather-style --target-dir target/style --example bench
```

## The interface for layout

```rust
use feather_style::{compute, SheetRef, Viewport, Display};

let document = feather_html::parse_document(html);
let sheet = feather_css::parse_stylesheet(css);
let styles = compute(&document, &[SheetRef::new(&sheet)], &Viewport::new(1280.0, 720.0));
let style = styles.get(node);          // &ComputedStyle, for any node
if style.display() == Display::None { /* no box */ }
```

### Entry points

| | |
|---|---|
| `compute(&Document, &[SheetRef], &Viewport) -> Styles` | Styles every element, `::before`/`::after` and text node. The user-agent sheet and the presentational attributes are added by the engine; pass the page's sheets in document order. |
| `SheetRef::new(&Stylesheet)`, `SheetRef::with_media(&Stylesheet, Option<&str>)`, `.in_layer(name)` | One author sheet: its rules, the `media` attribute of its `<link>`/`<style>`, and the layer of the `@import` that brought it in (`""` for an anonymous layer). `feather_viewer::Sheet` maps straight onto `with_media(&s.sheet, s.media.as_deref())`. |
| `Viewport { width, height }` | CSS pixels. `Viewport::new`, `Default` is 1280 by 720. |
| `imports(&Stylesheet) -> Vec<Import>` | The `@import` rules for the loader: `url`, `media`, `layer`, `supports`. Nothing is fetched here. `supports(condition) -> bool` evaluates the `supports` part. |
| `query_selector_all(&Document, root, selector) -> Result<Vec<NodeId>, SelectorError>`, `query_selector`, `matches` | Selectors against the tree; `Selector::parse` + `matches`/`query_all`/`query_first` to reuse a parsed one. The `Result` is the one deviation from the brief: an invalid selector is an error, not an empty list. |
| `census(Option<&Document>, &[SheetRef]) -> DeclarationCounts` | How many declarations of every block (whatever its conditions) are understood; `property_names()` lists the properties; `user_agent_css()` is the built-in sheet. |

### `Styles`

| | |
|---|---|
| `get(NodeId) -> &ComputedStyle` | Never fails. Element: its style. Text node: its parent's inherited properties with everything else initial (`display: inline`, no margins, borders or background), which is also what an anonymous box around it has. Anything else (comment, doctype, the document): the initial style. |
| `try_get(NodeId) -> Option<&ComputedStyle>` | `None` for nodes that have no style of their own. |
| `before(element)`, `after(element) -> Option<&ComputedStyle>` | `Some` exactly when the pseudo-element generates a box: a rule sets `content` to something other than `none`/`normal` and `display` is not `none`. The text is in `style.paint.content` (`Content::Items`: `Text`, `Image`, quotes, `Counter`, `Counters`; `attr()` already replaced). |
| `id(NodeId) -> Option<u32>` | The number of the node's style: equal numbers mean the same style. `unique()` is the table of distinct styles. |
| `custom_property(node, "--name") -> Option<String>`, `custom_property_of(style, name)`, `custom_properties(node)` | Custom properties after `var()` substitution, as CSS text. |
| `stats() -> &Stats`, `memory() -> Memory`, `bytes_per_element()`, `viewport()`, `root_font_size()` | Counts, measured bytes, and what `rem` is. |

### `ComputedStyle`

Nine groups behind `Arc`, all fields public, all values computed (lengths in
CSS pixels as `f32`, colours as `Rgba`, keywords as enums). Only what depends
on layout is left symbolic: percentages, `auto`, and `calc()` with a
percentage; each such type has `resolve(basis)`.

```rust
pub struct ComputedStyle {
    pub font: Arc<Font>, pub text: Arc<Text>,                      // inherited
    pub layout: Arc<Layout>, pub size: Arc<Sizing>, pub margin: Arc<Margin>,
    pub padding: Arc<Padding>, pub border: Arc<Border>, pub paint: Arc<Paint>,
    pub flex: Arc<Flex>,                                            // not inherited
}
pub struct Font   { family: Arc<[FontFamily]>, size: f32, weight: u16, style: FontStyle,
                    variant_caps: FontVariantCaps, stretch: f32, line_height: LineHeight }
pub struct Text   { color: Rgba, text_align, text_indent: LengthPercentage, text_transform,
                    white_space, letter_spacing: f32, word_spacing: f32, word_break,
                    overflow_wrap, tab_size: f32, direction, visibility, cursor,
                    pointer_events, user_select, list_style_type, list_style_position,
                    list_style_image, border_collapse, border_spacing: (f32, f32),
                    caption_side, empty_cells }
pub struct Layout { display: Display, position: Position, float: Float, clear: Clear,
                    top, right, bottom, left: LengthPercentageAuto, z_index: ZIndex,
                    overflow_x, overflow_y: Overflow, vertical_align: VerticalAlign,
                    table_layout, unicode_bidi }
pub struct Sizing { box_sizing: BoxSizing, width, height, min_width, min_height: Size,
                    max_width, max_height: MaxSize, aspect_ratio: AspectRatio }
pub struct Margin { top, right, bottom, left: LengthPercentageAuto }
pub struct Padding{ top, right, bottom, left: LengthPercentage }
pub struct Border { top, right, bottom, left: BorderSide { width: f32, style, color: Color },
                    top_left_radius, top_right_radius, bottom_right_radius,
                    bottom_left_radius: CornerRadius { horizontal, vertical } }
pub struct Paint  { background_color: Color, background_image: BackgroundImage, opacity: f32,
                    text_decoration_line, text_decoration_style, text_decoration_color: Color,
                    text_overflow, outline_width: f32, outline_style, outline_color: Color,
                    outline_offset: f32, object_fit, content: Content }
pub struct Flex   { direction, wrap, grow: f32, shrink: f32, basis: FlexBasis,
                    justify_content, align_items, align_self, align_content,
                    justify_items, justify_self, row_gap, column_gap: Gap, order: i32 }

pub enum LengthPercentage     { Px(f32), Percent(f32), Calc(Arc<CalcNode>) }   // resolve(basis) -> f32
pub enum LengthPercentageAuto { Auto, Px(f32), Percent(f32), Calc(..) }        // resolve(basis) -> Option<f32>
pub enum Size    { Auto, Px, Percent, Calc, MinContent, MaxContent, FitContent } // resolve(basis) -> Option<f32>
pub enum MaxSize { None, Px, Percent, Calc, MinContent, MaxContent, FitContent }
pub enum LineHeight { Normal, Number(f32), Px(f32) }                           // resolve(font_size)
pub enum Display { Inline, Block, InlineBlock, ListItem, None, Contents, FlowRoot, Flex,
                   InlineFlex, Grid, InlineGrid, Table, InlineTable, TableRowGroup,
                   TableHeaderGroup, TableFooterGroup, TableRow, TableColumnGroup,
                   TableColumn, TableCell, TableCaption }
```

Helpers on `ComputedStyle`: `display()`, `color()`, `font_size()`,
`line_height_px()` (`None` for `normal`: the font decides), `background_color()`,
`border_widths()`, `border_colors()`, `outline_color()`,
`text_decoration_color()` (`currentcolor` resolved), `is_positioned()`,
`is_out_of_flow_positioned()`, `is_floating()`, `ptr_eq()`, and
`ComputedStyle::initial()` / `ComputedStyle::inherit_from(parent)` for
anonymous boxes (change a field with `Arc::make_mut(&mut style.layout).display = ...`).

What is already done for layout, so it need not be done again:

- `display` is the used outer type where CSS says so: floats, absolutely
  positioned boxes, the root element and children of flex and grid containers
  are blockified (`inline` to `block`, `inline-flex` to `flex`, ...);
  `position: absolute|fixed` computes `float` to `none`.
- A border or outline whose style is `none`/`hidden` has width 0; `medium` is
  3px, `thin` 1px, `thick` 5px.
- `overflow`: `visible`/`clip` next to a scrolling value become `auto`/`hidden`.
- Logical properties (`margin-inline-start`, `inset-inline`, `padding-block`,
  ...) are mapped to the physical side using the element's `direction`; the
  block axis is always vertical.
- `font-weight: bolder|lighter`, `font-size` keywords, `larger`/`smaller`,
  `em`/`rem`/viewport units and `line-height` percentages are resolved.
- `text-align: match-parent` and the `th` centring rule are resolved.

What layout still has to do: resolve percentages and `auto`; propagate
`text-decoration` to descendants' text (the property is not inherited: use
`TextDecorationLine::union`); look through `display: contents`; apply
`-webkit-center`-style block centring if wanted (it computes to
`TextAlign::Center` only); counters and quotes for `content` and list markers
(the style gives `list_style_type`, there is no `::marker` style).

### How styles are shared

Interning at two levels. Each of the nine groups is looked up by a hash of
its value, so every distinct `Font`, `Margin`, ... exists once and equal
groups are the same allocation (`Arc::ptr_eq`). The whole style, nine
pointers and the custom-property handle (80 bytes), is then looked up in a
table of styles, so equal styles are one entry. A node costs four bytes (the
number of its style in a `Vec<u32>` indexed by `NodeId`); there is no
reference-counted cell per node. Before any of that, an element whose parent
style and list of matching rules equal those of an earlier element takes
that element's style without running the cascade. Custom properties are kept
as text: per element a map handle, maps linked to their parent's and equal
sets of entries stored once.

`Styles::memory()` measures it (node table, style table, the groups with
their heap data, pseudo-element table, custom properties). Per element on
real pages: 19 to 45 bytes, and 280 on github.com, where 61% of it is
custom properties (some 2,500 names, set on many elements; table below).

## What is implemented

**Selectors.** Type, universal, class, id; attribute selectors with all
seven operators and the `i`/`s` flags (and HTML's list of attributes whose
values are case-insensitive); the four combinators; `:root`, `:empty`,
`:first-child`, `:last-child`, `:only-child`, `:nth-child()` and
`:nth-last-child()` with `of S`, the four `-of-type` and `:only-of-type`;
`:not()`, `:is()`, `:where()` (forgiving), `:has()` with relative selectors;
`:link`, `:any-link` (links are never visited); `:checked`, `:disabled`,
`:enabled`, `:required`, `:optional`, `:read-only`, `:read-write`,
`:placeholder-shown` and friends from attributes; `:lang()`, `:dir()`;
`:defined`, `:scope`, `:open`, `:heading`. Every other pseudo-class the
`feather-css` grammar accepts (`:hover`, `:active`, `:focus`,
`:focus-visible`, `:focus-within`, `:target`, `:visited`, ...) parses and
never matches. HTML case
rules: element and attribute names are ASCII case-insensitive for HTML
elements in HTML documents; ids and classes are case-insensitive in quirks
mode. `::before`, `::after` (also with one colon); other pseudo-elements
parse and style nothing.

**Rule lookup.** Each selector is filed under the id, else a class, else the
tag of its rightmost compound, else in a universal bucket; ids, classes and
attribute names that do not occur in the document discard the selector
before the walk (25,806 of 28,389 on github.com). Matching compares
interned integers; sibling indexes are computed once per document.

**Cascade.** Origins (user agent, presentational hints, author, `style`
attribute), `!important` (reversing origins and layers), specificity,
order; `inherit`, `initial`, `unset`, `revert` (to the user-agent value,
also undoing hints), `revert-layer`; `all`. `@media` (types `screen`/`all`;
`width`, `height`, `aspect-ratio` with `min-`/`max-` and range syntax,
`orientation`, `prefers-color-scheme: light`, `prefers-reduced-motion:
no-preference`, `hover`, `pointer`, `resolution` and a few more; unknown
features are false; `not`, `and`, `or`, `only`) and the sheet's `media`
attribute; `@supports` (declarations through the property parser,
`selector()`, `not`/`and`/`or`); `@layer` (statement and block forms,
nesting, anonymous layers, `@import ... layer()` through
`SheetRef::in_layer`); `@import` reported, not fetched; CSS Nesting (`&`,
nested rules, relative selectors, nested `@media`/`@supports`/`@layer`),
done by rewriting `&` to `:is(parent)`. `@font-face`, `@keyframes`,
`@page`, `@namespace`, `@container`, `@property` and unknown at-rules are
skipped and counted.

**User-agent sheet.** `src/ua.css` (584 lines) and `src/ua-quirks.css`,
transcribed from the Rendering section of the HTML standard as read on
2026-11-24, parsed at first use; plus the one rule CSS cannot say (`th`
centred when its parent's `text-align` is initial). Presentational
attributes (`src/hints.rs`): `width`/`height` on images, tables, cells,
columns, `iframe`/`embed`/`object`/`video`/`canvas` (with `aspect-ratio`);
`align`, `valign`, `bgcolor`, `background`, `text`, `border`, `bordercolor`,
`cellspacing`, `cellpadding`, `hspace`/`vspace`, body margins, `nowrap`,
`font` `color`/`size`/`face` (legacy colour and size parsing), `hr`
`size`/`width`/`color`/`noshade`, `hidden`, `dir`, list `type`.

**Properties** (207 names with shorthands and aliases; `property_names()`):
everything in the task list. `display`, `position`, offsets and `inset`,
`float`, `clear`, `box-sizing`, sizes and `aspect-ratio`, `margin`,
`padding`, every `border` longhand and shorthand and `border-radius`,
`outline`, `color`, `background-color`, `background` (colour and first
image), `background-image`, `opacity`, `visibility`, `overflow`, `z-index`,
`font` and its longhands, `line-height`, `text-align`, `text-indent`,
`text-decoration` and longhands, `text-transform`, `white-space`,
`word-spacing`, `letter-spacing`, `word-break`, `overflow-wrap`,
`text-overflow`, `tab-size`, `vertical-align`, `list-style` and longhands,
`content`, `cursor`, `direction`, `unicode-bidi`, table properties, flexbox
and alignment (`flex`, `flex-flow`, `gap`, `place-*`, `order`), the logical
properties, `object-fit`, `pointer-events`, `user-select`. Units: px, em,
rem, ex, ch, pt, pc, in, cm, mm, Q, vw, vh, vmin, vmax (and the `sv*`,
`lv*`, `dv*` forms), %. `calc()`, `min()`, `max()`, `clamp()` with type
checking, kept as a tree only when a percentage is involved. Colours: named,
hex, `rgb()`, `hsl()`, `hwb()` in both syntaxes, `currentcolor`,
`transparent`, system colours. Custom properties and `var()` with fallbacks,
cycle detection, invalid-at-computed-value-time, a bound on expansion;
`env()` (safe-area insets are 0). An invalid declaration is dropped and the
earlier one stays.

## Scores

Measured on 2026-11-24, Windows 11, `cargo 1.92`.

| | |
|---|---|
| Selector matching (`tests/selectors.rs`) | **632/632**: attribute 147, child-indexed 165, combinator 69, `:has()` 94, `:is()`/`:where()`/`:not()` 93, other 30, Selectors 4 examples 34 |
| Cascade (`tests/cascade.rs`) | 40/40 tests: CSS 2.1 chapter 6 examples, Cascade 4 and 5, `@media`, `@supports`, `@layer`, Nesting |
| Computed values (`tests/values.rs`) | 36/36 tests: units, shorthands, fonts, `calc()`, `var()` |
| HTML (`tests/html.rs`) | 16/16 tests: user-agent sheet, hints, pseudo-elements, text nodes, sharing |
| Robustness (`tests/robustness.rs`) | 7/7 tests, no panic: 8,366 css-parsing-tests inputs through the cascade in seven positions, 3,184 truncated sheets, 49,164 random declarations over all 207 properties, `var()` cycles (a ring of 2,000), a document 10,004 deep, sheets nested 10,000 deep |
| Unit tests | 40/40; doctest 1/1 |
| Synthetic page (`--example bench`) | 2,126 elements, 7,500 rules, 26,251 declarations: **59.6 ms** median, 57.1 ms best (release); target was well under 300 ms |

The selector cases are in `tests/data/wpt-selectors.json`: 632 cases in 194
groups, transcribed by hand from 156 files of WPT `css/selectors/` and from
the examples of 17 sections of Selectors 4. They are transcriptions, not the
WPT harness. As a cross-check the expectations were run once in headless
Chrome: 605 agree; the other 27 are features Chrome does not have (the
attribute `s` flag, 23 cases; Selectors 4 forms of `:lang()`, 4 cases) and
rest on the transcription alone.

## Real pages

`cargo run --release -p feather-style --target-dir target/style --example real -- <five addresses>`,
viewport 1280 by 720, 2026-11-24. "Understood" counts every declaration of
every style rule and `style` attribute, whatever `@media` it is in: parsed
into a supported property, kept for `var()`, or a custom property. The pages
change between runs (one of BBC's sheets failed to load in this one).

| page | elements | sheets | style rules | cascade, first (ms) | cascade, best of 5 (ms) | declarations | understood | distinct styles | bytes per element |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| https://en.wikipedia.org/wiki/Web_browser | 4060 | 13 | 1009 | 12.9 | 11.3 | 3390 | 84.19% | 456 | 32.5 |
| https://github.com/ | 2104 | 24 | 27273 | 79.3 | 76.9 | 75372 | 90.40% | 1667 | 280.2 |
| https://news.ycombinator.com/ | 807 | 1 | 53 | 3.1 | 2.0 | 220 | 92.73% | 48 | 19.2 |
| https://www.bbc.com/news | 1643 | 3 | 371 | 5.6 | 3.1 | 1530 | 89.48% | 213 | 34.2 |
| https://developer.mozilla.org/en-US/docs/Web/HTML | 1587 | 17 | 355 | 12.3 | 7.1 | 1207 | 88.65% | 339 | 45.0 |

Almost everything dropped is a property that is not implemented, not a
value that failed to parse (10 of 536 on Wikipedia, 46 of 7,238 on GitHub, 0
elsewhere; those are vendor values, counter styles such as `persian`,
container units, `anchor()` and plain mistakes like `visibility: none`).
The most dropped names: on GitHub `grid-column` 774, `grid-column-start`
673, `transition` 667, `transform` 529, `box-shadow` 421, `grid-row` 414,
`grid-row-start` 340, `grid-template-columns` 272, `grid-area` 232,
`animation` 205, `fill` 157; on Wikipedia `mask-image` 122,
`-webkit-mask-image` 121, `background-size` 22, `mask-size` 21, `filter` 20,
`box-shadow` 17, `background-position` 13, `background-repeat` 13,
`transform` 11; on BBC `grid-column` 56, `grid-template-columns` 33,
`grid-template-rows` 20, `grid-row` 19; on MDN `mask-image` 36, `grid-area`
14, `grid-template-columns` 14. The example prints the twenty most dropped
names per page and samples of the values it rejected.

## What is missing

- **Grid**: `display: grid` is a value, but no `grid-*` property is parsed.
  This is the largest part of what real pages lose.
- **Paint and motion**: `box-shadow`, `transform`, `transition`,
  `animation`, `filter`, `mask-*`, `clip-path`, `background-size`,
  `background-position`, `background-repeat` and further background layers
  (only the colour and the first image are kept), gradients (recorded as
  `BackgroundImage::Other`), `color-mix()`, `lab()`/`oklch()` and relative
  colours, `color-scheme`, SVG properties (`fill`, `stroke`).
- **Generated content**: no `::marker`, `::first-line`, `::first-letter`,
  `::placeholder`, `::selection` styles; no `counter-reset` /
  `counter-increment` / `quotes` (the `content` items name counters and
  quotes, nothing computes them); counter styles beyond the CSS 2.1 ones.
- **At-rules**: `@container` (and `cq*` units), `@scope`, `@property`,
  `@font-face` (skipped: nothing loads fonts), `@namespace` (rules using a
  declared prefix are dropped; `*|` and `|` work).
- **Quirks**: the unitless-length quirk, the hashless colour quirk and the
  body/table quirks beyond what `ua-quirks.css` says.
- **Fonts**: `ex` and `ch` are half an em, no font metrics; `font-variant`
  is only `small-caps`; `font-feature-settings`, `font-kerning` and the like
  are not parsed. The monospace 13px default is not applied.
- **Selectors**: `:valid`, `:invalid`, `:default`, `:indeterminate`,
  `:in-range` and other validity states never match; no `:nth-col()`; no
  namespaces by prefix. There is no ancestor filter, so a page of 20,000
  elements with 30,000 rules takes about 2 s (`bench -- 20000 30000`).
- **Presentational attributes**: body `link`/`vlink`/`alink`, SVG
  `width`/`height`, `<marquee>` beyond its display.
- **Custom properties**: `revert` and `revert-layer` on a custom property
  act as `unset`. `:is()` takes its specificity from the selector as parsed
  by `feather-css`, including alternatives that can never match.
- **Dynamic changes**: styles are computed once for a whole document; there
  is no invalidation or restyle of a subtree.
- Print media, `writing-mode` (the block axis is always vertical),
  `text-wrap`, `hyphens`, multi-column, `zoom`, `appearance`.
