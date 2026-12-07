//! [`ComputedStyle`]: the computed value of every supported property for
//! one element.
//!
//! The properties are sorted into nine groups, each behind an [`Arc`]. An
//! element that sets nothing in a group points at the same allocation as
//! its parent (the two inherited groups, [`Font`] and [`Text`]) or as every
//! other such element (the other seven). A style is nine pointers and a
//! handle for its custom properties; see [`Styles`](crate::Styles) for how
//! whole styles are shared.
//!
//! Reading a property is a field access through the group:
//! `style.layout.display`, `style.margin.left`, `style.font.size`.
//!
//! A few properties that hardly any element sets (`clip`, the counter
//! properties, `quotes`, ...) are one step further away, behind an
//! [`Extra`] in their group, so that the groups stay small:
//! `style.paint.extra.clip`, `style.text.extra.quotes`. The shortcuts on
//! [`ComputedStyle`] ([`clip`](ComputedStyle::clip),
//! [`quotes`](ComputedStyle::quotes), ...) read the same values.

use std::ops::{Deref, DerefMut};
use std::sync::{Arc, OnceLock};

use crate::motion::Motion;
use crate::values::*;

/// The size, in CSS pixels, of `font-size: medium`, the initial font size.
pub const DEFAULT_FONT_SIZE: f32 = 16.0;

/// The size, in CSS pixels, that `font-size: medium` has in browsers when
/// `font-family` is `monospace` alone: the default of
/// [`Options::monospace_font_size`](crate::Options::monospace_font_size).
pub const DEFAULT_MONOSPACE_FONT_SIZE: f32 = 13.0;

/// The width of a `medium` border, the initial `border-width`.
pub(crate) const BORDER_MEDIUM: f32 = 3.0;

// ----- inherited groups -----

/// The font properties. Inherited.
#[derive(Clone, PartialEq, Debug)]
pub struct Font {
    /// `font-family`, in order of preference. Never empty.
    pub family: Arc<[FontFamily]>,
    /// `font-size` in CSS pixels. Keywords, percentages and relative units
    /// are resolved.
    pub size: f32,
    /// `font-weight`, 1 to 1000; `normal` is 400 and `bold` 700. `bolder`
    /// and `lighter` are resolved against the parent.
    pub weight: u16,
    /// `font-style`.
    pub style: FontStyle,
    /// `font-variant` (`normal` or `small-caps`).
    pub variant_caps: FontVariantCaps,
    /// `font-stretch` as a percentage; `normal` is 100.
    pub stretch: f32,
    /// `line-height`.
    pub line_height: LineHeight,
    /// [`Font::size_keyword`], with a negative number for `None`.
    pub(crate) keyword_factor: f32,
    /// The effective zoom (CSS Viewport 1, `zoom`): the product of the
    /// `zoom` of the element and of its ancestors; 1 without `zoom`.
    /// Every computed length in this style is already multiplied by it.
    pub zoom: f32,
}

impl Font {
    /// Where `size` comes from, for the browsers' rule that `medium` is
    /// 13px in a `monospace` font and 16px otherwise: `Some(factor)` when
    /// the size is `factor` times `medium` (a size keyword, and `em`,
    /// percentages, `larger` and `smaller` of such a size, however far
    /// inherited), `None` once a length in other units set it. A font
    /// whose size is `Some` is resized when `font-family` changes to or
    /// from `monospace`. Only [`compute_with`](crate::compute_with) with a
    /// monospace size other than 16 keeps track; otherwise this stays
    /// `Some(1.0)`. Layout has no use for it.
    pub fn size_keyword(&self) -> Option<f32> {
        (self.keyword_factor >= 0.0).then_some(self.keyword_factor)
    }

    /// What `keyword_factor` is for this [`Font::size_keyword`].
    pub(crate) fn keyword_factor_of(keyword: Option<f32>) -> f32 {
        match keyword {
            Some(factor) if factor >= 0.0 => factor,
            _ => -1.0,
        }
    }

    /// True if `font-family` is the generic `monospace` and nothing else,
    /// which is when browsers take `font-size: medium` to be 13px.
    pub fn is_monospace(&self) -> bool {
        matches!(
            &*self.family,
            [FontFamily::Generic(GenericFamily::Monospace)]
        )
    }
}

hash_struct!(Font {
    family,
    size,
    weight,
    style,
    variant_caps,
    stretch,
    line_height,
    keyword_factor,
    zoom,
});

/// A few values that hardly any element sets, kept out of their group:
/// the group holds one pointer, which is empty while every value is the
/// initial one. Reads as the values (`style.paint.extra.clip`); two
/// `Extra`s are equal when their values are.
#[derive(Clone)]
pub struct Extra<T: ExtraValues>(Option<Arc<T>>);

/// What an [`Extra`] can hold: values with an initial state.
pub trait ExtraValues: Clone + PartialEq + 'static {
    /// The initial values.
    fn initial() -> &'static Self;
}

impl<T: ExtraValues> Extra<T> {
    /// Every value initial.
    pub const INITIAL: Extra<T> = Extra(None);

    /// True if every value is the initial one.
    pub fn is_initial(&self) -> bool {
        match &self.0 {
            None => true,
            Some(values) => **values == *T::initial(),
        }
    }

    /// The allocation, if there is one.
    pub(crate) fn allocation(&self) -> Option<&Arc<T>> {
        self.0.as_ref()
    }
}

impl<T: ExtraValues> Deref for Extra<T> {
    type Target = T;

    fn deref(&self) -> &T {
        match &self.0 {
            Some(values) => values,
            None => T::initial(),
        }
    }
}

impl<T: ExtraValues> DerefMut for Extra<T> {
    fn deref_mut(&mut self) -> &mut T {
        Arc::make_mut(self.0.get_or_insert_with(|| Arc::new(T::initial().clone())))
    }
}

impl<T: ExtraValues> PartialEq for Extra<T> {
    fn eq(&self, other: &Self) -> bool {
        match (&self.0, &other.0) {
            (None, None) => true,
            (Some(a), Some(b)) if Arc::ptr_eq(a, b) => true,
            _ => **self == **other,
        }
    }
}

impl<T: ExtraValues> Default for Extra<T> {
    fn default() -> Self {
        Extra(None)
    }
}

impl<T: ExtraValues + std::fmt::Debug> std::fmt::Debug for Extra<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        (**self).fmt(f)
    }
}

impl<T: ExtraValues + HashBits> HashBits for Extra<T> {
    fn hash_bits<H: std::hash::Hasher>(&self, state: &mut H) {
        // Equal values hash alike whether or not they are allocated: the
        // initial values, which is nearly always, as one byte.
        if self.is_initial() {
            state.write_u8(0);
        } else {
            state.write_u8(1);
            (**self).hash_bits(state);
        }
    }
}

/// The inherited properties that are seldom set: [`Text::extra`].
#[derive(Clone, PartialEq, Debug)]
pub struct TextExtra {
    /// `quotes`: what `open-quote` and `close-quote` in `content` stand
    /// for. Initially the English marks ([`Quotes::english`]).
    pub quotes: Quotes,
    /// `orphans`, at least 1. Kept for paged media; nothing uses it yet.
    pub orphans: i32,
    /// `widows`, at least 1. Kept for paged media; nothing uses it yet.
    pub widows: i32,
    /// `image-rendering`.
    pub image_rendering: ImageRendering,
}

hash_struct!(TextExtra {
    quotes,
    orphans,
    widows,
    image_rendering
});

impl ExtraValues for TextExtra {
    fn initial() -> &'static TextExtra {
        static INITIAL: OnceLock<TextExtra> = OnceLock::new();
        INITIAL.get_or_init(|| TextExtra {
            quotes: Quotes::english(),
            orphans: 2,
            widows: 2,
            image_rendering: ImageRendering::Auto,
        })
    }
}

/// The properties of [`Paint`] that are seldom set: [`Paint::extra`].
/// None of them is inherited.
#[derive(Clone, PartialEq, Debug)]
pub struct PaintExtra {
    /// `background-position` (first layer).
    pub background_position: BackgroundPosition,
    /// `background-size` (first layer).
    pub background_size: BackgroundSize,
    /// `background-origin` (first layer).
    pub background_origin: BackgroundBox,
    /// `background-clip` (first layer).
    pub background_clip: BackgroundBox,
    /// `box-shadow`. Empty for `none`.
    pub box_shadow: BoxShadowList,
    /// `transform`. Empty for `none`.
    pub transform: TransformList,
    /// `transform-origin`.
    pub transform_origin: TransformOrigin,
    /// `filter`. Empty for `none`.
    pub filter: FilterList,
    /// `clip-path`. `ClipPath::None` for `none`.
    pub clip_path: ClipPath,
    /// `object-position`: where a replaced element's picture sits in
    /// its box, like `background-position` (initially `50% 50%`).
    pub object_position: BackgroundPosition,
    /// `clip`. Only absolutely positioned elements are clipped by it.
    pub clip: Clip,
    /// `counter-reset`: the counters this element creates, with their
    /// starting values. Empty for `none`.
    pub counter_reset: CounterList,
    /// `counter-increment`: what is added to which counter. Empty for
    /// `none`. The implied `list-item 1` of a list item is not in here.
    pub counter_increment: CounterList,
    /// `counter-set` (CSS Lists 3): the counters given a new value
    /// without a new scope. Empty for `none`.
    pub counter_set: CounterList,
    /// `page-break-before`. Kept for paged media; nothing uses it yet.
    pub page_break_before: PageBreak,
    /// `page-break-after`. Kept for paged media; nothing uses it yet.
    pub page_break_after: PageBreak,
    /// `page-break-inside`. Kept for paged media; nothing uses it yet.
    pub page_break_inside: PageBreakInside,
    /// `contain`.
    pub contain: Containment,
    /// `container-type`.
    pub container_type: ContainerType,
}

hash_struct!(PaintExtra {
    background_position,
    background_size,
    background_origin,
    background_clip,
    box_shadow,
    transform,
    transform_origin,
    filter,
    clip_path,
    object_position,
    clip,
    counter_reset,
    counter_increment,
    counter_set,
    page_break_before,
    page_break_after,
    page_break_inside,
    contain,
    container_type,
});

impl PaintExtra {
    /// The containments that apply: `contain`'s, and those `container-type`
    /// adds (size or inline-size, layout and style).
    pub fn containment(&self) -> Containment {
        let added = match self.container_type {
            ContainerType::Normal => 0,
            ContainerType::Size => Containment::SIZE,
            ContainerType::InlineSize => Containment::INLINE_SIZE,
        };
        if added == 0 {
            return self.contain;
        }
        Containment(self.contain.0 | added | Containment::LAYOUT | Containment::STYLE)
    }
}

impl ExtraValues for PaintExtra {
    fn initial() -> &'static PaintExtra {
        static INITIAL: PaintExtra = PaintExtra {
            background_position: BackgroundPosition::INITIAL,
            background_size: BackgroundSize::AUTO,
            background_origin: BackgroundBox::PaddingBox,
            background_clip: BackgroundBox::BorderBox,
            box_shadow: BoxShadowList::NONE,
            transform: TransformList::NONE,
            transform_origin: TransformOrigin::INITIAL,
            filter: FilterList::NONE,
            clip_path: ClipPath::None,
            object_position: BackgroundPosition::CENTER,
            clip: Clip::Auto,
            counter_reset: CounterList::NONE,
            counter_increment: CounterList::NONE,
            counter_set: CounterList::NONE,
            page_break_before: PageBreak::Auto,
            page_break_after: PageBreak::Auto,
            page_break_inside: PageBreakInside::Auto,
            contain: Containment::NONE,
            container_type: ContainerType::Normal,
        };
        &INITIAL
    }
}

/// The inherited properties other than the font: `color`, how text is set,
/// list markers, and the table properties that inherit.
#[derive(Clone, PartialEq, Debug)]
pub struct Text {
    /// `color`.
    pub color: Rgba,
    /// `text-align`.
    pub text_align: TextAlign,
    /// `text-indent`; a percentage refers to the containing block's width.
    pub text_indent: LengthPercentage,
    /// `text-transform`.
    pub text_transform: TextTransform,
    /// `white-space`.
    pub white_space: WhiteSpace,
    /// `letter-spacing` in pixels; `normal` is 0.
    pub letter_spacing: f32,
    /// `word-spacing` in pixels; `normal` is 0.
    pub word_spacing: f32,
    /// `word-break`.
    pub word_break: WordBreak,
    /// `overflow-wrap` / `word-wrap`.
    pub overflow_wrap: OverflowWrap,
    /// `tab-size` as a number of spaces.
    pub tab_size: f32,
    /// `direction`.
    pub direction: Direction,
    /// `visibility`.
    pub visibility: Visibility,
    /// `cursor`.
    pub cursor: Cursor,
    /// `pointer-events`.
    pub pointer_events: PointerEvents,
    /// `user-select`.
    pub user_select: UserSelect,
    /// `list-style-type`.
    pub list_style_type: ListStyleType,
    /// `list-style-position`.
    pub list_style_position: ListStylePosition,
    /// `list-style-image`.
    pub list_style_image: ListStyleImage,
    /// `border-collapse`.
    pub border_collapse: BorderCollapse,
    /// `border-spacing`: horizontal, then vertical, in pixels.
    pub border_spacing: (f32, f32),
    /// `caption-side`.
    pub caption_side: CaptionSide,
    /// `empty-cells`.
    pub empty_cells: EmptyCells,
    /// `writing-mode`.
    pub writing_mode: WritingMode,
    /// `text-orientation`.
    pub text_orientation: TextOrientation,
    /// `text-combine-upright`.
    pub text_combine_upright: TextCombineUpright,
    /// `quotes`, `orphans` and `widows`: `style.text.extra.quotes`.
    pub extra: Extra<TextExtra>,
}

impl HashBits for (f32, f32) {
    fn hash_bits<H: std::hash::Hasher>(&self, state: &mut H) {
        self.0.hash_bits(state);
        self.1.hash_bits(state);
    }
}

hash_struct!(Text {
    color,
    text_align,
    text_indent,
    text_transform,
    white_space,
    letter_spacing,
    word_spacing,
    word_break,
    overflow_wrap,
    tab_size,
    direction,
    visibility,
    cursor,
    pointer_events,
    user_select,
    list_style_type,
    list_style_position,
    list_style_image,
    border_collapse,
    border_spacing,
    caption_side,
    empty_cells,
    writing_mode,
    text_orientation,
    text_combine_upright,
    extra,
});

// ----- groups that do not inherit -----

/// What kind of box the element makes and where it goes.
#[derive(Clone, PartialEq, Debug)]
pub struct Layout {
    /// `display`, already adjusted for floats, positioning, the root
    /// element and flex or grid items (see [`Display`]).
    pub display: Display,
    /// `position`.
    pub position: Position,
    /// `float`; `none` when the element is absolutely positioned.
    pub float: Float,
    /// `clear`.
    pub clear: Clear,
    /// `top`; a percentage refers to the containing block's height.
    pub top: LengthPercentageAuto,
    /// `right`; a percentage refers to the containing block's width.
    pub right: LengthPercentageAuto,
    /// `bottom`; a percentage refers to the containing block's height.
    pub bottom: LengthPercentageAuto,
    /// `left`; a percentage refers to the containing block's width.
    pub left: LengthPercentageAuto,
    /// `z-index`.
    pub z_index: ZIndex,
    /// `overflow-x`.
    pub overflow_x: Overflow,
    /// `overflow-y`.
    pub overflow_y: Overflow,
    /// `vertical-align`.
    pub vertical_align: VerticalAlign,
    /// `table-layout`.
    pub table_layout: TableLayout,
    /// `unicode-bidi`.
    pub unicode_bidi: UnicodeBidi,
    /// `zoom` as declared on the element, a positive number (`normal`,
    /// `0` and `0%` are 1). What applies is `font.zoom`.
    pub zoom: f32,
}

hash_struct!(Layout {
    display,
    position,
    float,
    clear,
    top,
    right,
    bottom,
    left,
    z_index,
    overflow_x,
    overflow_y,
    vertical_align,
    table_layout,
    unicode_bidi,
    zoom,
});

/// The size properties.
#[derive(Clone, PartialEq, Debug)]
pub struct Sizing {
    /// `box-sizing`.
    pub box_sizing: BoxSizing,
    /// `width`; a percentage refers to the containing block's width.
    pub width: Size,
    /// `height`; a percentage refers to the containing block's height.
    pub height: Size,
    /// `min-width`. `auto` is the initial value (zero outside flex and
    /// grid items).
    pub min_width: Size,
    /// `min-height`.
    pub min_height: Size,
    /// `max-width`.
    pub max_width: MaxSize,
    /// `max-height`.
    pub max_height: MaxSize,
    /// `aspect-ratio`.
    pub aspect_ratio: AspectRatio,
}

hash_struct!(Sizing {
    box_sizing,
    width,
    height,
    min_width,
    min_height,
    max_width,
    max_height,
    aspect_ratio,
});

/// `margin-*`. Percentages refer to the containing block's width, for all
/// four sides.
pub type Margin = Edges<LengthPercentageAuto>;

/// `padding-*`. Never negative. Percentages refer to the containing
/// block's width, for all four sides.
pub type Padding = Edges<LengthPercentage>;

/// One side of the border.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct BorderSide {
    /// `border-*-width` in pixels; 0 when the style is `none` or `hidden`.
    pub width: f32,
    /// `border-*-style`.
    pub style: BorderStyle,
    /// `border-*-color`.
    pub color: Color,
}

hash_struct!(BorderSide {
    width,
    style,
    color
});

/// The radii of one corner. A percentage refers to the border box's width
/// (`horizontal`) or height (`vertical`).
#[derive(Clone, PartialEq, Debug)]
pub struct CornerRadius {
    pub horizontal: LengthPercentage,
    pub vertical: LengthPercentage,
}

impl CornerRadius {
    pub const ZERO: CornerRadius = CornerRadius {
        horizontal: LengthPercentage::ZERO,
        vertical: LengthPercentage::ZERO,
    };

    /// True if the corner is square.
    pub fn is_zero(&self) -> bool {
        self.horizontal.is_zero() || self.vertical.is_zero()
    }
}

hash_struct!(CornerRadius {
    horizontal,
    vertical
});

/// The border.
#[derive(Clone, PartialEq, Debug)]
pub struct Border {
    pub top: BorderSide,
    pub right: BorderSide,
    pub bottom: BorderSide,
    pub left: BorderSide,
    /// `border-top-left-radius`.
    pub top_left_radius: CornerRadius,
    /// `border-top-right-radius`.
    pub top_right_radius: CornerRadius,
    /// `border-bottom-right-radius`.
    pub bottom_right_radius: CornerRadius,
    /// `border-bottom-left-radius`.
    pub bottom_left_radius: CornerRadius,
}

impl Border {
    /// True if any corner is rounded.
    pub fn has_radius(&self) -> bool {
        !(self.top_left_radius.is_zero()
            && self.top_right_radius.is_zero()
            && self.bottom_right_radius.is_zero()
            && self.bottom_left_radius.is_zero())
    }
}

hash_struct!(Border {
    top,
    right,
    bottom,
    left,
    top_left_radius,
    top_right_radius,
    bottom_right_radius,
    bottom_left_radius,
});

/// What is painted besides the border: background, decorations, outline,
/// opacity, and generated content.
#[derive(Clone, PartialEq, Debug)]
pub struct Paint {
    /// `background-color`.
    pub background_color: Color,
    /// `background-image` (first layer, uninterpreted).
    pub background_image: BackgroundImage,
    /// `opacity`, 0 to 1.
    pub opacity: f32,
    /// `text-decoration-line`. Not inherited: the layout engine draws an
    /// ancestor's decoration through its inline descendants.
    pub text_decoration_line: TextDecorationLine,
    /// `text-decoration-style`.
    pub text_decoration_style: TextDecorationStyle,
    /// `text-decoration-color`.
    pub text_decoration_color: Color,
    /// `text-overflow`.
    pub text_overflow: TextOverflow,
    /// `outline-width` in pixels; 0 when the style is `none`.
    pub outline_width: f32,
    /// `outline-style`.
    pub outline_style: OutlineStyle,
    /// `outline-color`.
    pub outline_color: Color,
    /// `outline-offset` in pixels.
    pub outline_offset: f32,
    /// `object-fit`.
    pub object_fit: ObjectFit,
    /// `content`. On an element only `Normal` matters; the styles of
    /// `::before` and `::after` carry the generated content.
    pub content: Content,
    /// `background-repeat` (first layer).
    pub background_repeat: BackgroundRepeat,
    /// `background-attachment` (first layer).
    pub background_attachment: BackgroundAttachment,
    /// `background-position`, `clip`, `counter-reset`,
    /// `counter-increment`, `counter-set` and the `page-break-*`
    /// properties: `style.paint.extra.clip`.
    pub extra: Extra<PaintExtra>,
    /// The `transition-*` and `animation-*` properties.
    pub motion: Extra<Motion>,
}

hash_struct!(Paint {
    background_color,
    background_image,
    opacity,
    text_decoration_line,
    text_decoration_style,
    text_decoration_color,
    text_overflow,
    outline_width,
    outline_style,
    outline_color,
    outline_offset,
    object_fit,
    content,
    background_repeat,
    background_attachment,
    extra,
    motion,
});

/// CSS Grid container and item properties, kept out-of-line behind
/// [`Flex::grid`] so non-grid elements pay zero heap allocation.
#[derive(Clone, PartialEq, Debug)]
pub struct Grid {
    /// `grid-template-columns`.
    pub template_columns: GridTrackList,
    /// `grid-template-rows`.
    pub template_rows: GridTrackList,
    /// `grid-template-areas`.
    pub template_areas: GridTemplateAreas,
    /// `grid-auto-columns`.
    pub auto_columns: GridAutoTracks,
    /// `grid-auto-rows`.
    pub auto_rows: GridAutoTracks,
    /// `grid-auto-flow`.
    pub auto_flow: GridAutoFlow,
    /// `grid-column-start`.
    pub column_start: GridLine,
    /// `grid-column-end`.
    pub column_end: GridLine,
    /// `grid-row-start`.
    pub row_start: GridLine,
    /// `grid-row-end`.
    pub row_end: GridLine,
}

hash_struct!(Grid {
    template_columns,
    template_rows,
    template_areas,
    auto_columns,
    auto_rows,
    auto_flow,
    column_start,
    column_end,
    row_start,
    row_end,
});

impl ExtraValues for Grid {
    fn initial() -> &'static Grid {
        static INITIAL: Grid = Grid {
            template_columns: GridTrackList::None,
            template_rows: GridTrackList::None,
            template_areas: GridTemplateAreas::None,
            auto_columns: GridAutoTracks::AUTO,
            auto_rows: GridAutoTracks::AUTO,
            auto_flow: GridAutoFlow::Row,
            column_start: GridLine::Auto,
            column_end: GridLine::Auto,
            row_start: GridLine::Auto,
            row_end: GridLine::Auto,
        };
        &INITIAL
    }
}

/// The flexible box, grid and alignment properties.
#[derive(Clone, PartialEq, Debug)]
pub struct Flex {
    /// `flex-direction`.
    pub direction: FlexDirection,
    /// `flex-wrap`.
    pub wrap: FlexWrap,
    /// `flex-grow`.
    pub grow: f32,
    /// `flex-shrink`.
    pub shrink: f32,
    /// `flex-basis`.
    pub basis: FlexBasis,
    /// `justify-content`.
    pub justify_content: JustifyContent,
    /// `align-items`.
    pub align_items: AlignItems,
    /// `align-self`; `AlignItems::Auto` defers to the parent.
    pub align_self: AlignItems,
    /// `align-content`.
    pub align_content: AlignContent,
    /// `justify-items` (`Normal` is the initial value).
    pub justify_items: JustifyContent,
    /// `justify-self`.
    pub justify_self: JustifyContent,
    /// `row-gap`.
    pub row_gap: Gap,
    /// `column-gap`.
    pub column_gap: Gap,
    /// `order`.
    pub order: i32,
    /// CSS Grid properties, allocated lazily only when set.
    pub grid: Extra<Grid>,
}

hash_struct!(Flex {
    direction,
    wrap,
    grow,
    shrink,
    basis,
    justify_content,
    align_items,
    align_self,
    align_content,
    justify_items,
    justify_self,
    row_gap,
    column_gap,
    order,
    grid,
});

/// The computed style of one element, pseudo-element or text node.
///
/// Cloning is cheap (nine reference counts). To make the style of an
/// anonymous box, start from [`ComputedStyle::inherit_from`] and change
/// what differs: `Arc::make_mut(&mut style.layout).display = Display::Block`.
#[derive(Clone, PartialEq, Debug)]
pub struct ComputedStyle {
    /// Font properties (inherited).
    pub font: Arc<Font>,
    /// `color`, text, list and inherited table properties (inherited).
    pub text: Arc<Text>,
    /// `display`, `position`, `float`, `clear`, offsets, `z-index`,
    /// `overflow`, `vertical-align`.
    pub layout: Arc<Layout>,
    /// `width`, `height`, their minimums and maximums, `box-sizing`.
    pub size: Arc<Sizing>,
    /// `margin-*`.
    pub margin: Arc<Margin>,
    /// `padding-*`.
    pub padding: Arc<Padding>,
    /// `border-*`, including the radii.
    pub border: Arc<Border>,
    /// Background, opacity, text decoration, outline, `content`.
    pub paint: Arc<Paint>,
    /// Flexbox and alignment.
    pub flex: Arc<Flex>,
    /// The element's custom properties, as a handle into the
    /// [`Styles`](crate::Styles) that made this style.
    pub(crate) vars: u32,
}

impl ComputedStyle {
    /// The style in which every property has its initial value.
    pub fn initial() -> ComputedStyle {
        INITIAL.get_or_init(build_initial).clone()
    }

    /// The style of something that sets no property of its own inside an
    /// element with style `parent`: inherited properties come from
    /// `parent`, the others are initial. This is what a text node or an
    /// anonymous box has.
    pub fn inherit_from(parent: &ComputedStyle) -> ComputedStyle {
        let mut style = ComputedStyle::initial();
        style.font = parent.font.clone();
        style.text = parent.text.clone();
        style.vars = parent.vars;
        style
    }

    /// The style of the `::marker` of a list item with style `list_item`
    /// when no rule says anything about it: what it inherits, with the
    /// declarations every user agent has for markers, `unicode-bidi:
    /// isolate; white-space: pre; text-transform: none` (CSS Lists 3,
    /// section 3.1.1). [`Styles::marker`](crate::Styles::marker) gives the
    /// style when rules with `::marker` match;
    /// [`Styles::marker_or_default`](crate::Styles::marker_or_default) is
    /// one or the other.
    ///
    /// The marker's `content` is `normal` here: its text or image then
    /// comes from the list item's `list-style-image`,
    /// `list-style-type` and `list-style-position`.
    pub fn marker_from(list_item: &ComputedStyle) -> ComputedStyle {
        let mut style = ComputedStyle::inherit_from(list_item);
        if style.text.white_space != WhiteSpace::Pre
            || style.text.text_transform != TextTransform::None
        {
            let text = Arc::make_mut(&mut style.text);
            text.white_space = WhiteSpace::Pre;
            text.text_transform = TextTransform::None;
        }
        Arc::make_mut(&mut style.layout).unicode_bidi = UnicodeBidi::Isolate;
        style
    }

    // Shortcuts for the values behind an `Extra`.

    /// `background-position` (first layer).
    pub fn background_position(&self) -> &BackgroundPosition {
        &self.paint.extra.background_position
    }

    /// `background-size` (first layer).
    pub fn background_size(&self) -> &BackgroundSize {
        &self.paint.extra.background_size
    }

    /// `background-origin` (first layer).
    pub fn background_origin(&self) -> BackgroundBox {
        self.paint.extra.background_origin
    }

    /// `background-clip` (first layer).
    pub fn background_clip(&self) -> BackgroundBox {
        self.paint.extra.background_clip
    }

    /// `box-shadow`. Empty for `none`.
    pub fn box_shadows(&self) -> &[BoxShadow] {
        &self.paint.extra.box_shadow
    }

    /// `transform`. Empty for `none`.
    pub fn transform(&self) -> &TransformList {
        &self.paint.extra.transform
    }

    /// `transform-origin`.
    pub fn transform_origin(&self) -> &TransformOrigin {
        &self.paint.extra.transform_origin
    }

    /// `filter`. Empty for `none`.
    pub fn filter(&self) -> &FilterList {
        &self.paint.extra.filter
    }

    /// `clip-path`. `ClipPath::None` for `none`.
    pub fn clip_path(&self) -> &ClipPath {
        &self.paint.extra.clip_path
    }

    /// The `transition-*` and `animation-*` properties.
    pub fn motion(&self) -> &Motion {
        &self.paint.motion
    }

    /// `clip`. Only absolutely positioned elements are clipped by it.
    pub fn clip(&self) -> &Clip {
        &self.paint.extra.clip
    }

    /// `counter-reset`: the counters this element creates, with their
    /// starting values, in the order written. Empty for `none`.
    pub fn counter_reset(&self) -> &[CounterValue] {
        &self.paint.extra.counter_reset
    }

    /// `counter-increment`: what is added to which counter. Empty for
    /// `none`.
    pub fn counter_increment(&self) -> &[CounterValue] {
        &self.paint.extra.counter_increment
    }

    /// `counter-set`: the counters given a new value. Empty for `none`.
    pub fn counter_set(&self) -> &[CounterValue] {
        &self.paint.extra.counter_set
    }

    /// `quotes`: what `open-quote` and `close-quote` stand for.
    pub fn quotes(&self) -> &Quotes {
        &self.text.extra.quotes
    }

    /// CSS Grid container and item properties (`&self.flex.grid`).
    pub fn grid(&self) -> &Grid {
        &self.flex.grid
    }

    /// `grid-template-columns`.
    pub fn grid_template_columns(&self) -> &GridTrackList {
        &self.flex.grid.template_columns
    }

    /// `grid-template-rows`.
    pub fn grid_template_rows(&self) -> &GridTrackList {
        &self.flex.grid.template_rows
    }

    /// `grid-template-areas`.
    pub fn grid_template_areas(&self) -> &GridTemplateAreas {
        &self.flex.grid.template_areas
    }

    /// `grid-auto-columns`.
    pub fn grid_auto_columns(&self) -> &GridAutoTracks {
        &self.flex.grid.auto_columns
    }

    /// `grid-auto-rows`.
    pub fn grid_auto_rows(&self) -> &GridAutoTracks {
        &self.flex.grid.auto_rows
    }

    /// `grid-auto-flow`.
    pub fn grid_auto_flow(&self) -> GridAutoFlow {
        self.flex.grid.auto_flow
    }

    /// `grid-column-start`.
    pub fn grid_column_start(&self) -> &GridLine {
        &self.flex.grid.column_start
    }

    /// `grid-column-end`.
    pub fn grid_column_end(&self) -> &GridLine {
        &self.flex.grid.column_end
    }

    /// `grid-row-start`.
    pub fn grid_row_start(&self) -> &GridLine {
        &self.flex.grid.row_start
    }

    /// `grid-row-end`.
    pub fn grid_row_end(&self) -> &GridLine {
        &self.flex.grid.row_end
    }

    // Shortcuts for what layout asks most.

    /// `display`.
    pub fn display(&self) -> Display {
        self.layout.display
    }

    /// `color`.
    pub fn color(&self) -> Rgba {
        self.text.color
    }

    /// `font-size` in pixels.
    pub fn font_size(&self) -> f32 {
        self.font.size
    }

    /// The line height in pixels, or `None` for `normal` (ask the font).
    pub fn line_height_px(&self) -> Option<f32> {
        self.font.line_height.resolve(self.font.size)
    }

    /// `background-color` with `currentcolor` resolved.
    pub fn background_color(&self) -> Rgba {
        self.paint.background_color.resolve(self.text.color)
    }

    /// The four border colours (top, right, bottom, left) with
    /// `currentcolor` resolved.
    pub fn border_colors(&self) -> Edges<Rgba> {
        let current = self.text.color;
        Edges {
            top: self.border.top.color.resolve(current),
            right: self.border.right.color.resolve(current),
            bottom: self.border.bottom.color.resolve(current),
            left: self.border.left.color.resolve(current),
        }
    }

    /// The four border widths in pixels (top, right, bottom, left).
    pub fn border_widths(&self) -> Edges<f32> {
        Edges {
            top: self.border.top.width,
            right: self.border.right.width,
            bottom: self.border.bottom.width,
            left: self.border.left.width,
        }
    }

    /// `text-decoration-color` with `currentcolor` resolved.
    pub fn text_decoration_color(&self) -> Rgba {
        self.paint.text_decoration_color.resolve(self.text.color)
    }

    /// `outline-color` with `currentcolor` resolved.
    pub fn outline_color(&self) -> Rgba {
        self.paint.outline_color.resolve(self.text.color)
    }

    /// True if `position` is not `static`.
    pub fn is_positioned(&self) -> bool {
        self.layout.position != Position::Static
    }

    /// True if `position` is `absolute` or `fixed`.
    pub fn is_out_of_flow_positioned(&self) -> bool {
        matches!(self.layout.position, Position::Absolute | Position::Fixed)
    }

    /// True if the element floats.
    pub fn is_floating(&self) -> bool {
        self.layout.float != Float::None
    }

    /// True if the two styles share every group, which is how equal styles
    /// from one [`Styles`](crate::Styles) compare. Cheaper than `==`.
    pub fn ptr_eq(&self, other: &ComputedStyle) -> bool {
        Arc::ptr_eq(&self.font, &other.font)
            && Arc::ptr_eq(&self.text, &other.text)
            && Arc::ptr_eq(&self.layout, &other.layout)
            && Arc::ptr_eq(&self.size, &other.size)
            && Arc::ptr_eq(&self.margin, &other.margin)
            && Arc::ptr_eq(&self.padding, &other.padding)
            && Arc::ptr_eq(&self.border, &other.border)
            && Arc::ptr_eq(&self.paint, &other.paint)
            && Arc::ptr_eq(&self.flex, &other.flex)
            && self.vars == other.vars
    }
}

impl Default for ComputedStyle {
    fn default() -> Self {
        ComputedStyle::initial()
    }
}

/// The one initial style: every style that leaves a group untouched points
/// at these allocations.
static INITIAL: OnceLock<ComputedStyle> = OnceLock::new();

fn build_initial() -> ComputedStyle {
    let side = BorderSide {
        width: 0.0,
        style: BorderStyle::None,
        color: Color::CurrentColor,
    };
    ComputedStyle {
        font: Arc::new(Font {
            family: Arc::from([FontFamily::Generic(GenericFamily::Serif)]),
            size: DEFAULT_FONT_SIZE,
            weight: 400,
            style: FontStyle::Normal,
            variant_caps: FontVariantCaps::Normal,
            stretch: 100.0,
            line_height: LineHeight::Normal,
            keyword_factor: 1.0,
            zoom: 1.0,
        }),
        text: Arc::new(Text {
            color: Rgba::BLACK,
            text_align: TextAlign::Start,
            text_indent: LengthPercentage::ZERO,
            text_transform: TextTransform::None,
            white_space: WhiteSpace::Normal,
            letter_spacing: 0.0,
            word_spacing: 0.0,
            word_break: WordBreak::Normal,
            overflow_wrap: OverflowWrap::Normal,
            tab_size: 8.0,
            direction: Direction::Ltr,
            visibility: Visibility::Visible,
            cursor: Cursor::Auto,
            pointer_events: PointerEvents::Auto,
            user_select: UserSelect::Auto,
            list_style_type: ListStyleType::Disc,
            list_style_position: ListStylePosition::Outside,
            list_style_image: ListStyleImage::None,
            border_collapse: BorderCollapse::Separate,
            border_spacing: (0.0, 0.0),
            caption_side: CaptionSide::Top,
            empty_cells: EmptyCells::Show,
            writing_mode: WritingMode::HorizontalTb,
            text_orientation: TextOrientation::Mixed,
            text_combine_upright: TextCombineUpright::None,
            extra: Extra::INITIAL,
        }),
        layout: Arc::new(Layout {
            display: Display::Inline,
            position: Position::Static,
            float: Float::None,
            clear: Clear::None,
            top: LengthPercentageAuto::Auto,
            right: LengthPercentageAuto::Auto,
            bottom: LengthPercentageAuto::Auto,
            left: LengthPercentageAuto::Auto,
            z_index: ZIndex::Auto,
            overflow_x: Overflow::Visible,
            overflow_y: Overflow::Visible,
            vertical_align: VerticalAlign::Baseline,
            table_layout: TableLayout::Auto,
            unicode_bidi: UnicodeBidi::Normal,
            zoom: 1.0,
        }),
        size: Arc::new(Sizing {
            box_sizing: BoxSizing::ContentBox,
            width: Size::Auto,
            height: Size::Auto,
            min_width: Size::Auto,
            min_height: Size::Auto,
            max_width: MaxSize::None,
            max_height: MaxSize::None,
            aspect_ratio: AspectRatio::AUTO,
        }),
        margin: Arc::new(Edges::all(LengthPercentageAuto::ZERO)),
        padding: Arc::new(Edges::all(LengthPercentage::ZERO)),
        border: Arc::new(Border {
            top: side,
            right: side,
            bottom: side,
            left: side,
            top_left_radius: CornerRadius::ZERO,
            top_right_radius: CornerRadius::ZERO,
            bottom_right_radius: CornerRadius::ZERO,
            bottom_left_radius: CornerRadius::ZERO,
        }),
        paint: Arc::new(Paint {
            background_color: Color::TRANSPARENT,
            background_image: BackgroundImage::None,
            opacity: 1.0,
            text_decoration_line: TextDecorationLine::NONE,
            text_decoration_style: TextDecorationStyle::Solid,
            text_decoration_color: Color::CurrentColor,
            text_overflow: TextOverflow::Clip,
            outline_width: 0.0,
            outline_style: OutlineStyle::None,
            outline_color: Color::CurrentColor,
            outline_offset: 0.0,
            object_fit: ObjectFit::Fill,
            content: Content::Normal,
            background_repeat: BackgroundRepeat::Repeat,
            background_attachment: BackgroundAttachment::Scroll,
            extra: Extra::INITIAL,
            motion: Extra::INITIAL,
        }),
        flex: Arc::new(Flex {
            direction: FlexDirection::Row,
            wrap: FlexWrap::Nowrap,
            grow: 0.0,
            shrink: 1.0,
            basis: FlexBasis::Size(Size::Auto),
            justify_content: JustifyContent::Normal,
            align_items: AlignItems::Normal,
            align_self: AlignItems::Auto,
            align_content: AlignContent::Normal,
            justify_items: JustifyContent::Normal,
            justify_self: JustifyContent::Auto,
            row_gap: Gap::Normal,
            column_gap: Gap::Normal,
            order: 0,
            grid: Extra::INITIAL,
        }),
        vars: 0,
    }
}
