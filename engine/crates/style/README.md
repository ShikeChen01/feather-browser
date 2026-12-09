# feather-style

Computes the final CSS property values for every element, pseudo-element, and text node in a document. In the engine pipeline ([`docs/ARCHITECTURE.md`](../../docs/ARCHITECTURE.md)), it sits between the document tree (`crates/dom`) plus parsed stylesheets (`crates/css`) on the input side and CSS box layout (`crates/layout`) on the output side.

This diagram shows how `crates/style` combines the user-agent sheet, HTML presentational hints, author stylesheets, and inline styles into shared computed styles for layout.

```mermaid
flowchart TD
    ua["User-agent CSS and quirks<br/>src/ua.css"] --> cascade["Match selectors and cascade<br/>src/selector.rs and src/cascade.rs"]
    hints["HTML presentational hints<br/>src/hints.rs"] --> cascade
    author["Parsed author stylesheets<br/>crates/css"] --> cascade
    dom["Document tree<br/>crates/dom"] --> cascade
    cascade --> resolve["Expand var, calc, and units<br/>src/var.rs and src/apply.rs"]
    resolve --> intern["Intern style groups<br/>src/styles.rs"]
    intern --> out["Shared ComputedStyle table<br/>to crates/layout"]
```

Selector matching, the cascade and computed values for the Feather engine.
Own code throughout; the only dependencies are `feather-css` (tokens, rules,
selector grammar), `feather-dom` (the tree) and `feather-url` (resolving
`url()` addresses against a base).

```text
cargo test  -p feather-style --target-dir target/style -- --nocapture   # scores, CSS 2.1 property table
cargo run --release -p feather-style --target-dir target/style --example real -- <address>...
cargo run --release -p feather-style --target-dir target/style --example bench
cargo run --release -p feather-style --target-dir target/style --example css2_census   # CSS 2 test suite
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
| `compute(&Document, &[SheetRef], &Viewport) -> Styles` | Styles every element, its pseudo-elements and every text node. The user-agent sheet and the presentational attributes are added by the engine; pass the page's sheets in document order. Quirks mode is taken from `Document::quirks_mode()`. |
| `compute_with(&Document, &[SheetRef], &Viewport, &Options) -> Styles` | The same with what a browser knows besides the document (next table). `compute` is `compute_with` with no font metrics, no document base and `monospace_font_size: 16.0`. |
| `SheetRef::new(&Stylesheet)`, `SheetRef::with_media(&Stylesheet, Option<&str>)`, `.in_layer(name)`, `.with_base(address)` | One author sheet: its rules, the `media` attribute of its `<link>`/`<style>`, the layer of the `@import` that brought it in (`""` for an anonymous layer), and the sheet's own address (field `base: Option<&str>`), against which its `url()` values are resolved. `feather_viewer::Sheet` maps straight onto `with_media(&s.sheet, s.media.as_deref())`. |
| `compute_animated(&Document, &[SheetRef], &Viewport, &Options, Option<&InteractionState>, &mut Animations) -> Styles` | The same with CSS animations and transitions running on the host's timeline (next section). Plain `compute_with` never looks at animations. |
| `serialize_motion(&ComputedStyle, name) -> Option<String>` | `getComputedStyle` for the 13 `transition-*`/`animation-*` longhands and the `transition` and `animation` shorthands. |
| `media_matches(query: &str, &Viewport) -> bool` | The test made for `SheetRef::media`, for a caller with more media conditions on a sheet than a `SheetRef` takes. Empty or white space: true. A list in which no query parses: false. |
| `Viewport { width, height }` | CSS pixels. `Viewport::new`, `Default` is 1280 by 720. |
| `imports(&Stylesheet) -> Vec<Import>` | The `@import` rules for the loader: `url`, `media`, `layer`, `supports`. Nothing is fetched here. `supports(condition) -> bool` evaluates the `supports` part. |
| `query_selector_all(&Document, root, selector) -> Result<Vec<NodeId>, SelectorError>`, `query_selector`, `matches` | Selectors against the tree; `Selector::parse` + `matches`/`query_all`/`query_first` to reuse a parsed one. The `Result` is the one deviation from the brief: an invalid selector is an error, not an empty list. |
| `census(Option<&Document>, &[SheetRef]) -> DeclarationCounts` | How many declarations of every block (whatever its conditions) are understood; `property_names()` lists the properties; `user_agent_css()` is the built-in sheet. |

### Animations and transitions (CSS Animations 1, CSS Transitions 1)

`Animations` is the document timeline with what runs on it, owned by the
host; style never reads a clock. `src/animation.rs` is the timing model of
Web Animations 1 (phases, fill, direction, iterations, `f64` milliseconds,
so `-1e16s` delays work); `src/cascade/animate.rs` puts the values in the
cascade as the animation and transition origins: after the element's own
declarations, under `!important`, inherited by descendants. An animated
`font-size` is applied before the lengths that depend on it, so `em`
follows it.

| | |
|---|---|
| `Animations::new()`, `time()` | An empty timeline at 0 ms. It allocates nothing until some element declares an animation or a transition (`memory()` is 0 for a static page). |
| `tick(now_ms) -> Tick { changed: Vec<(NodeId, PseudoElement)> }` | Moves the clock (never back) and names the elements whose animated style may differ: restyle when it is not empty. |
| `next_change() -> Option<f64>`, `is_idle()` | When something next changes: the current time while anything runs, the end of a delay while one waits, `None` when nothing will (no animations, only paused or finished ones). Schedule frames only while it is `Some`. |
| `take_events() -> Vec<AnimationEvent>` | `transitionrun/start/end/cancel` and `animationstart/iteration/end/cancel`, in order: `node`, `pseudo`, `kind` (`event_type()`, `is_transition()`), `name` (animation name or property), `elapsed_time` (s), `timeline_time` (ms). |
| `running() -> Vec<AnimationInfo>` | For `getAnimations()`: element, transition, CSS or script animation, name, start time, current time, paused, the timing (duration, delay, iterations, `fill`, `direction`, rate, end) and the progress now. Cancelled animations are not listed. |
| `control(node, pseudo, AnimationKey, AnimationControl) -> bool` | What Web Animations' `Animation` does to one: `Pause`, `Play` (a finished one starts over), `Cancel` (a CSS animation stays idle while its name stays listed, with an `animationcancel` event; a transition or script animation is dropped), `Finish`, `Seek(ms)`, `Rate(r)` (keeps the current time). Script's pause or play then beats `animation-play-state`. Shows at the next styling. |
| `add_script_animation(node, pseudo, keyframes_name, &ScriptTiming) -> u64` | `Element.animate()`: an animation on the `@keyframes` rule of that name (the host puts it in a sheet it styles with), composited over the CSS animations, firing no CSS events, until cancelled or the element goes. |

What it does: `@keyframes` and `@-webkit-keyframes` (ident or string names,
`from`/`to`/percentages, lists of selectors, per-keyframe
`animation-timing-function`, `!important` and `animation-*` declarations
dropped, the last rule of a name in the highest layer wins); missing
`0%`/`100%` keyframes take the underlying value; `var()` and CSS-wide
keywords in keyframes; the 13 longhands with lists, the shorthands
(`-webkit-` spellings too) and `cubic-bezier()`, `steps()` (every
position, the before flag), `linear()` and the keywords; times in `calc()`
with `infinity`. Animations start, update their timing and play state and
are cancelled by name and position; `display: none` on the element or an
ancestor cancels; `::before` and `::after` animate. Transitions start from
the difference between the after-change style and the one of the last
styling, for `all`, names and shorthands, with reversing shortened as
section 3 says and `transition-behavior: allow-discrete`.

### `zoom` (CSS Viewport 1)

`zoom` (`normal`, a number or a percentage, also as a math function;
`0` is 1) is kept in `layout.zoom`; the effective zoom, the product of the
element's and its ancestors', in `font.zoom` (1 without `zoom`, so a page
without it pays nothing). Every computed length is multiplied by the
effective zoom (`LengthContext::zoom`): absolute and viewport units, and
font-relative units from the unzoomed font size, line height and root
font size, so `em` is never zoomed twice; `font-size` keywords, `larger`
and `smaller`, `ex`/`ch` from font metrics and the `medium` border width
too. An element whose effective zoom differs from its parent's rescales
what it inherits (`font-size`, `line-height`, `text-indent`,
`letter-spacing`, `word-spacing`, `border-spacing`) and what it takes by
`inherit` (those and the box lengths: sizes, insets, margins, padding,
border and outline widths). Layout then works in zoomed pixels; it
multiplies pictures' natural sizes and the 300 by 150 default object size
by the zoom. Not done: an animated `zoom` does not change the effective
zoom; `rlh`; SVG.

### The CSSOM sheet model (`src/cssom.rs`)

What the runtime's `CSSStyleSheet` and `CSSRule` objects are made from:
plain data, so the host keeps no style internals alive.

| | |
|---|---|
| `cssom_rules(&Stylesheet) -> Vec<CssomRule>` | A sheet's rules as CSSOM sees them: style rules (selector serialized per CSSOM 6.7.1, declarations, nested rules), `@import` (href, layer, `supports()`, media list), `@media`, `@supports`, `@container`, `@layer` blocks and statements, `@font-face`, `@page`, `@keyframes` (keyframe selectors as percentages), `@namespace`, `@counter-style`, `@property`, `@font-palette-values`, `@starting-style`, `@scope`, nested declarations. |
| `cssom_parse_rule(text, RuleContext, &Namespaces) -> Result<CssomRule, RuleError>` | `insertRule`'s parse: one rule, nothing after it; `@import` and `@namespace` only at the top. |
| `cssom_declarations`, `cssom_value`, `cssom_selector`, `cssom_media`, `cssom_keyframe_selector` | `style.cssText`, one property's value, `selectorText`, `media.mediaText` (an invalid query is `not all`), `keyText`, serialized as CSSOM says. |

Interpolation (`src/interpolate.rs`): numbers, integers, lengths,
percentages and mixed ones as `calc()`, colours (premultiplied sRGB,
`currentcolor` resolved on each side), `font-weight`, `line-height`,
`z-index`, `visibility`, sizes, corner radii, background position and
size, `aspect-ratio`, `clip`, `box-shadow` lists (padded with transparent
shadows), `transform` lists (matching functions pairwise, the rest as
decomposed 2D matrices); everything else is discrete. Values an easing
overshoots are clamped (opacity, widths, sizes, padding).

### `Options` (for `compute_with`)

```rust
pub struct Options<'a> {
    pub font_metrics: Option<&'a dyn FontMetrics>,   // default None
    pub document_base: Option<&'a str>,              // default None
    pub monospace_font_size: f32,                    // default 13.0 (DEFAULT_MONOSPACE_FONT_SIZE)
}
// Options::new() == Options::default();
// .with_font_metrics(&dyn FontMetrics) .with_document_base(&str) .with_monospace_font_size(f32)

pub trait FontMetrics {
    /// (x-height, advance of "0"), both in CSS pixels; None: half an em each.
    fn metrics(&self, families: &[FontFamily], size: f32, weight: u16, style: FontStyle)
        -> Option<(f32, f32)>;
    /// Advance height of an upright "0" (`ch` in vertical upright text);
    /// default None: one em.
    fn upright_zero_advance(&self, families: &[FontFamily], size: f32, weight: u16,
        style: FontStyle) -> Option<f32> { None }
}
```

| | |
|---|---|
| `font_metrics` | Makes `ex` the x-height and `ch` the advance of "0" of the element's own font, and of the parent's font in `font-size` (as `em` there). Asked once per distinct (families, size, weight, style), and only for elements whose declarations use `ex` or `ch`. An answer that is `None`, not finite or negative becomes half an em. In an element whose `writing-mode` is vertical and whose `text-orientation` is `upright`, `ch` is the advance height of an upright "0" instead (CSS Values 4 §6.1.1), from `upright_zero_advance`, one em when it answers `None`. With Ahem (x-height 0.8em), `font: 20px Ahem; width: 5ex` is 80px. Not used in `@media` conditions, where both stay half the initial font size. |
| `document_base` | The document's address (or what `<base href>` says), an absolute URL. `url()` in `style` attributes, in the `background` attribute and in sheets without a base of their own (`<style>` elements) is resolved against it; sheets with `SheetRef::with_base` use theirs. `BackgroundImage::Url`, `ListStyleImage::Url` and `ContentItem::Image` then hold absolute addresses. Without a usable base (none, or not an absolute URL) the address stays as written, and so does an address that cannot be joined. |
| `monospace_font_size` | What `font-size: medium` is when `font-family` is `monospace` alone: 13px in browsers. A size that still is a multiple of `medium` (a keyword, or `em`, `%`, `larger`, `smaller` of such a size, however far inherited) follows when the family changes to or from `monospace`: `<pre>`, `<code>`, `<kbd>`, `<samp>`, `<tt>` are 13px in a 16px page, `code { font-size: 2em }` 26px, `<code><span style="font-family: serif">` 16px again. `font-family: monospace, monospace` and `Courier, monospace` are not "monospace alone". `16.0` turns the rule off. |

Quirks mode has no option: unitless lengths, hashless colours and the quirks
user-agent rules apply exactly when `document.quirks_mode()` is
`QuirksMode::Quirks`, in `compute` and `compute_with` alike.

### `Styles`

| | |
|---|---|
| `get(NodeId) -> &ComputedStyle` | Never fails. Element: its style. Text node: its parent's inherited properties with everything else initial (`display: inline`, no margins, borders or background), which is also what an anonymous box around it has. Anything else (comment, doctype, the document): the initial style. |
| `try_get(NodeId) -> Option<&ComputedStyle>` | `None` for nodes that have no style of their own. |
| `before(element)`, `after(element) -> Option<&ComputedStyle>` | `Some` exactly when the pseudo-element generates a box: a rule sets `content` to something other than `none`/`normal` and `display` is not `none`. The text is in `style.paint.content` (`Content::Items`: `Text`, `Image`, quotes, `Counter`, `Counters`; `attr()` already replaced). |
| `first_line(element) -> Option<&ComputedStyle>` | `Some` exactly when a rule with `::first-line` (or `:first-line`) matches the element. Inherits from the element; of the rules' declarations only the properties that apply to a first line count (font properties, `line-height`, `color`, the background properties, `word-spacing`, `letter-spacing`, `text-decoration` and longhands, `vertical-align`, `text-transform`); everything else is initial. |
| `first_letter(element) -> Option<&ComputedStyle>` | `Some` exactly when a rule with `::first-letter` (or `:first-letter`) matches. Inherits from the element's `first_line` style if there is one, else from the element. Applicable: what applies to a first line, and `float`, margins, padding, borders. With a `float` the style's `display` is `block`, otherwise `inline`. |
| `marker(element) -> Option<&ComputedStyle>` | `Some` when the element computes to `display: list-item` and a rule with `::marker` matches. Inherits from the list item, starts from `unicode-bidi: isolate; white-space: pre; text-transform: none`; applicable: font properties, `line-height`, `color`, `text-transform`, `letter-spacing`, `word-spacing`, `white-space`, `direction`, `unicode-bidi`, `content`. `paint.content`: `Normal` = what the item's `list-style-image`/`list-style-type` say, `None` = no marker, `Items` = this instead. |
| `marker_or_default(element) -> ComputedStyle` | `marker(element)` or, when no rule matches, what the list item's own style implies: `ComputedStyle::marker_from(&item_style)`. Built on each call. |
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
                    // + size_keyword() -> Option<f32>, is_monospace()
pub struct Text   { color: Rgba, text_align, text_indent: LengthPercentage, text_transform,
                    white_space, letter_spacing: f32, word_spacing: f32, word_break,
                    overflow_wrap, tab_size: f32, direction, visibility, cursor,
                    pointer_events, user_select, list_style_type, list_style_position,
                    list_style_image, border_collapse, border_spacing: (f32, f32),
                    caption_side, empty_cells,
                    extra: Extra<TextExtra> }                       // new
pub struct TextExtra { quotes: Quotes, orphans: i32, widows: i32 }  // new, inherited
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
                    outline_offset: f32, object_fit, content: Content,
                    background_repeat: BackgroundRepeat,            // new
                    background_attachment: BackgroundAttachment,    // new
                    extra: Extra<PaintExtra> }                      // new
pub struct PaintExtra { background_position: BackgroundPosition, clip: Clip,   // new, not inherited
                    counter_reset, counter_increment, counter_set: CounterList,
                    page_break_before, page_break_after: PageBreak,
                    page_break_inside: PageBreakInside }
pub struct Flex   { direction, wrap, grow: f32, shrink: f32, basis: FlexBasis,
                    justify_content, align_items, align_self, align_content,
                    justify_items, justify_self, row_gap, column_gap: Gap, order: i32,
                    grid: Extra<Grid> }                             // lazy, out-of-line
pub struct Grid   { template_columns, template_rows: GridTrackList,
                    template_areas: GridTemplateAreas,
                    auto_columns, auto_rows: GridAutoTracks, auto_flow: GridAutoFlow,
                    column_start, column_end, row_start, row_end: GridLine }

pub enum LengthPercentage     { Px(f32), Percent(f32), Calc(Arc<CalcNode>) }   // resolve(basis) -> f32; CalcNode::to_css() serializes per CSS Values 4
pub enum LengthPercentageAuto { Auto, Px(f32), Percent(f32), Calc(..) }        // resolve(basis) -> Option<f32>
pub enum Size    { Auto, Px, Percent, Calc, MinContent, MaxContent, FitContent } // resolve(basis) -> Option<f32>
pub enum MaxSize { None, Px, Percent, Calc, MinContent, MaxContent, FitContent }
pub enum LineHeight { Normal, Number(f32), Px(f32) }                           // resolve(font_size)
pub enum Display { Inline, Block, InlineBlock, ListItem, None, Contents, FlowRoot, Flex,
                   InlineFlex, Grid, InlineGrid, Table, InlineTable, TableRowGroup,
                   TableHeaderGroup, TableFooterGroup, TableRow, TableColumnGroup,
                   TableColumn, TableCell, TableCaption }

// New with the CSS 2.1 work:
pub enum BackgroundRepeat     { Repeat, RepeatX, RepeatY, NoRepeat }           // repeats_x(), repeats_y()
pub enum BackgroundAttachment { Scroll, Fixed, Local }
pub struct BackgroundPosition { x, y: LengthPercentage }                       // INITIAL is 0% 0%
pub enum Clip                 { Auto, Rect(Box<ClipRect>) }                    // rect() -> Option<&ClipRect>
pub struct ClipRect           { top, right, bottom, left: Option<f32> }        // None is `auto`; px from the
                                                                               // top and left border edges
pub struct CounterValue       { name: Arc<str>, value: i32 }
pub struct CounterList        // derefs to [CounterValue]; NONE, new(Vec), as_slice()
pub enum Quotes               { None, Pairs(Arc<[(Arc<str>, Arc<str>)]>) }     // english(), open(depth), close(depth)
pub enum PageBreak            { Auto, Always, Avoid, Left, Right }
pub enum PageBreakInside      { Auto, Avoid }
```

`Extra<T>` holds the values that hardly any element sets behind one pointer,
which is empty while all of them are initial; it dereferences to `T`, so
reading is `style.paint.extra.clip`, `style.text.extra.quotes` (and writing,
for an anonymous box, `Arc::make_mut(&mut style.paint).extra.clip = ...`).
`ComputedStyle` has shortcuts that hide the path: `clip()`,
`background_position()`, `counter_reset()`, `counter_increment()`,
`counter_set()` (each `&[CounterValue]`), `quotes()`, `grid()`, and
`grid_template_columns()` / `grid_template_rows()` / `grid_template_areas()` /
`grid_auto_columns()` / `grid_auto_rows()` / `grid_auto_flow()` /
`grid_column_start()` / `grid_column_end()` / `grid_row_start()` /
`grid_row_end()`.

What the new values mean:

- **Backgrounds.** `background-repeat`, `background-attachment` and
  `background-position` are longhands and parts of `background`, in any
  order; the shorthand resets the ones it omits (`background: red` after
  `background-repeat: no-repeat` repeats again). A position is computed to an
  offset pair: keywords become percentages, `right 10px` becomes
  `calc(100% - 10px)`; the percentage refers to the positioning area minus
  the image, as CSS says, which is layout's subtraction. The one- to
  four-value forms are read. **Several layers:** every layer has to be valid
  or the declaration is dropped; the first (topmost) layer's image, repeat,
  attachment and position are kept and the others are discarded; in the
  shorthand the colour comes from the last layer, the only place it is
  allowed. `background-size`, `background-origin` and `background-clip` are
  accepted inside the shorthand and not kept; as longhands they are unknown
  properties.
- **`clip`.** `rect()` with commas or spaces, `auto` components, negative
  lengths; `auto`. `em`/`ex` are resolved against the element's font.
- **Counters.** The three lists are what was written, in order, with the
  default integer filled in (0 for `counter-reset` and `counter-set`, 1 for
  `counter-increment`); `none` is the empty list. A name used twice appears
  twice. The implicit `list-item` counter is partly in the style: the
  user-agent sheet gives `ol, ul, menu { counter-reset: list-item }`,
  `<ol start=5>` gives `counter-reset: list-item 4`, `<li value=7>` gives
  `counter-set: list-item 7`; the `list-item 1` every list item adds is
  layout's (it is not in `counter_increment`). `counter()`/`counters()` in
  `content` take every CSS 2.1 `list-style-type` (`lower-latin` and
  `upper-latin` are stored as `LowerAlpha` and `UpperAlpha`).
- **Quotes.** Pairs of strings, outermost first; `Quotes::open(depth)` and
  `close(depth)` pick the pair for a nesting depth (the last pair repeats).
  The initial value and `auto` are the English marks, `Quotes::english()`:
  `“ ”` then `‘ ’`.
- **Paged media.** `page-break-*`, `orphans`, `widows` are computed and
  nothing uses them.

Helpers on `ComputedStyle`: `display()`, `color()`, `font_size()`,
`line_height_px()` (`None` for `normal`: the font decides), `background_color()`,
`border_widths()`, `border_colors()`, `outline_color()`,
`text_decoration_color()` (`currentcolor` resolved), `is_positioned()`,
`is_out_of_flow_positioned()`, `is_floating()`, `ptr_eq()`, and
`ComputedStyle::initial()` / `ComputedStyle::inherit_from(parent)` for
anonymous boxes (change a field with `Arc::make_mut(&mut style.layout).display = ...`),
and `ComputedStyle::marker_from(list_item)` for a marker no rule styles.

What is already done for layout, so it need not be done again:

- `display` is the used outer type where CSS says so: floats, absolutely
  positioned boxes, the root element and children of flex and grid containers
  are blockified (`inline` to `block`, `inline-flex` to `flex`, ...);
  `position: absolute|fixed` computes `float` to `none`.
- A border or outline whose style is `none`/`hidden` has width 0; `medium` is
  3px, `thin` 1px, `thick` 5px.
- `overflow`: `visible`/`clip` next to a scrolling value become `auto`/`hidden`.
- `writing-mode` (`horizontal-tb`, `vertical-rl`, `vertical-lr`,
  `sideways-rl`, `sideways-lr`, and the SVG 1.1 values `lr`, `lr-tb`, `rl`,
  `rl-tb`, `tb`, `tb-rl`), `text-orientation` and `text-combine-upright`
  (`none`, `all`, `digits <2..4>`) are inherited, in `text`, with their `-webkit-` aliases.
- The logical properties of CSS Logical 1 (`margin-inline-start`,
  `inset-block`, `border-block-end-color`, `min-block-size`,
  `border-start-end-radius`, ...: 36 longhands and their shorthands) are
  mapped to the physical property for the element's own `writing-mode`
  and `direction` (Writing Modes 3, 6.4) when the cascade applies them, so
  a logical and a physical declaration of the same side follow cascade
  order.
- `font-weight: bolder|lighter`, `font-size` keywords, `larger`/`smaller`,
  `em`/`rem`/viewport units and `line-height` percentages are resolved;
  `em` and `ex` in `font-size` refer to the parent's font.
- `text-align: match-parent` and the `th` centring rule are resolved.
- Pseudo-element styles hold only what applies to them and already inherit
  from the right style (the first letter from the first line).

What layout still has to do: resolve percentages and `auto`; propagate
`text-decoration` to descendants' text (the property is not inherited: use
`TextDecorationLine::union`); look through `display: contents`; apply
`-webkit-center`-style block centring if wanted (it computes to
`TextAlign::Center` only); run the counters and the quote depth (the style
gives the lists and the pairs, nothing counts); decide which boxes have a
first formatted line and a first letter, including the first line of a block
that lies inside a descendant block (then both elements' `first_line` styles
apply) and the punctuation that belongs to the letter; position the
background image from the percentage offsets; apply `clip` to absolutely
positioned boxes only.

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

The values that few elements set (`TextExtra`, `PaintExtra`) are out of
line: the group has one pointer, empty until an element sets one of them,
so a property like `clip` costs the other elements nothing but that
pointer. Two `Extra`s compare and hash by value, allocated or not; the
allocation itself is not interned (two different `Paint` groups with the
same `counter-reset` each have their own `PaintExtra`, sharing the list).
The `::first-line`, `::first-letter` and `::marker` styles are in the same
table of styles and the same side table as `::before` and `::after`.

`Styles::memory()` measures it (node table, style table, the groups with
their heap data, pseudo-element table, custom properties). Per element on
real pages: 20 to 46 bytes, and 283 on github.com, where 60% of it is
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
`:defined`, `:scope`, `:open`, `:heading`. The pseudo-classes of user
action, `:hover`, `:active`, `:focus`, `:focus-within` and
`:focus-visible`, match through `compute_with_state`, `matches_with_state`
and `query_selector_with_state` with an `InteractionState` (the hovered,
pressed and focused elements); its `ElementState` answers `:checked`,
`:indeterminate`, `:disabled`, `:valid`, `:invalid` and
`:placeholder-shown` from live form state before the attributes do
(`feather-viewer` passes `feather-forms`' `FormState`). Without a state
(`compute`, `compute_with`) they never match, as on a page nobody uses.
`Styles::state_dependencies()` says which of `:hover`, `:active` and the
focus pseudo-classes the cascade had to ask about, and
`Styles::same_as()` compares two results, so a viewer restyles and lays
out again only when a change of state can show. Every other pseudo-class
the `feather-css` grammar accepts (`:target`, `:visited`, ...) parses and
never matches. HTML case
rules: element and attribute names are ASCII case-insensitive for HTML
elements in HTML documents; ids and classes are case-insensitive in quirks
mode. `::before`, `::after`, `::first-line`, `::first-letter` (all four also
with one colon) and `::marker`; other pseudo-elements parse and style
nothing.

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
done by rewriting `&` to `:is(parent)`. `@keyframes` is read (above).
`@font-face`, `@page`, `@namespace`, `@container`, `@property` and unknown at-rules are
skipped and counted.

**User-agent sheet.** `src/ua.css` (585 lines) and `src/ua-quirks.css`,
transcribed from the Rendering section of the HTML standard as read on
2026-11-24, parsed at first use; plus the one rule CSS cannot say (`th`
centred when its parent's `text-align` is initial). Presentational
attributes (`src/hints.rs`): `width`/`height` on images, tables, cells,
columns, `iframe`/`embed`/`object`/`video`/`canvas` (with `aspect-ratio`);
`align`, `valign`, `bgcolor`, `background` (resolved against the document
base), `text`, `border`, `bordercolor`, `cellspacing`, `cellpadding`,
`hspace`/`vspace`, body margins, `nowrap`, `font` `color`/`size`/`face`
(legacy colour and size parsing), `hr` `size`/`width`/`color`/`noshade`,
`hidden`, `dir`, list `type`, `ol start`, `li value`. `<body link vlink
alink>` set what the system colours `LinkText`, `VisitedText` and
`ActiveText` mean in the document, through which the user-agent sheet
colours links (`:visited` and `:active` never match, so only `link` shows).

For the CSS 2.1 work the Rendering section was read again on 2026-11-25 from
15.3 through 15.4.4 (non-replaced and replaced elements), with 15.5.5
(`details`/`summary`), 15.8 and 15.9, against `ua.css` and `hints.rs`. What
that changed: the `body` `link`/`vlink`/`alink` attributes (15.3.2); the
`list-item` counter rules, `ol start` and `li value` (15.3.7, 15.5.5); the
quirks-mode rule that a `td`/`th` with `nowrap` and a `width` attribute
that is a length wraps normally (15.3.8); and the 3px margins of `img[align]`,
which the standard has in quirks mode only and the sheet had always (15.4.2).
The monospace elements (15.3.4) get `font-family: monospace` from the
standard; that they come out at 13px is the browsers' rule in
`Options::monospace_font_size`. What it found and left: 15.3.9, the
margin-collapsing quirks (they depend on boxes, so they are layout's), and
`ol reversed`. Not read again: 15.5 apart from 15.5.5 (widgets), 15.6
(frames) and 15.7; the sheet's rules for those are from the first
transcription.

**Quirks mode** (documents whose `quirks_mode()` is `Quirks`; not
limited-quirks). The unitless length quirk (Quirks Mode 3.2, CSS Values 4
appendix C): a plain number is pixels in declarations of `width`, `height`,
`min-width`, `min-height`, `max-width`, `max-height`, `top`, `right`,
`bottom`, `left`, `margin`, `padding` and their four longhands each,
`border-width` and its four longhands, `border-spacing`, `font-size`,
`letter-spacing`, `word-spacing`, `text-indent`, `vertical-align`,
`background-position` and `clip` (inside its `rect()`): 33 names,
`QUIRKY_LENGTH_PROPERTIES` in `src/parse.rs`. The hashless colour quirk
(Quirks Mode 3.1, CSS Color 4 appendix B): hexadecimal digits without `#`
in `color`, `background-color`, `border-color` and its four longhands, 7
names; the value is read as the specification says (an identifier of three
or six digits as it stands, a number or dimension padded on the left to six
digits), so `0000ff` is blue and `00f` is `#00000f`. Both go by the name
the declaration was written with: they do not apply in `border`, `background`, `font`, `outline` and
the other shorthands, in the logical properties, or inside `calc()` and
other functions, and an `@supports` condition sees them only for those
names. The other quirks of the Quirks Mode standard are about layout
(3.3 to 3.10, 3.13) or are not done (3.11 text decoration into tables,
3.12 tables inherit `color` from `body`, 4.1 `:active`/`:hover`).

**Properties** (235 names with shorthands and aliases; `property_names()`):
all 95 non-aural properties of the CSS 2.1 property table (appendix F) with
all their values, and what the task list had beyond them. `display`,
`position`, offsets and `inset`, `float`, `clear`, `clip`, `box-sizing`, sizes and `aspect-ratio`, `margin`,
`padding`, every `border` longhand and shorthand and `border-radius`,
`outline`, `color`, `background-color`, `background-image`,
`background-repeat`, `background-attachment`, `background-position` and
`background` (first layer), `counter-reset`, `counter-increment`,
`counter-set`, `quotes`, `page-break-before`, `page-break-after`,
`page-break-inside`, `orphans`, `widows`, `opacity`, `visibility`,
`overflow`, `z-index`,
`font` and its longhands, `line-height`, `text-align`, `text-indent`,
`text-decoration` and longhands, `text-transform`, `white-space`,
`word-spacing`, `letter-spacing`, `word-break`, `overflow-wrap`,
`text-overflow`, `tab-size`, `vertical-align`, `list-style` and longhands,
`content`, `cursor`, `direction`, `unicode-bidi`, table properties, flexbox,
CSS Grid Level 1 (`grid-template-columns`, `grid-template-rows`,
`grid-template-areas`, `grid-template`, `grid-auto-columns`, `grid-auto-rows`,
`grid-auto-flow`, `grid`, `grid-column-*`, `grid-row-*`, `grid-column`,
`grid-row`, `grid-area`), `subgrid` in `grid-template-columns`/`-rows` (and through
`grid-template` and `grid`) with its line-name lists and one
`repeat(auto-fill, ...)` (`GridTrackList::Subgrid(SubgridNames)`), `contain`
(`Containment` bits, `strict` and `content` expanded) and `container-type`
in `paint.extra`, read together through `PaintExtra::containment()`, alignment (`flex`, `flex-flow`, `gap`, `place-*`,
`order`), the logical properties, `object-fit`, `object-position`, `image-rendering`, `pointer-events`, `user-select`. Units: px, em,
rem, ex, ch, pt, pc, in, cm, mm, Q, vw, vh, vmin, vmax (and the `sv*`,
`lv*`, `dv*` forms), %. `calc()`, `min()`, `max()`, `clamp()` with type
checking, kept as a tree only when a percentage is involved. Colours: named,
hex, `rgb()`, `hsl()`, `hwb()` in both syntaxes, `currentcolor`,
`transparent`, system colours. Custom properties and `var()` with fallbacks,
cycle detection, invalid-at-computed-value-time, a bound on expansion;
`env()` (safe-area insets are 0). An invalid declaration is dropped and the
earlier one stays.

## Scores

Measured on 2026-11-25, Windows 11, `cargo 1.92`.

| | |
|---|---|
| Selector matching (`tests/selectors.rs`) | **632/632**: attribute 147, child-indexed 165, combinator 69, `:has()` 94, `:is()`/`:where()`/`:not()` 93, other 30, Selectors 4 examples 34 |
| Cascade (`tests/cascade.rs`) | 40/40 tests: CSS 2.1 chapter 6 examples, Cascade 4 and 5, `@media`, `@supports`, `@layer`, Nesting |
| Computed values (`tests/values.rs`) | 39/39 tests: units, shorthands, fonts, `calc()`, `var()`, `object-position`, `image-rendering` |
| HTML (`tests/html.rs`) | 16/16 tests: user-agent sheet, hints, pseudo-elements, text nodes, sharing |
| CSS 2.1 additions (`tests/css2.rs`) | 28/28 tests: backgrounds, `clip`, counters, quotes, paged media, `::first-line`, `::first-letter`, `::marker`, font metrics, monospace 13px, body attributes, quirks lengths and colours, `url()` bases |
| User action and form state (`tests/interaction.rs`) | 7/7 tests: `:hover`/`:active` on the element and its ancestors, `:focus`, `:focus-within`, `:focus-visible`, `ElementState` over attributes, `matches_with_state`/`query_selector_with_state`, foreign and stale nodes, `state_dependencies()` and `same_as()` |
| CSS Grid Level 1 and 2 (`tests/grid.rs`) | 12/12 tests: `subgrid` with line names and `auto-fill`, invalid subgrids dropped, track lists (`fr`, `minmax()`, `fit-content()`, `repeat()` with `auto-fill`/`auto-fit` and safe repeat capping, `[line-names]`), `grid-template-areas` validation, `grid-auto-*`, line placements, `grid-template`/`grid`/`grid-column`/`grid-row`/`grid-area` shorthands, `@supports`, `var()`, font metrics, zero non-grid overhead |
| Animations and transitions (`tests/animations.rs`) | 21/21 tests: longhands and shorthands parsed and serialized, keyframes on the timeline, neutral keyframes, fill modes, `em` under an animated `font-size`, `!important` over animations, per-keyframe easing, paused and negative delays, inheritance, `::after`, `display: none`, transitions started, reversed and delayed, `allow-discrete`, events, nothing held for a static page, script's control of CSS animations (pause, seek, rate, cancel, finish) and script animations on named keyframes; unit tests for easing, the timing model and interpolation in `src/` |
| WPT `css/css-animations`, `css/css-transitions` (`feather-reftest --suite ...`) | **9/17** and **1/1** of the reftests that run without script, taken at time 0 (2026-11-30). Not passing: four need shadow-tree `@keyframes`, one needs both shadow trees and anchor positioning, two need SVG transforms and one needs `:visited`. 20 and 5 need script. |
| CSS 2.1 property table (`tests/css21.rs`) | **95 of 95** properties, 783 of 783 values; 89 of 89 invalid values dropped (below) |
| Robustness (`tests/robustness.rs`) | 7/7 tests, no panic: 8,366 css-parsing-tests inputs through the cascade in seven positions, 3,187 truncated sheets, 49,840 random declarations over all 220 properties, `var()` cycles (a ring of 2,000), a document 10,004 deep, sheets nested 10,000 deep |
| Robustness of the additions (`tests/robustness_css2.rs`) | 7/7 tests, no panic: 4,816 random values in the 28 CSS 2 properties in standards and quirks mode, on elements and on every pseudo-element; every one of the 220 properties on every pseudo-element (9,860 declarations); 198 runs with hostile options (a metrics provider answering NaN, infinities and negatives, junk base addresses, sizes and viewports); 1,593 truncations of a CSS 2 sheet; 305 css-parsing-tests inputs as values; a document 10,004 deep with a first line and a first letter at every level and 5,000 markers; `media_matches` on junk queries |
| Unit tests | 40/40; doctests 4/4 |
| Synthetic page (`--example bench`) | 2,126 elements, 7,500 rules, 26,251 declarations: **61 to 62 ms** median, 59 to 60 ms best (release, machine otherwise idle; it was 60.4 and 56.6 before the CSS 2.1 additions); 164.1 bytes per element (163.6 before); target was well under 300 ms |

### CSS 2.1 coverage, measured two ways

**The property table.** `tests/css21.rs` has every property of CSS 2.1
appendix F except the 20 aural ones (which no screen browser implements and
this crate does not parse): 95 properties. For each, every keyword value
and representative lengths, percentages, colours and other values, 783 in
all, each with the computed value it must give, read back from
`ComputedStyle`; then `inherit` on a child of an element with that value;
and 89 values that must be dropped. As printed by
`cargo test -p feather-style --target-dir target/style --test css21 -- --nocapture`:

```text
CSS 2.1 invalid values: 89 of 89 dropped
CSS 2.1 Appendix F: 95 properties in the table (20 aural ones left out, 0 of them supported)
  properties with every value right: 95 of 95
  values understood:                 783 of 783
  values computing as expected:      783 of 783
  inherit taking the parent's value: 783 of 783
  system colours understood:         28 of 28
```

The expectations are this crate's author's reading of the specification,
not a browser's answers.

**The test suite's own declarations.** `--example css2_census` reads every
`.xht`, `.html` and `.htm` under `conformance/wpt-css2/css/CSS2` (XHTML
through `feather-xml`, HTML through `feather-html`), with its `<style>`
elements, linked sheets, `<?xml-stylesheet?>` and `@import`s from disk,
counts what becomes of every declaration, and styles the page with
`compute_with` at 800 by 600. `--top <n>` lengthens the lists, `--property
<name>` shows every dropped value of one property with its pages. As
printed on 2026-11-25:

```text
  11376 pages (10501 .xht, 869 .html, 6 .htm); 12 in quirks mode; 0 not well-formed XML (styled up to the error)
  10766 <style> elements; 1825 linked or imported sheets read (131 distinct files); 1 not found; 28 with a remote address
  349 pages have at least one dropped declaration
  styled at 800x600: 185814 elements; 30188 style rules read, 76 more dropped for an invalid selector; 2030 at-rules skipped
  pseudo-element styles: 1447 ::before/::after boxes, 167 ::first-line, 423 ::first-letter, 13 ::marker

                            pages  declarations  understood           dropped           unknown   invalid
                                                                                       property     value
all pages                   11376         78144       77542   99.23%      602   0.77%       120       482
without flag "invalid"      11044         76466       76263   99.73%      203   0.27%       109        94
with flag "invalid"           332          1678        1279   76.22%      399  23.78%        11       388
folder syntax/ (any flag)     319           878         790   89.98%       88  10.02%         2        86
```

"Flag invalid" is the suite's own mark (`<meta name="flags" content="...
invalid ...">`) on tests that contain invalid CSS on purpose. The 203
declarations dropped in pages without it were all looked at:

- 109 are properties that are not CSS 2.1: `column-width` 16, `stroke-width`
  11, `font-feature-settings` 10, `font-kerning` 10, `column-count` 9,
  `column-fill` 6, `columns` 6, `zoom` 6, `column-span` 4, `will-change` 4,
  and smaller ones (`backface-visibility`, `hyphens`, `filter`,
  `writing-mode`, `contain`, `break-before`, ...).
- 94 are values, every one of them invalid on purpose in a test that lacks
  the flag, or not CSS 2.1: `font` 15 (`10px 32px, Ahem`), `list-style` 9
  (`none none square`), `widows` 9 and `orphans` 5 (`0`, `-2`, `2em`),
  `font-family` 8 (`5testfoo, serif`, `default`), `background` 7 (`"red"`,
  `red url()`), `border-spacing` 7 (negative), `border` 5 (`6px sold
  green`), `display` 4 (`caption`), `margin-left` 4 (`+ 30px`), `width` 4
  (`stretch`, `-moz-available`), `list-style-type` 3 (a string, CSS Lists
  3), and ones and twos.

The 76 rules dropped for their selector are all selectors written to be
invalid. Of the 2,030 at-rules skipped, 1,701 are `@font-face` (the suite
loads Ahem and other fonts with it) and 146 `@page`. So the census found
no CSS 2.1 declaration that should parse and does not; what it cannot find
is a value that should be dropped and is accepted, other than through the
388 drops in the flagged pages, and it says nothing about whether the
computed values are right (that is the table above and, in the end, the
reference comparisons of the layout tests).

The selector cases are in `tests/data/wpt-selectors.json`: 632 cases in 194
groups, transcribed by hand from 156 files of WPT `css/selectors/` and from
the examples of 17 sections of Selectors 4. They are transcriptions, not the
WPT harness. As a cross-check the expectations were run once in headless
Chrome: 605 agree; the other 27 are features Chrome does not have (the
attribute `s` flag, 23 cases; Selectors 4 forms of `:lang()`, 4 cases) and
rest on the transcription alone.

## Real pages

`cargo run --release -p feather-style --target-dir target/style --example real -- <five addresses>`,
viewport 1280 by 720, 2026-11-25, through `compute`. "Understood" counts
every declaration of every style rule and `style` attribute, whatever
`@media` it is in: parsed into a supported property, kept for `var()`, or a
custom property. The pages change between runs (BBC's did between the two
runs compared here), and the timings are of a machine that was busy with
other work.

| page | elements | sheets | style rules | cascade, first (ms) | cascade, best of 5 (ms) | declarations | understood | distinct styles | bytes per element |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| https://en.wikipedia.org/wiki/Web_browser | 4060 | 13 | 1009 | 13.4 | 12.5 | 3390 | 85.72% | 459 | 33.7 |
| https://github.com/ | 2104 | 24 | 27273 | 89.7 | 87.1 | 75372 | 90.59% | 1667 | 282.9 |
| https://news.ycombinator.com/ | 807 | 1 | 53 | 1.9 | 1.5 | 220 | 93.18% | 48 | 19.5 |
| https://www.bbc.com/news | 1645 | 3 | 364 | 6.5 | 5.9 | 1491 | 89.47% | 208 | 34.6 |
| https://developer.mozilla.org/en-US/docs/Web/HTML | 1587 | 17 | 355 | 9.0 | 4.8 | 1207 | 89.06% | 339 | 45.8 |

Before the CSS 2.1 additions (2026-11-24) the same pages gave 84.19%,
90.40%, 92.73%, 89.48% and 88.65% understood and 32.5, 280.2, 19.2, 34.2
and 45.0 bytes per element. The new properties cost 0.3 to 1.2 bytes per
element (1 to 4%): the new fields of the groups, and on Wikipedia three
more distinct styles now that its background declarations are understood.

Almost everything dropped is a property that is not implemented, not a
value that failed to parse (10 of 484 on Wikipedia, 46 of 7,089 on GitHub, 0
elsewhere; those are vendor values, counter styles such as `persian`,
container units, `anchor()` and plain mistakes like `visibility: none`).
The most dropped names: on GitHub `grid-column` 774, `grid-column-start`
673, `transition` 667, `transform` 529, `box-shadow` 421, `grid-row` 414,
`grid-row-start` 340, `grid-template-columns` 272, `grid-area` 232,
`animation` 205, `fill` 157; on Wikipedia `mask-image` 122,
`-webkit-mask-image` 121, `background-size` 22, `mask-size` 21, `filter` 20,
`box-shadow` 17, `transform` 11; on BBC `grid-column` 56,
`grid-template-columns` 32, `grid-template-rows` 20, `grid-row` 19; on MDN
`mask-image` 36, `grid-area` 14, `grid-template-columns` 14. The example
prints the twenty most dropped names per page and samples of the values it
rejected.

## What is missing

### For CSS 2.1

Every non-aural property of CSS 2.1 parses and computes. What is still
missing or simplified, for a CSS 2.1 page:

- **`@font-face`** is skipped (nothing in this crate loads fonts). The CSS 2
  suite uses it 1,701 times; the fonts have to reach the renderer and the
  `FontMetrics` provider another way. **`@page`** is skipped (146 in the
  suite), and with it margin boxes and `:first`/`:left`/`:right`; `@media
  print` and the other media types never match, only `screen` and `all`.
- **Aural properties** (`azimuth`, `cue`, `pause`, `speak`, `volume`, ...:
  20) are unknown properties.
- **Background layers**: one. The first layer of a list is kept, the rest is
  dropped after being checked (above).
- **Values kept in a simpler form**: `outline-color: invert` is
  `currentcolor`; `cursor` keeps the keyword and drops the `url()` images
  before it; the system fonts (`font: caption`, `menu`, ...) are all 13px
  `system-ui`; `lower-latin` and `upper-latin` are `LowerAlpha` and
  `UpperAlpha`; the system colours are fixed light-theme colours; keyword
  font sizes use the CSS Fonts 4 factors of `medium` (so `small` is 14.22px,
  and 11.56px in monospace), not the browsers' tables of whole pixels (13px
  and 10px).
- **`content` on elements** keeps its computed value (CSS Content 3) where
  CSS 2.1 says it computes to `normal`; layout should ignore it except on
  `::before`, `::after` and `::marker`.
- **Counters and quotes are data, not numbers**: the style has the lists and
  the pairs; creating scopes, incrementing in document order, the implicit
  `list-item` increment and the quote depth are for whoever walks the box
  tree. `<ol reversed>` gets no `reversed(list-item)`.
- **First line and first letter**: this crate answers "does this element
  have such a style, and what is it"; which boxes have a first formatted
  line, the line inside a descendant block, the letter and its punctuation,
  and that a first-line style does not apply to an inline-block's contents
  are layout's. A `::first-letter` style is computed for every element a
  rule matches, whatever its `display`. Text nodes inherit from their
  element, not from a first line (`Styles::get(text)` knows no lines).
- **Markers**: a `::marker` style is stored only for elements whose
  computed `display` is `list-item`; `::before::marker` and
  `::after::marker` are not supported.
- **Font-relative units**: `ex` and `ch` come from the provider for
  properties; in `@media` conditions they stay half of 16px. A provider is
  asked about the family list, not about which font a given character falls
  back to. `line-height: normal` stays `Normal` (the font decides).
- **Monospace**: the 13px rule is on only in `compute_with`. It follows
  Chromium's rule (the family list is exactly `monospace`); other browsers
  decide differently in the cases beyond `<pre>` and `<code>`.
- **Quirks mode**: unitless lengths, hashless colours, the quirks
  user-agent rules and case-insensitive ids and classes are done. Not done:
  the margin-collapsing quirks (HTML 15.3.9) and the layout quirks of the
  Quirks Mode standard (they need boxes), "text decoration does not
  propagate into tables", "tables inherit `color` from `body`" (the quirks
  sheet resets the font properties on tables, not `color`), and
  `:active`/`:hover`.
- **Presentational attributes**: `<body link vlink alink>` change the link
  colours through `LinkText`/`VisitedText`/`ActiveText`; an author rule
  that uses those system colours in such a document sees the changed colour
  too. Not done: SVG `width`/`height`, `<marquee>` beyond its display,
  `<ol reversed>`.
- **`url()`**: resolved in `background-image`, `list-style-image` and
  `content`, when a base is known. An address inside `var()` is resolved
  against the base of the declaration that uses it, not of the one that
  defined the custom property. Addresses in `@import` (see `imports()`) and
  in skipped rules are returned as written.
- **Unverified**: the property table's expectations are a reading of the
  specification and were not run in a browser; the census counts
  declarations understood, not values computed correctly, and cannot see a
  wrongly accepted value outside the 332 pages flagged invalid.

`PropertyId` has 127 longhands and its tables are built for fewer than 128
(a unit test says so): the next longhand needs that limit raised.

### Beyond CSS 2.1

- **Grid**: `display: grid` is a value, but no `grid-*` property is parsed.
  This is the largest part of what real pages lose.
- **Motion**: animations and transitions run (above), but there is no
  `filter` property to animate, no 3D transform interpolation (a 3D
  matrix remainder is discrete), no `@keyframes` in shadow trees, no
  composite modes (`animation-composition`), no scroll or view timelines
  (`animation-timeline`, `animation-range`), and `getComputedStyle` of an
  animated property gives the animated value only through the styles the
  host computed.
- **Paint**: `filter`, `mask-*`, `clip-path`, `background-size`,
  `background-origin`, `background-clip` and further background layers,
  gradients (recorded as `BackgroundImage::Other`), `color-mix()`,
  `lab()`/`oklch()` and relative colours, `color-scheme`, SVG properties
  (`fill`, `stroke`).
- **Generated content**: no `::placeholder`, `::selection` styles; counter
  styles beyond the CSS 2.1 ones; `@counter-style`.
- **At-rules**: `@container` (and `cq*` units), `@scope`, `@property`,
  `@namespace` (rules using a declared prefix are dropped; `*|` and `|`
  work).
- **Fonts**: `font-variant` is only `small-caps`; `font-feature-settings`,
  `font-kerning` and the like are not parsed.
- **Selectors**: `:valid`, `:invalid`, `:default`, `:indeterminate`,
  `:in-range` and other validity states never match; no `:nth-col()`; no
  namespaces by prefix. There is no ancestor filter, so a page of 20,000
  elements with 30,000 rules takes about 2 s (`bench -- 20000 30000`).
- **Custom properties**: `revert` and `revert-layer` on a custom property
  act as `unset`. `:is()` takes its specificity from the selector as parsed
  by `feather-css`, including alternatives that can never match.
- **Dynamic changes**: styles are computed once for a whole document; there
  is no invalidation or restyle of a subtree.
- `text-wrap`, `hyphens`, multi-column, `appearance`.
