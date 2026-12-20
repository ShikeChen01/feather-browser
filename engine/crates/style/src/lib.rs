//! Feather's style system: selector matching, the cascade and computed
//! values.
//!
//! ```
//! use feather_style::{compute, Display, SheetRef, Viewport};
//!
//! let document = feather_html::parse_document(
//!     "<!doctype html><p class=note>Hello <b>world</b></p>",
//! );
//! let sheet = feather_css::parse_stylesheet(".note { margin: 1em auto; color: #036 }");
//! let styles = compute(&document, &[SheetRef::new(&sheet)], &Viewport::new(800.0, 600.0));
//!
//! let p = feather_style::query_selector(&document, document.root(), "p")
//!     .unwrap()
//!     .unwrap();
//! let style = styles.get(p);
//! assert_eq!(style.layout.display, Display::Block);
//! assert_eq!(style.margin.top.resolve(0.0), Some(16.0));
//! assert!(style.margin.left.is_auto());
//! assert_eq!(style.color(), feather_style::Rgba::rgb(0, 0x33, 0x66));
//! ```
//!
//! The interface for layout is [`compute`], [`Styles`] and
//! [`ComputedStyle`] with the value types it is made of. Selector
//! matching on its own is [`query_selector_all`], [`matches`] and
//! [`Selector`].

#![forbid(unsafe_code)]

mod animation;
mod apply;
mod calc;
mod cascade;
mod color;
mod computed;
mod cssom;
mod easing;
mod hints;
mod interaction;
mod interpolate;
mod media;
mod motion;
mod options;
mod parse;
mod properties;
mod selector;
mod sheet;
mod styles;
mod values;
mod var;

use feather_dom::Document;

pub use animation::{
    AnimationControl, AnimationEvent, AnimationEventKind, AnimationInfo, AnimationKey, Animations,
    PseudoElement, ScriptTiming, Tick,
};
pub use cascade::SheetRef;
pub use cssom::{
    CssomDeclaration, CssomRule, Namespaces, RuleContext, RuleError, cssom_declarations,
    cssom_keyframe_selector, cssom_media, cssom_parse_rule, cssom_rules, cssom_selector, cssom_value,
};
pub use easing::{Easing, StepPosition};
pub use motion::{
    AnimationDirection, AnimationName, FillMode, List, Motion, PlayState, TransitionBehavior,
    TransitionProperty,
};
pub use computed::{
    Border, BorderSide, ComputedStyle, CornerRadius, DEFAULT_FONT_SIZE,
    DEFAULT_MONOSPACE_FONT_SIZE, Extra, ExtraValues, Flex, Font, Grid, Layout, Margin, Padding,
    Paint, PaintExtra, Sizing, Text, TextExtra,
};
pub use interaction::{ElementState, InteractionState, StateDependencies};
pub use media::{
    ColorScheme, Contrast, EmulatedMedia, ForcedColors, InvertedColors, MediaFeatures, MediaType,
    ReducedData, ReducedMotion, ReducedTransparency, Viewport,
};
pub use options::{FontMetrics, Options};
pub use selector::{
    Selector, SelectorError, matches, matches_with_state, query_selector, query_selector_all,
    query_selector_all_with_state, query_selector_with_state,
};
pub use sheet::{DeclarationCounts, Import, Stats, imports};
pub use styles::{Memory, Styles};
pub use values::{
    AlignContent, AlignItems, AspectRatio, BackgroundAttachment, BackgroundBox, BackgroundImage,
    BackgroundPosition, BackgroundRepeat, BackgroundSize, BasicShape, BorderCollapse, BorderStyle,
    BoxShadow, BoxShadowList, BoxSizing, CalcNode, CaptionSide, Clear, Clip, ClipFillRule,
    ClipPath, ClipRadius, ClipRect, Color, ColorStop, Content, ContentItem, CounterList,
    CounterValue, Cursor, Direction, Display, Edges, EmptyCells, FilterFunction, FilterList,
    TextCombineUpright, TextOrientation, WritingMode,
    FlexBasis, FlexDirection, FlexWrap, Float, FontFamily, FontStyle, FontVariantCaps, Gap,
    GenericFamily, Gradient, GradientDirection, GridArea, GridAreasData, GridAutoFlow,
    GridAutoTracks, GridLine, GridTemplateAreas, GridTrackList, GridTrackTemplate, JustifyContent,
    SubgridNames,
    LengthPercentage, LengthPercentageAuto, LineHeight, LinearGradient, ListStyleImage,
    ImageRendering, ListStylePosition, ListStyleType, MAX_GRID_REPEAT, MaxSize, ObjectFit, OutlineStyle, Overflow,
    OverflowWrap, PageBreak, PageBreakInside, Containment, ContainerType, LineNameLists, PointerEvents, Position, Quotes, RadialExtent,
    RadialGradient, RadialShape, RadialSize, RepeatCount, Rgba, Size, TableLayout, TextAlign,
    TextDecorationLine, TextDecorationStyle, TextOverflow, TextTransform, TrackBreadth,
    TrackListItem, TrackRepeat, TrackSize, TransformList, TransformOp, TransformOrigin,
    UnicodeBidi, UserSelect, VerticalAlign, Visibility, WhiteSpace, WordBreak, ZIndex,
};

/// Computes the style of every element and text node of `document`.
///
/// `sheets` are the page's style sheets in document order (`<link>` and
/// `<style>` elements alike), each with the `media` attribute of its
/// element. The user-agent style sheet for HTML is built in, and `style`
/// attributes and presentational attributes (`width`, `bgcolor`, ...)
/// are read from the document. `@import` rules are not followed: get
/// their addresses with [`imports`], fetch them, and pass the imported
/// sheets before the sheet that imports them.
///
/// `viewport` decides `@media` rules and the viewport units. Hover,
/// focus and the like never match: this is the style of a page nobody
/// touches.
///
/// Never panics, whatever the document and sheets contain.
///
/// This is [`compute_with`] without font metrics (`ex` and `ch` are half
/// an em), without a document base address, and with `font-size: medium`
/// at 16px in every font family, `monospace` included.
pub fn compute(document: &Document, sheets: &[SheetRef<'_>], viewport: &Viewport) -> Styles {
    let options = Options {
        font_metrics: None,
        document_base: None,
        monospace_font_size: DEFAULT_FONT_SIZE,
    };
    cascade::run(document, sheets, viewport, &options, None, None)
}

/// As [`compute`], with what a browser knows besides the document and its
/// sheets, in `options`:
///
/// - the fonts' metrics ([`Options::font_metrics`]), so that `ex` and
///   `ch` are the x-height and the advance of "0" of the element's font
///   (in `font-size`, of its parent's font) rather than half an em;
/// - the document's base address ([`Options::document_base`]), against
///   which the `url()` values of `style` attributes, of the `background`
///   attribute and of sheets without an address of their own are
///   resolved, the sheets with one ([`SheetRef::with_base`]) using
///   theirs: `background_image`, `list_style_image` and `content` images
///   then hold absolute addresses;
/// - the size of `font-size: medium` in a `monospace` font
///   ([`Options::monospace_font_size`]), 13px unless changed, which makes
///   `<pre>`, `<code>`, `<kbd>`, `<samp>` and `<tt>` come out at 13px in
///   a page that does not set font sizes, as in browsers.
///
/// With [`Options::default`] the last point is the one difference from
/// [`compute`].
///
/// ```
/// use feather_style::{compute_with, Options, SheetRef, Viewport};
///
/// let document = feather_html::parse_document("<!doctype html><pre>x</pre><p>y</p>");
/// let sheet = feather_css::parse_stylesheet("p { background: url(paper.png) }");
/// let sheets = [SheetRef::new(&sheet).with_base("https://example.org/css/site.css")];
/// let styles = compute_with(
///     &document,
///     &sheets,
///     &Viewport::new(800.0, 600.0),
///     &Options::default(),
/// );
/// let find = |selector| {
///     feather_style::query_selector(&document, document.root(), selector)
///         .unwrap()
///         .unwrap()
/// };
/// assert_eq!(styles.get(find("pre")).font_size(), 13.0);
/// assert_eq!(
///     styles.get(find("p")).paint.background_image,
///     feather_style::BackgroundImage::Url("https://example.org/css/paper.png".into()),
/// );
/// ```
///
/// Never panics, whatever the document, the sheets and the options
/// contain and whatever the font metrics provider answers.
pub fn compute_with(
    document: &Document,
    sheets: &[SheetRef<'_>],
    viewport: &Viewport,
    options: &Options<'_>,
) -> Styles {
    cascade::run(document, sheets, viewport, options, None, None)
}

/// As [`compute_with`], for a page somebody is using: `:hover` and
/// `:active` match the element in `state` and its ancestors, `:focus` the
/// focused element (`:focus-within` it and its ancestors, `:focus-visible`
/// it when the focus came from the keyboard or it is a text field), and
/// `:checked`, `:indeterminate`, `:disabled`, `:enabled`, `:read-only`,
/// `:read-write`, `:valid`, `:invalid` and `:placeholder-shown` take the
/// answers of [`InteractionState::elements`] before the attributes'.
///
/// With [`InteractionState::default`] the result is that of
/// [`compute_with`]. Never panics, whatever the state names (a node of
/// another document matches nothing).
pub fn compute_with_state(
    document: &Document,
    sheets: &[SheetRef<'_>],
    viewport: &Viewport,
    options: &Options<'_>,
    state: &InteractionState<'_>,
) -> Styles {
    cascade::run(document, sheets, viewport, options, Some(state), None)
}

/// As [`compute_with`] (or [`compute_with_state`] when `state` is given),
/// with CSS animations and transitions running on `animations`, the
/// document's timeline at its current time ([`Animations::tick`] moves
/// it). The animated values are applied as the animation and transition
/// origins of the cascade, so descendants inherit them and `!important`
/// declarations win over animations; transitions start where a styled
/// value differs from the one this timeline saw at the previous styling.
///
/// With a new [`Animations`] (time 0) this is the page at the moment it
/// is first shown: animations at their start, no transitions. Events are
/// collected for [`Animations::take_events`].
///
/// Pass the same document each time: the timeline knows elements by
/// their node ids.
pub fn compute_animated(
    document: &Document,
    sheets: &[SheetRef<'_>],
    viewport: &Viewport,
    options: &Options<'_>,
    state: Option<&InteractionState<'_>>,
    animations: &mut Animations,
) -> Styles {
    cascade::run(document, sheets, viewport, options, state, Some(animations))
}

/// The computed value of a `transition-*` or `animation-*` property, or
/// of the `transition` and `animation` shorthands, serialized as
/// `getComputedStyle` gives it (`"0.5s"`, `"ease-in-out"`,
/// `"cubic-bezier(0.1, 0.7, 1, 0.1)"`, `"infinite"`, ...). `None` for any
/// other name.
///
/// ```
/// let document = feather_html::parse_document("<p style='transition: opacity .5s ease-in'>x");
/// let styles = feather_style::compute(&document, &[], &feather_style::Viewport::default());
/// let p = feather_style::query_selector(&document, document.root(), "p").unwrap().unwrap();
/// let style = styles.get(p);
/// assert_eq!(feather_style::serialize_motion(style, "transition-duration").as_deref(), Some("0.5s"));
/// assert_eq!(
///     feather_style::serialize_motion(style, "transition").as_deref(),
///     Some("opacity 0.5s ease-in 0s")
/// );
/// ```
pub fn serialize_motion(style: &ComputedStyle, name: &str) -> Option<String> {
    motion::serialize(style.motion(), name)
}

/// Whether the media query list `query` (a `media` attribute, or the
/// media of an `@import`: [`Import::media`]) matches a screen with this
/// viewport. It is the test [`compute`] makes for [`SheetRef::media`],
/// for a caller that has more conditions on a sheet than the one a
/// `SheetRef` takes (an `@import ... media` inside a `<link media>`):
/// check the outer ones with this and pass the sheet's own.
///
/// An empty query, or one of white space only, matches. A query that
/// does not parse is "not all" (Media Queries 4, section 3.2), so a list
/// in which no query parses does not match.
///
/// ```
/// use feather_style::{media_matches, Viewport};
///
/// let viewport = Viewport::new(800.0, 600.0);
/// assert!(media_matches("", &viewport));
/// assert!(media_matches("  ", &viewport));
/// assert!(media_matches("screen and (min-width: 600px)", &viewport));
/// assert!(!media_matches("print", &viewport));
/// assert!(media_matches("print, (max-width: 50em)", &viewport));
/// assert!(!media_matches("(min-width: 801px)", &viewport));
/// assert!(!media_matches("screen and", &viewport));
/// assert!(!media_matches("&&&", &viewport));
/// ```
pub fn media_matches(query: &str, viewport: &Viewport) -> bool {
    cascade::media_matches(query, viewport)
}

/// Counts what became of every declaration in `sheets` (in every block,
/// whether or not its `@media` or `@supports` condition holds) and, when
/// a document is given, in its `style` attributes: understood, or dropped
/// because the property or the value is not supported.
pub fn census(document: Option<&Document>, sheets: &[SheetRef<'_>]) -> DeclarationCounts {
    cascade::census(document, sheets)
}

/// Whether the condition of an `@import ... supports(...)` rule holds
/// ([`Import::supports`]): a declaration such as `display: grid`, or an
/// `@supports` condition such as `not (display: grid)`. The loader
/// should skip the import when it does not.
pub fn supports(condition: &str) -> bool {
    media::supports_text(condition)
}

/// The name of every property the engine implements, sorted: longhands,
/// shorthands, and the legacy and prefixed spellings it accepts. A
/// declaration of any other property is dropped (and counted in
/// [`DeclarationCounts::unknown_property`]). Custom properties (`--*`)
/// are always accepted.
pub fn property_names() -> Vec<&'static str> {
    properties::names()
}

/// The text of the built-in user-agent style sheet for HTML.
pub fn user_agent_css() -> &'static str {
    include_str!("ua.css")
}
