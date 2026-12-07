//! The table of supported properties: their names, whether they inherit,
//! where their computed value lives, and how shorthands expand.

use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

use crate::calc::{LengthContext, SpecLen, non_negative};
use crate::computed::ComputedStyle;
use crate::interpolate::{Animate, Mix};
use crate::motion::MotionSpec;
use crate::values::*;

fn dup<T: Clone>(value: &T) -> T {
    value.clone()
}

macro_rules! flag {
    (inherited) => {
        true
    };
    (reset) => {
        false
    };
}

macro_rules! longhands {
    (
        stored { $( $id:ident $name:literal $inh:ident $group:ident $(. $rest:ident)+ ; )* }
        logical { $( $lid:ident $lname:literal [$g0:ident $g1:ident $g2:ident $g3:ident] $kind:expr ; )* }
    ) => {
        /// A longhand property. The discriminant indexes the cascade's tables.
        #[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
        #[repr(u8)]
        pub(crate) enum PropertyId {
            $( $id, )*
            $( $lid, )*
        }

        impl PropertyId {
            pub(crate) const ALL: &'static [PropertyId] = &[
                $( PropertyId::$id, )*
                $( PropertyId::$lid, )*
            ];
            pub(crate) const COUNT: usize = Self::ALL.len();

            pub(crate) fn name(self) -> &'static str {
                match self {
                    $( PropertyId::$id => $name, )*
                    $( PropertyId::$lid => $lname, )*
                }
            }

            /// Whether the property is inherited by default. The logical
            /// properties answer for their physical counterparts (none of
            /// which inherits).
            pub(crate) fn inherited(self) -> bool {
                match self {
                    $( PropertyId::$id => flag!($inh), )*
                    $( PropertyId::$lid => false, )*
                }
            }

            /// For a logical property (CSS Logical 1): the four physical
            /// properties it may stand for (top, right, bottom, left; for
            /// sizes width, height, width, height; for corners top-left,
            /// top-right, bottom-right, bottom-left) and which of them it is.
            pub(crate) fn physical(self) -> Option<([PropertyId; 4], Logical)> {
                match self {
                    $( PropertyId::$lid => Some((
                        [PropertyId::$g0, PropertyId::$g1, PropertyId::$g2, PropertyId::$g3],
                        $kind,
                    )), )*
                    _ => None,
                }
            }
        }

        /// Copies the computed value of one property from `src` to `dst`,
        /// leaving `dst`'s group shared when the values are already equal.
        pub(crate) fn copy_longhand(id: PropertyId, dst: &mut ComputedStyle, src: &ComputedStyle) {
            match id {
                $(
                    PropertyId::$id => {
                        if dst.$group$(.$rest)+ != src.$group$(.$rest)+ {
                            Arc::make_mut(&mut dst.$group)$(.$rest)+ = dup(&src.$group$(.$rest)+);
                        }
                    }
                )*
                $( PropertyId::$lid => {} )*
            }
        }

        /// Whether two styles have the same computed value of `id`.
        pub(crate) fn longhand_eq(id: PropertyId, a: &ComputedStyle, b: &ComputedStyle) -> bool {
            match id {
                $( PropertyId::$id => a.$group$(.$rest)+ == b.$group$(.$rest)+, )*
                $( PropertyId::$lid => true, )*
            }
        }

        /// Stores in `out` the value of `id` a fraction `p` of the way from
        /// `from`'s to `to`'s. False, leaving `out` alone, if the two
        /// values do not interpolate.
        pub(crate) fn animate_longhand(
            id: PropertyId,
            from: &ComputedStyle,
            to: &ComputedStyle,
            p: f64,
            mix: &Mix,
            out: &mut ComputedStyle,
        ) -> bool {
            match id {
                $(
                    PropertyId::$id => {
                        match Animate::animate(&from.$group$(.$rest)+, &to.$group$(.$rest)+, p, mix) {
                            Some(value) => {
                                if out.$group$(.$rest)+ != value {
                                    Arc::make_mut(&mut out.$group)$(.$rest)+ = value;
                                }
                                true
                            }
                            None => false,
                        }
                    }
                )*
                $( PropertyId::$lid => false, )*
            }
        }
    };
}

longhands! {
    stored {
        // Font group (inherited). FontSize is applied before everything
        // else because `em` lengths refer to it.
        FontFamily "font-family" inherited font.family;
        FontSize "font-size" inherited font.size;
        FontWeight "font-weight" inherited font.weight;
        FontStyle "font-style" inherited font.style;
        FontVariantCaps "font-variant-caps" inherited font.variant_caps;
        FontStretch "font-stretch" inherited font.stretch;
        LineHeight "line-height" inherited font.line_height;
        // Text group (inherited).
        Color "color" inherited text.color;
        TextAlign "text-align" inherited text.text_align;
        TextIndent "text-indent" inherited text.text_indent;
        TextTransform "text-transform" inherited text.text_transform;
        WhiteSpace "white-space" inherited text.white_space;
        LetterSpacing "letter-spacing" inherited text.letter_spacing;
        WordSpacing "word-spacing" inherited text.word_spacing;
        WordBreak "word-break" inherited text.word_break;
        OverflowWrap "overflow-wrap" inherited text.overflow_wrap;
        TabSize "tab-size" inherited text.tab_size;
        Direction "direction" inherited text.direction;
        Visibility "visibility" inherited text.visibility;
        Cursor "cursor" inherited text.cursor;
        PointerEvents "pointer-events" inherited text.pointer_events;
        UserSelect "user-select" inherited text.user_select;
        ListStyleType "list-style-type" inherited text.list_style_type;
        ListStylePosition "list-style-position" inherited text.list_style_position;
        ListStyleImage "list-style-image" inherited text.list_style_image;
        BorderCollapse "border-collapse" inherited text.border_collapse;
        BorderSpacing "border-spacing" inherited text.border_spacing;
        CaptionSide "caption-side" inherited text.caption_side;
        EmptyCells "empty-cells" inherited text.empty_cells;
        WritingMode "writing-mode" inherited text.writing_mode;
        TextOrientation "text-orientation" inherited text.text_orientation;
        TextCombineUpright "text-combine-upright" inherited text.text_combine_upright;
        Quotes "quotes" inherited text.extra.quotes;
        Orphans "orphans" inherited text.extra.orphans;
        Widows "widows" inherited text.extra.widows;
        ImageRendering "image-rendering" inherited text.extra.image_rendering;
        // Layout group.
        Display "display" reset layout.display;
        Position "position" reset layout.position;
        Float "float" reset layout.float;
        Clear "clear" reset layout.clear;
        Top "top" reset layout.top;
        Right "right" reset layout.right;
        Bottom "bottom" reset layout.bottom;
        Left "left" reset layout.left;
        ZIndex "z-index" reset layout.z_index;
        OverflowX "overflow-x" reset layout.overflow_x;
        OverflowY "overflow-y" reset layout.overflow_y;
        VerticalAlign "vertical-align" reset layout.vertical_align;
        TableLayout "table-layout" reset layout.table_layout;
        UnicodeBidi "unicode-bidi" reset layout.unicode_bidi;
        Zoom "zoom" reset layout.zoom;
        Clip "clip" reset paint.extra.clip;
        PageBreakBefore "page-break-before" reset paint.extra.page_break_before;
        PageBreakAfter "page-break-after" reset paint.extra.page_break_after;
        PageBreakInside "page-break-inside" reset paint.extra.page_break_inside;
        Contain "contain" reset paint.extra.contain;
        ContainerType "container-type" reset paint.extra.container_type;
        // Sizing group.
        BoxSizing "box-sizing" reset size.box_sizing;
        Width "width" reset size.width;
        Height "height" reset size.height;
        MinWidth "min-width" reset size.min_width;
        MinHeight "min-height" reset size.min_height;
        MaxWidth "max-width" reset size.max_width;
        MaxHeight "max-height" reset size.max_height;
        AspectRatio "aspect-ratio" reset size.aspect_ratio;
        // Margin and padding.
        MarginTop "margin-top" reset margin.top;
        MarginRight "margin-right" reset margin.right;
        MarginBottom "margin-bottom" reset margin.bottom;
        MarginLeft "margin-left" reset margin.left;
        PaddingTop "padding-top" reset padding.top;
        PaddingRight "padding-right" reset padding.right;
        PaddingBottom "padding-bottom" reset padding.bottom;
        PaddingLeft "padding-left" reset padding.left;
        // Border group.
        BorderTopWidth "border-top-width" reset border.top.width;
        BorderRightWidth "border-right-width" reset border.right.width;
        BorderBottomWidth "border-bottom-width" reset border.bottom.width;
        BorderLeftWidth "border-left-width" reset border.left.width;
        BorderTopStyle "border-top-style" reset border.top.style;
        BorderRightStyle "border-right-style" reset border.right.style;
        BorderBottomStyle "border-bottom-style" reset border.bottom.style;
        BorderLeftStyle "border-left-style" reset border.left.style;
        BorderTopColor "border-top-color" reset border.top.color;
        BorderRightColor "border-right-color" reset border.right.color;
        BorderBottomColor "border-bottom-color" reset border.bottom.color;
        BorderLeftColor "border-left-color" reset border.left.color;
        BorderTopLeftRadius "border-top-left-radius" reset border.top_left_radius;
        BorderTopRightRadius "border-top-right-radius" reset border.top_right_radius;
        BorderBottomRightRadius "border-bottom-right-radius" reset border.bottom_right_radius;
        BorderBottomLeftRadius "border-bottom-left-radius" reset border.bottom_left_radius;
        // Paint group.
        BackgroundColor "background-color" reset paint.background_color;
        BackgroundImage "background-image" reset paint.background_image;
        Opacity "opacity" reset paint.opacity;
        TextDecorationLine "text-decoration-line" reset paint.text_decoration_line;
        TextDecorationStyle "text-decoration-style" reset paint.text_decoration_style;
        TextDecorationColor "text-decoration-color" reset paint.text_decoration_color;
        TextOverflow "text-overflow" reset paint.text_overflow;
        OutlineWidth "outline-width" reset paint.outline_width;
        OutlineStyle "outline-style" reset paint.outline_style;
        OutlineColor "outline-color" reset paint.outline_color;
        OutlineOffset "outline-offset" reset paint.outline_offset;
        ObjectFit "object-fit" reset paint.object_fit;
        Content "content" reset paint.content;
        BackgroundRepeat "background-repeat" reset paint.background_repeat;
        BackgroundAttachment "background-attachment" reset paint.background_attachment;
        BackgroundPosition "background-position" reset paint.extra.background_position;
        BackgroundSize "background-size" reset paint.extra.background_size;
        BackgroundOrigin "background-origin" reset paint.extra.background_origin;
        BackgroundClip "background-clip" reset paint.extra.background_clip;
        BoxShadow "box-shadow" reset paint.extra.box_shadow;
        Transform "transform" reset paint.extra.transform;
        TransformOrigin "transform-origin" reset paint.extra.transform_origin;
        Filter "filter" reset paint.extra.filter;
        ClipPath "clip-path" reset paint.extra.clip_path;
        ObjectPosition "object-position" reset paint.extra.object_position;
        CounterReset "counter-reset" reset paint.extra.counter_reset;
        CounterIncrement "counter-increment" reset paint.extra.counter_increment;
        CounterSet "counter-set" reset paint.extra.counter_set;
        // Transitions and animations (in `paint.motion`).
        TransitionProperty "transition-property" reset paint.motion.transition_property;
        TransitionDuration "transition-duration" reset paint.motion.transition_duration;
        TransitionTimingFunction "transition-timing-function" reset paint.motion.transition_timing_function;
        TransitionDelay "transition-delay" reset paint.motion.transition_delay;
        TransitionBehavior "transition-behavior" reset paint.motion.transition_behavior;
        AnimationName "animation-name" reset paint.motion.animation_name;
        AnimationDuration "animation-duration" reset paint.motion.animation_duration;
        AnimationTimingFunction "animation-timing-function" reset paint.motion.animation_timing_function;
        AnimationDelay "animation-delay" reset paint.motion.animation_delay;
        AnimationIterationCount "animation-iteration-count" reset paint.motion.animation_iteration_count;
        AnimationDirection "animation-direction" reset paint.motion.animation_direction;
        AnimationFillMode "animation-fill-mode" reset paint.motion.animation_fill_mode;
        AnimationPlayState "animation-play-state" reset paint.motion.animation_play_state;
        // Flex group.
        FlexDirection "flex-direction" reset flex.direction;
        FlexWrap "flex-wrap" reset flex.wrap;
        FlexGrow "flex-grow" reset flex.grow;
        FlexShrink "flex-shrink" reset flex.shrink;
        FlexBasis "flex-basis" reset flex.basis;
        JustifyContent "justify-content" reset flex.justify_content;
        AlignItems "align-items" reset flex.align_items;
        AlignSelf "align-self" reset flex.align_self;
        AlignContent "align-content" reset flex.align_content;
        JustifyItems "justify-items" reset flex.justify_items;
        JustifySelf "justify-self" reset flex.justify_self;
        RowGap "row-gap" reset flex.row_gap;
        ColumnGap "column-gap" reset flex.column_gap;
        Order "order" reset flex.order;
        // Grid (stored out-of-line in `flex.grid`).
        GridTemplateColumns "grid-template-columns" reset flex.grid.template_columns;
        GridTemplateRows "grid-template-rows" reset flex.grid.template_rows;
        GridTemplateAreas "grid-template-areas" reset flex.grid.template_areas;
        GridAutoColumns "grid-auto-columns" reset flex.grid.auto_columns;
        GridAutoRows "grid-auto-rows" reset flex.grid.auto_rows;
        GridAutoFlow "grid-auto-flow" reset flex.grid.auto_flow;
        GridColumnStart "grid-column-start" reset flex.grid.column_start;
        GridColumnEnd "grid-column-end" reset flex.grid.column_end;
        GridRowStart "grid-row-start" reset flex.grid.row_start;
        GridRowEnd "grid-row-end" reset flex.grid.row_end;
    }
    logical {
        MarginBlockStart "margin-block-start" [MarginTop MarginRight MarginBottom MarginLeft] Logical::BlockStart;
        MarginBlockEnd "margin-block-end" [MarginTop MarginRight MarginBottom MarginLeft] Logical::BlockEnd;
        MarginInlineStart "margin-inline-start" [MarginTop MarginRight MarginBottom MarginLeft] Logical::InlineStart;
        MarginInlineEnd "margin-inline-end" [MarginTop MarginRight MarginBottom MarginLeft] Logical::InlineEnd;
        PaddingBlockStart "padding-block-start" [PaddingTop PaddingRight PaddingBottom PaddingLeft] Logical::BlockStart;
        PaddingBlockEnd "padding-block-end" [PaddingTop PaddingRight PaddingBottom PaddingLeft] Logical::BlockEnd;
        PaddingInlineStart "padding-inline-start" [PaddingTop PaddingRight PaddingBottom PaddingLeft] Logical::InlineStart;
        PaddingInlineEnd "padding-inline-end" [PaddingTop PaddingRight PaddingBottom PaddingLeft] Logical::InlineEnd;
        InsetBlockStart "inset-block-start" [Top Right Bottom Left] Logical::BlockStart;
        InsetBlockEnd "inset-block-end" [Top Right Bottom Left] Logical::BlockEnd;
        InsetInlineStart "inset-inline-start" [Top Right Bottom Left] Logical::InlineStart;
        InsetInlineEnd "inset-inline-end" [Top Right Bottom Left] Logical::InlineEnd;
        BorderBlockStartWidth "border-block-start-width" [BorderTopWidth BorderRightWidth BorderBottomWidth BorderLeftWidth] Logical::BlockStart;
        BorderBlockStartStyle "border-block-start-style" [BorderTopStyle BorderRightStyle BorderBottomStyle BorderLeftStyle] Logical::BlockStart;
        BorderBlockStartColor "border-block-start-color" [BorderTopColor BorderRightColor BorderBottomColor BorderLeftColor] Logical::BlockStart;
        BorderBlockEndWidth "border-block-end-width" [BorderTopWidth BorderRightWidth BorderBottomWidth BorderLeftWidth] Logical::BlockEnd;
        BorderBlockEndStyle "border-block-end-style" [BorderTopStyle BorderRightStyle BorderBottomStyle BorderLeftStyle] Logical::BlockEnd;
        BorderBlockEndColor "border-block-end-color" [BorderTopColor BorderRightColor BorderBottomColor BorderLeftColor] Logical::BlockEnd;
        BorderInlineStartWidth "border-inline-start-width" [BorderTopWidth BorderRightWidth BorderBottomWidth BorderLeftWidth] Logical::InlineStart;
        BorderInlineStartStyle "border-inline-start-style" [BorderTopStyle BorderRightStyle BorderBottomStyle BorderLeftStyle] Logical::InlineStart;
        BorderInlineStartColor "border-inline-start-color" [BorderTopColor BorderRightColor BorderBottomColor BorderLeftColor] Logical::InlineStart;
        BorderInlineEndWidth "border-inline-end-width" [BorderTopWidth BorderRightWidth BorderBottomWidth BorderLeftWidth] Logical::InlineEnd;
        BorderInlineEndStyle "border-inline-end-style" [BorderTopStyle BorderRightStyle BorderBottomStyle BorderLeftStyle] Logical::InlineEnd;
        BorderInlineEndColor "border-inline-end-color" [BorderTopColor BorderRightColor BorderBottomColor BorderLeftColor] Logical::InlineEnd;
        InlineSize "inline-size" [Width Height Width Height] Logical::InlineSize;
        BlockSize "block-size" [Width Height Width Height] Logical::BlockSize;
        MinInlineSize "min-inline-size" [MinWidth MinHeight MinWidth MinHeight] Logical::InlineSize;
        MinBlockSize "min-block-size" [MinWidth MinHeight MinWidth MinHeight] Logical::BlockSize;
        MaxInlineSize "max-inline-size" [MaxWidth MaxHeight MaxWidth MaxHeight] Logical::InlineSize;
        MaxBlockSize "max-block-size" [MaxWidth MaxHeight MaxWidth MaxHeight] Logical::BlockSize;
        BorderStartStartRadius "border-start-start-radius" [BorderTopLeftRadius BorderTopRightRadius BorderBottomRightRadius BorderBottomLeftRadius] Logical::Corner(false, false);
        BorderStartEndRadius "border-start-end-radius" [BorderTopLeftRadius BorderTopRightRadius BorderBottomRightRadius BorderBottomLeftRadius] Logical::Corner(false, true);
        BorderEndStartRadius "border-end-start-radius" [BorderTopLeftRadius BorderTopRightRadius BorderBottomRightRadius BorderBottomLeftRadius] Logical::Corner(true, false);
        BorderEndEndRadius "border-end-end-radius" [BorderTopLeftRadius BorderTopRightRadius BorderBottomRightRadius BorderBottomLeftRadius] Logical::Corner(true, true);
    }
}

/// Which physical property of its group a logical property stands for.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Logical {
    BlockStart,
    BlockEnd,
    InlineStart,
    InlineEnd,
    InlineSize,
    BlockSize,
    /// A corner: (at the block end, at the inline end).
    Corner(bool, bool),
}

/// The physical side (0 top, 1 right, 2 bottom, 3 left) of a logical side
/// in a writing mode and direction (CSS Writing Modes 3, section 6.4).
pub(crate) fn physical_side(side: Logical, mode: WritingMode, rtl: bool) -> usize {
    const TOP: usize = 0;
    const RIGHT: usize = 1;
    const BOTTOM: usize = 2;
    const LEFT: usize = 3;
    let (block_start, inline_start) = match mode {
        WritingMode::HorizontalTb => (TOP, if rtl { RIGHT } else { LEFT }),
        WritingMode::VerticalRl | WritingMode::SidewaysRl => {
            (RIGHT, if rtl { BOTTOM } else { TOP })
        }
        WritingMode::VerticalLr => (LEFT, if rtl { BOTTOM } else { TOP }),
        WritingMode::SidewaysLr => (LEFT, if rtl { TOP } else { BOTTOM }),
    };
    match side {
        Logical::BlockEnd => (block_start + 2) % 4,
        Logical::InlineStart => inline_start,
        Logical::InlineEnd => (inline_start + 2) % 4,
        _ => block_start,
    }
}

impl PropertyId {
    pub(crate) fn from_index(index: usize) -> Option<PropertyId> {
        Self::ALL.get(index).copied()
    }

    /// Whether this is a logical property, which stands for a physical one.
    pub(crate) fn is_logical(self) -> bool {
        self.physical().is_some()
    }

    /// The physical property a logical property stands for in a writing
    /// mode and direction; `None` for a physical property.
    pub(crate) fn physical_in(self, mode: WritingMode, rtl: bool) -> Option<PropertyId> {
        let (group, logical) = self.physical()?;
        let index = match logical {
            Logical::InlineSize => usize::from(mode.is_vertical()),
            Logical::BlockSize => usize::from(!mode.is_vertical()),
            Logical::Corner(block_end, inline_end) => {
                let block_side = if block_end {
                    Logical::BlockEnd
                } else {
                    Logical::BlockStart
                };
                let inline_side = if inline_end {
                    Logical::InlineEnd
                } else {
                    Logical::InlineStart
                };
                let block = physical_side(block_side, mode, rtl);
                let inline = physical_side(inline_side, mode, rtl);
                // One of the two is top or bottom, the other left or right.
                let (vertical, horizontal) = if block.is_multiple_of(2) {
                    (block, inline)
                } else {
                    (inline, block)
                };
                match (vertical, horizontal) {
                    (0, 3) => 0,
                    (0, _) => 1,
                    (_, 1) => 2,
                    _ => 3,
                }
            }
            side => physical_side(side, mode, rtl),
        };
        Some(group[index])
    }

    /// The property whose value syntax this one shares: itself, or for a
    /// logical property its physical counterpart.
    pub(crate) fn syntax(self) -> PropertyId {
        self.physical_in(WritingMode::HorizontalTb, false)
            .unwrap_or(self)
    }
}

/// The CSS-wide keywords.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Wide {
    Initial,
    Inherit,
    Unset,
    Revert,
    RevertLayer,
}

impl Wide {
    pub(crate) fn from_css(keyword: &str) -> Option<Wide> {
        const TABLE: [(&str, Wide); 5] = [
            ("initial", Wide::Initial),
            ("inherit", Wide::Inherit),
            ("unset", Wide::Unset),
            ("revert", Wide::Revert),
            ("revert-layer", Wide::RevertLayer),
        ];
        TABLE
            .iter()
            .find(|entry| entry.0.eq_ignore_ascii_case(keyword))
            .map(|entry| entry.1)
    }
}

/// A colour as specified.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum SpecColor {
    Rgba(Rgba),
    CurrentColor,
}

/// One piece of a specified `content` value.
#[derive(Clone, PartialEq, Debug)]
pub(crate) enum ContentSpec {
    Item(ContentItem),
    /// `attr(name)`, replaced by the attribute's value when computed.
    Attr(Arc<str>),
}

/// Specified track breadth (before font/viewport lengths are resolved).
#[derive(Clone, PartialEq, Debug)]
pub(crate) enum SpecTrackBreadth {
    Length(SpecLen),
    Fr(f32),
    MinContent,
    MaxContent,
    Auto,
}

impl SpecTrackBreadth {
    pub(crate) fn compute(&self, cx: &LengthContext) -> TrackBreadth {
        match self {
            SpecTrackBreadth::Length(len) => TrackBreadth::Length(non_negative(len.compute(cx))),
            SpecTrackBreadth::Fr(fr) => TrackBreadth::Fr(clean(fr.max(0.0))),
            SpecTrackBreadth::MinContent => TrackBreadth::MinContent,
            SpecTrackBreadth::MaxContent => TrackBreadth::MaxContent,
            SpecTrackBreadth::Auto => TrackBreadth::Auto,
        }
    }

    pub(crate) fn uses_font_metrics(&self) -> bool {
        matches!(self, SpecTrackBreadth::Length(len) if len.uses_font_metrics())
    }

    pub(crate) fn with_font_metrics(&self, ex: f32, ch: f32) -> SpecTrackBreadth {
        match self {
            SpecTrackBreadth::Length(len) => SpecTrackBreadth::Length(len.with_font_metrics(ex, ch)),
            other => other.clone(),
        }
    }
}

/// Specified `<track-size>`.
#[derive(Clone, PartialEq, Debug)]
pub(crate) enum SpecTrackSize {
    Breadth(SpecTrackBreadth),
    MinMax(SpecTrackBreadth, SpecTrackBreadth),
    FitContent(SpecLen),
}

impl SpecTrackSize {
    pub(crate) fn is_fixed(&self) -> bool {
        matches!(
            self,
            SpecTrackSize::Breadth(SpecTrackBreadth::Length(_))
                | SpecTrackSize::MinMax(SpecTrackBreadth::Length(_), _)
                | SpecTrackSize::MinMax(_, SpecTrackBreadth::Length(_))
        )
    }

    pub(crate) fn compute(&self, cx: &LengthContext) -> TrackSize {
        match self {
            SpecTrackSize::Breadth(b) => TrackSize::Breadth(b.compute(cx)),
            SpecTrackSize::MinMax(min, max) => TrackSize::MinMax(min.compute(cx), max.compute(cx)),
            SpecTrackSize::FitContent(len) => {
                TrackSize::FitContent(non_negative(len.compute(cx)))
            }
        }
    }

    pub(crate) fn uses_font_metrics(&self) -> bool {
        match self {
            SpecTrackSize::Breadth(b) => b.uses_font_metrics(),
            SpecTrackSize::MinMax(a, b) => a.uses_font_metrics() || b.uses_font_metrics(),
            SpecTrackSize::FitContent(len) => len.uses_font_metrics(),
        }
    }

    pub(crate) fn with_font_metrics(&self, ex: f32, ch: f32) -> SpecTrackSize {
        match self {
            SpecTrackSize::Breadth(b) => SpecTrackSize::Breadth(b.with_font_metrics(ex, ch)),
            SpecTrackSize::MinMax(a, b) => {
                SpecTrackSize::MinMax(a.with_font_metrics(ex, ch), b.with_font_metrics(ex, ch))
            }
            SpecTrackSize::FitContent(len) => {
                SpecTrackSize::FitContent(len.with_font_metrics(ex, ch))
            }
        }
    }
}

/// Specified `repeat(...)` entry.
#[derive(Clone, PartialEq, Debug)]
pub(crate) struct SpecTrackRepeat {
    pub count: RepeatCount,
    pub tracks: Box<[SpecTrackSize]>,
    pub line_names: Box<[Box<[Arc<str>]>]>,
}

/// Specified item inside a grid track template.
#[derive(Clone, PartialEq, Debug)]
pub(crate) enum SpecTrackListItem {
    Track(SpecTrackSize),
    Repeat(SpecTrackRepeat),
}

/// Specified `grid-template-columns` / `grid-template-rows` value.
#[derive(Clone, PartialEq, Debug)]
pub(crate) struct SpecTrackTemplate {
    pub items: Box<[SpecTrackListItem]>,
    pub line_names: Box<[Box<[Arc<str>]>]>,
}

impl SpecTrackTemplate {
    pub(crate) fn compute(&self, cx: &LengthContext) -> GridTrackTemplate {
        let items = self
            .items
            .iter()
            .map(|item| match item {
                SpecTrackListItem::Track(size) => TrackListItem::Track(size.compute(cx)),
                SpecTrackListItem::Repeat(rep) => TrackListItem::Repeat(TrackRepeat {
                    count: rep.count,
                    tracks: rep.tracks.iter().map(|t| t.compute(cx)).collect(),
                    line_names: rep.line_names.clone(),
                }),
            })
            .collect();
        GridTrackTemplate {
            items,
            line_names: self.line_names.clone(),
        }
    }

    pub(crate) fn uses_font_metrics(&self) -> bool {
        self.items.iter().any(|item| match item {
            SpecTrackListItem::Track(size) => size.uses_font_metrics(),
            SpecTrackListItem::Repeat(rep) => {
                rep.tracks.iter().any(SpecTrackSize::uses_font_metrics)
            }
        })
    }

    pub(crate) fn with_font_metrics(&self, ex: f32, ch: f32) -> SpecTrackTemplate {
        let items = self
            .items
            .iter()
            .map(|item| match item {
                SpecTrackListItem::Track(size) => {
                    SpecTrackListItem::Track(size.with_font_metrics(ex, ch))
                }
                SpecTrackListItem::Repeat(rep) => SpecTrackListItem::Repeat(SpecTrackRepeat {
                    count: rep.count,
                    tracks: rep
                        .tracks
                        .iter()
                        .map(|t| t.with_font_metrics(ex, ch))
                        .collect(),
                    line_names: rep.line_names.clone(),
                }),
            })
            .collect();
        SpecTrackTemplate {
            items,
            line_names: self.line_names.clone(),
        }
    }
}

/// Specified `background-size` (first layer).
#[derive(Clone, PartialEq, Debug)]
pub(crate) enum SpecBackgroundSize {
    Cover,
    Contain,
    Size(Option<SpecLen>, Option<SpecLen>),
}

impl SpecBackgroundSize {
    pub(crate) const AUTO: SpecBackgroundSize = SpecBackgroundSize::Size(None, None);

    pub(crate) fn compute(&self, cx: &LengthContext) -> BackgroundSize {
        let one = |opt: &Option<SpecLen>| match opt {
            None => LengthPercentageAuto::Auto,
            Some(len) => non_negative(len.compute(cx)).into(),
        };
        match self {
            SpecBackgroundSize::Cover => BackgroundSize::Cover,
            SpecBackgroundSize::Contain => BackgroundSize::Contain,
            SpecBackgroundSize::Size(w, h) => BackgroundSize::Size(one(w), one(h)),
        }
    }

    pub(crate) fn uses_font_metrics(&self) -> bool {
        match self {
            SpecBackgroundSize::Size(w, h) => {
                w.as_ref().is_some_and(SpecLen::uses_font_metrics)
                    || h.as_ref().is_some_and(SpecLen::uses_font_metrics)
            }
            _ => false,
        }
    }

    pub(crate) fn with_font_metrics(&self, ex: f32, ch: f32) -> SpecBackgroundSize {
        match self {
            SpecBackgroundSize::Size(w, h) => SpecBackgroundSize::Size(
                w.as_ref().map(|l| l.with_font_metrics(ex, ch)),
                h.as_ref().map(|l| l.with_font_metrics(ex, ch)),
            ),
            other => other.clone(),
        }
    }
}

/// Specified gradient colour stop.
#[derive(Clone, PartialEq, Debug)]
pub(crate) struct SpecColorStop {
    pub color: SpecColor,
    pub position: Option<SpecLen>,
}

/// Specified `radial-gradient()` size.
#[derive(Clone, PartialEq, Debug)]
pub(crate) enum SpecRadialSize {
    Extent(RadialExtent),
    CircleRadius(SpecLen),
    EllipseRadii(SpecLen, SpecLen),
}

/// Specified gradient image.
#[derive(Clone, PartialEq, Debug)]
pub(crate) enum SpecGradient {
    Linear {
        direction: GradientDirection,
        stops: Box<[SpecColorStop]>,
        repeating: bool,
    },
    Radial {
        shape: RadialShape,
        size: SpecRadialSize,
        position: (SpecLen, SpecLen),
        stops: Box<[SpecColorStop]>,
        repeating: bool,
    },
}

impl SpecGradient {
    pub(crate) fn compute(&self, cx: &LengthContext) -> Gradient {
        let to_color = |c: SpecColor| match c {
            SpecColor::Rgba(rgba) => Color::Rgba(rgba),
            SpecColor::CurrentColor => Color::CurrentColor,
        };
        let map_stops = |stops: &[SpecColorStop]| -> Box<[ColorStop]> {
            stops
                .iter()
                .map(|stop| ColorStop {
                    color: to_color(stop.color),
                    position: stop.position.as_ref().map(|len| len.compute(cx)),
                })
                .collect()
        };
        match self {
            SpecGradient::Linear {
                direction,
                stops,
                repeating,
            } => Gradient::Linear(LinearGradient {
                direction: match *direction {
                    GradientDirection::Angle(deg) => GradientDirection::Angle(clean(deg)),
                    other => other,
                },
                stops: map_stops(stops),
                repeating: *repeating,
            }),
            SpecGradient::Radial {
                shape,
                size,
                position,
                stops,
                repeating,
            } => Gradient::Radial(RadialGradient {
                shape: *shape,
                size: match size {
                    SpecRadialSize::Extent(e) => RadialSize::Extent(*e),
                    SpecRadialSize::CircleRadius(len) => {
                        RadialSize::CircleRadius(clean(len.compute_px(cx, 0.0).max(0.0)))
                    }
                    SpecRadialSize::EllipseRadii(rx, ry) => RadialSize::EllipseRadii(
                        non_negative(rx.compute(cx)),
                        non_negative(ry.compute(cx)),
                    ),
                },
                position: BackgroundPosition {
                    x: position.0.compute(cx),
                    y: position.1.compute(cx),
                },
                stops: map_stops(stops),
                repeating: *repeating,
            }),
        }
    }

    pub(crate) fn uses_font_metrics(&self) -> bool {
        let stops_use = |stops: &[SpecColorStop]| {
            stops
                .iter()
                .any(|s| s.position.as_ref().is_some_and(SpecLen::uses_font_metrics))
        };
        match self {
            SpecGradient::Linear { stops, .. } => stops_use(stops),
            SpecGradient::Radial {
                size,
                position,
                stops,
                ..
            } => {
                let size_uses = match size {
                    SpecRadialSize::Extent(_) => false,
                    SpecRadialSize::CircleRadius(r) => r.uses_font_metrics(),
                    SpecRadialSize::EllipseRadii(rx, ry) => {
                        rx.uses_font_metrics() || ry.uses_font_metrics()
                    }
                };
                size_uses
                    || position.0.uses_font_metrics()
                    || position.1.uses_font_metrics()
                    || stops_use(stops)
            }
        }
    }

    pub(crate) fn with_font_metrics(&self, ex: f32, ch: f32) -> SpecGradient {
        let map_stops = |stops: &[SpecColorStop]| -> Box<[SpecColorStop]> {
            stops
                .iter()
                .map(|s| SpecColorStop {
                    color: s.color,
                    position: s.position.as_ref().map(|l| l.with_font_metrics(ex, ch)),
                })
                .collect()
        };
        match self {
            SpecGradient::Linear {
                direction,
                stops,
                repeating,
            } => SpecGradient::Linear {
                direction: *direction,
                stops: map_stops(stops),
                repeating: *repeating,
            },
            SpecGradient::Radial {
                shape,
                size,
                position,
                stops,
                repeating,
            } => SpecGradient::Radial {
                shape: *shape,
                size: match size {
                    SpecRadialSize::Extent(e) => SpecRadialSize::Extent(*e),
                    SpecRadialSize::CircleRadius(r) => {
                        SpecRadialSize::CircleRadius(r.with_font_metrics(ex, ch))
                    }
                    SpecRadialSize::EllipseRadii(rx, ry) => SpecRadialSize::EllipseRadii(
                        rx.with_font_metrics(ex, ch),
                        ry.with_font_metrics(ex, ch),
                    ),
                },
                position: (
                    position.0.with_font_metrics(ex, ch),
                    position.1.with_font_metrics(ex, ch),
                ),
                stops: map_stops(stops),
                repeating: *repeating,
            },
        }
    }
}

/// Specified `box-shadow` entry.
#[derive(Clone, PartialEq, Debug)]
pub(crate) struct SpecBoxShadow {
    pub offset_x: SpecLen,
    pub offset_y: SpecLen,
    pub blur: SpecLen,
    pub spread: SpecLen,
    pub color: SpecColor,
    pub inset: bool,
}

impl SpecBoxShadow {
    pub(crate) fn compute(&self, cx: &LengthContext) -> BoxShadow {
        BoxShadow {
            offset_x: clean(self.offset_x.compute_px(cx, 0.0)),
            offset_y: clean(self.offset_y.compute_px(cx, 0.0)),
            blur: clean(self.blur.compute_px(cx, 0.0).max(0.0)),
            spread: clean(self.spread.compute_px(cx, 0.0)),
            color: match self.color {
                SpecColor::Rgba(rgba) => Color::Rgba(rgba),
                SpecColor::CurrentColor => Color::CurrentColor,
            },
            inset: self.inset,
        }
    }

    pub(crate) fn uses_font_metrics(&self) -> bool {
        self.offset_x.uses_font_metrics()
            || self.offset_y.uses_font_metrics()
            || self.blur.uses_font_metrics()
            || self.spread.uses_font_metrics()
    }

    pub(crate) fn with_font_metrics(&self, ex: f32, ch: f32) -> SpecBoxShadow {
        SpecBoxShadow {
            offset_x: self.offset_x.with_font_metrics(ex, ch),
            offset_y: self.offset_y.with_font_metrics(ex, ch),
            blur: self.blur.with_font_metrics(ex, ch),
            spread: self.spread.with_font_metrics(ex, ch),
            color: self.color,
            inset: self.inset,
        }
    }
}

/// Specified 2D transform function.
#[derive(Clone, PartialEq, Debug)]
pub(crate) enum SpecTransformOp {
    Translate(SpecLen, SpecLen),
    Scale(f32, f32),
    Rotate(f32),
    Skew(f32, f32),
    Matrix([f32; 6]),
}

impl SpecTransformOp {
    pub(crate) fn compute(&self, cx: &LengthContext) -> TransformOp {
        match self {
            SpecTransformOp::Translate(x, y) => TransformOp::Translate(x.compute(cx), y.compute(cx)),
            SpecTransformOp::Scale(sx, sy) => TransformOp::Scale(clean(*sx), clean(*sy)),
            SpecTransformOp::Rotate(rad) => TransformOp::Rotate(clean(*rad)),
            SpecTransformOp::Skew(ax, ay) => TransformOp::Skew(clean(*ax), clean(*ay)),
            SpecTransformOp::Matrix(m) => TransformOp::Matrix(m.map(clean)),
        }
    }

    pub(crate) fn uses_font_metrics(&self) -> bool {
        matches!(self, SpecTransformOp::Translate(x, y) if x.uses_font_metrics() || y.uses_font_metrics())
    }

    pub(crate) fn with_font_metrics(&self, ex: f32, ch: f32) -> SpecTransformOp {
        match self {
            SpecTransformOp::Translate(x, y) => {
                SpecTransformOp::Translate(x.with_font_metrics(ex, ch), y.with_font_metrics(ex, ch))
            }
            other => other.clone(),
        }
    }
}

/// Specified CSS `filter` function.
#[derive(Clone, PartialEq, Debug)]
pub(crate) enum SpecFilterFunction {
    Blur(SpecLen),
    Brightness(f32),
    Contrast(f32),
    Grayscale(f32),
    HueRotate(f32),
    Invert(f32),
    Opacity(f32),
    Saturate(f32),
    Sepia(f32),
    DropShadow {
        dx: SpecLen,
        dy: SpecLen,
        blur: SpecLen,
        color: SpecColor,
    },
}

impl SpecFilterFunction {
    pub(crate) fn compute(&self, cx: &LengthContext) -> FilterFunction {
        match self {
            SpecFilterFunction::Blur(len) => {
                FilterFunction::Blur(clean(len.compute_px(cx, 0.0).max(0.0)))
            }
            SpecFilterFunction::Brightness(v) => FilterFunction::Brightness(clean(v.max(0.0))),
            SpecFilterFunction::Contrast(v) => FilterFunction::Contrast(clean(v.max(0.0))),
            SpecFilterFunction::Grayscale(v) => FilterFunction::Grayscale(clean(v.clamp(0.0, 1.0))),
            SpecFilterFunction::HueRotate(deg) => FilterFunction::HueRotate(clean(*deg)),
            SpecFilterFunction::Invert(v) => FilterFunction::Invert(clean(v.clamp(0.0, 1.0))),
            SpecFilterFunction::Opacity(v) => FilterFunction::Opacity(clean(v.clamp(0.0, 1.0))),
            SpecFilterFunction::Saturate(v) => FilterFunction::Saturate(clean(v.max(0.0))),
            SpecFilterFunction::Sepia(v) => FilterFunction::Sepia(clean(v.clamp(0.0, 1.0))),
            SpecFilterFunction::DropShadow {
                dx,
                dy,
                blur,
                color,
            } => FilterFunction::DropShadow {
                dx: clean(dx.compute_px(cx, 0.0)),
                dy: clean(dy.compute_px(cx, 0.0)),
                blur: clean(blur.compute_px(cx, 0.0).max(0.0)),
                color: match color {
                    SpecColor::Rgba(rgba) => Color::Rgba(*rgba),
                    SpecColor::CurrentColor => Color::CurrentColor,
                },
            },
        }
    }

    pub(crate) fn uses_font_metrics(&self) -> bool {
        match self {
            SpecFilterFunction::Blur(len) => len.uses_font_metrics(),
            SpecFilterFunction::DropShadow { dx, dy, blur, .. } => {
                dx.uses_font_metrics() || dy.uses_font_metrics() || blur.uses_font_metrics()
            }
            _ => false,
        }
    }

    pub(crate) fn with_font_metrics(&self, ex: f32, ch: f32) -> SpecFilterFunction {
        match self {
            SpecFilterFunction::Blur(len) => SpecFilterFunction::Blur(len.with_font_metrics(ex, ch)),
            SpecFilterFunction::DropShadow {
                dx,
                dy,
                blur,
                color,
            } => SpecFilterFunction::DropShadow {
                dx: dx.with_font_metrics(ex, ch),
                dy: dy.with_font_metrics(ex, ch),
                blur: blur.with_font_metrics(ex, ch),
                color: *color,
            },
            other => other.clone(),
        }
    }
}

/// Specified radius for `circle()` / `ellipse()` in `clip-path`.
#[derive(Clone, PartialEq, Debug)]
pub(crate) enum SpecClipRadius {
    ClosestSide,
    FarthestSide,
    Length(SpecLen),
}

impl SpecClipRadius {
    pub(crate) fn compute(&self, cx: &LengthContext) -> ClipRadius {
        match self {
            SpecClipRadius::ClosestSide => ClipRadius::ClosestSide,
            SpecClipRadius::FarthestSide => ClipRadius::FarthestSide,
            SpecClipRadius::Length(len) => ClipRadius::Length(non_negative(len.compute(cx))),
        }
    }

    pub(crate) fn uses_font_metrics(&self) -> bool {
        matches!(self, SpecClipRadius::Length(len) if len.uses_font_metrics())
    }

    pub(crate) fn with_font_metrics(&self, ex: f32, ch: f32) -> SpecClipRadius {
        match self {
            SpecClipRadius::Length(len) => SpecClipRadius::Length(len.with_font_metrics(ex, ch)),
            other => other.clone(),
        }
    }
}

/// Specified `<basic-shape>` for `clip-path`.
#[derive(Clone, PartialEq, Debug)]
pub(crate) enum SpecBasicShape {
    Inset {
        top: SpecLen,
        right: SpecLen,
        bottom: SpecLen,
        left: SpecLen,
        round: Option<[(SpecLen, SpecLen); 4]>,
    },
    Circle {
        radius: SpecClipRadius,
        cx: SpecLen,
        cy: SpecLen,
    },
    Ellipse {
        rx: SpecClipRadius,
        ry: SpecClipRadius,
        cx: SpecLen,
        cy: SpecLen,
    },
    Polygon {
        fill_rule: ClipFillRule,
        points: Box<[(SpecLen, SpecLen)]>,
    },
}

impl SpecBasicShape {
    pub(crate) fn compute(&self, cx: &LengthContext) -> BasicShape {
        match self {
            SpecBasicShape::Inset {
                top,
                right,
                bottom,
                left,
                round,
            } => BasicShape::Inset {
                top: top.compute(cx),
                right: right.compute(cx),
                bottom: bottom.compute(cx),
                left: left.compute(cx),
                round: round.as_ref().map(|corners| {
                    corners.each_ref().map(|(h, v)| crate::computed::CornerRadius {
                        horizontal: non_negative(h.compute(cx)),
                        vertical: non_negative(v.compute(cx)),
                    })
                }),
            },
            SpecBasicShape::Circle { radius, cx: x, cy: y } => BasicShape::Circle {
                radius: radius.compute(cx),
                cx: x.compute(cx),
                cy: y.compute(cx),
            },
            SpecBasicShape::Ellipse {
                rx,
                ry,
                cx: x,
                cy: y,
            } => BasicShape::Ellipse {
                rx: rx.compute(cx),
                ry: ry.compute(cx),
                cx: x.compute(cx),
                cy: y.compute(cx),
            },
            SpecBasicShape::Polygon { fill_rule, points } => BasicShape::Polygon {
                fill_rule: *fill_rule,
                points: points
                    .iter()
                    .map(|(x, y)| (x.compute(cx), y.compute(cx)))
                    .collect(),
            },
        }
    }

    pub(crate) fn uses_font_metrics(&self) -> bool {
        match self {
            SpecBasicShape::Inset {
                top,
                right,
                bottom,
                left,
                round,
            } => {
                top.uses_font_metrics()
                    || right.uses_font_metrics()
                    || bottom.uses_font_metrics()
                    || left.uses_font_metrics()
                    || round.as_ref().is_some_and(|corners| {
                        corners
                            .iter()
                            .any(|(h, v)| h.uses_font_metrics() || v.uses_font_metrics())
                    })
            }
            SpecBasicShape::Circle { radius, cx, cy } => {
                radius.uses_font_metrics() || cx.uses_font_metrics() || cy.uses_font_metrics()
            }
            SpecBasicShape::Ellipse { rx, ry, cx, cy } => {
                rx.uses_font_metrics()
                    || ry.uses_font_metrics()
                    || cx.uses_font_metrics()
                    || cy.uses_font_metrics()
            }
            SpecBasicShape::Polygon { points, .. } => points
                .iter()
                .any(|(x, y)| x.uses_font_metrics() || y.uses_font_metrics()),
        }
    }

    pub(crate) fn with_font_metrics(&self, ex: f32, ch: f32) -> SpecBasicShape {
        match self {
            SpecBasicShape::Inset {
                top,
                right,
                bottom,
                left,
                round,
            } => SpecBasicShape::Inset {
                top: top.with_font_metrics(ex, ch),
                right: right.with_font_metrics(ex, ch),
                bottom: bottom.with_font_metrics(ex, ch),
                left: left.with_font_metrics(ex, ch),
                round: round.as_ref().map(|corners| {
                    corners
                        .each_ref()
                        .map(|(h, v)| (h.with_font_metrics(ex, ch), v.with_font_metrics(ex, ch)))
                }),
            },
            SpecBasicShape::Circle { radius, cx, cy } => SpecBasicShape::Circle {
                radius: radius.with_font_metrics(ex, ch),
                cx: cx.with_font_metrics(ex, ch),
                cy: cy.with_font_metrics(ex, ch),
            },
            SpecBasicShape::Ellipse { rx, ry, cx, cy } => SpecBasicShape::Ellipse {
                rx: rx.with_font_metrics(ex, ch),
                ry: ry.with_font_metrics(ex, ch),
                cx: cx.with_font_metrics(ex, ch),
                cy: cy.with_font_metrics(ex, ch),
            },
            SpecBasicShape::Polygon { fill_rule, points } => SpecBasicShape::Polygon {
                fill_rule: *fill_rule,
                points: points
                    .iter()
                    .map(|(x, y)| (x.with_font_metrics(ex, ch), y.with_font_metrics(ex, ch)))
                    .collect(),
            },
        }
    }
}

/// A declared value of a longhand, parsed. What each variant means depends
/// on the property; `parse.rs` produces them and `apply.rs` consumes them.
#[derive(Clone, PartialEq, Debug)]
pub(crate) enum Spec {
    /// A CSS-wide keyword.
    Wide(Wide),
    /// The declaration contains `var()`: `value` indexes the cascade's
    /// table of unparsed values. For a longhand that came from a shorthand
    /// declaration, `shorthand` is that shorthand (as `Shorthand as u8 + 1`).
    Pending {
        value: u32,
        shorthand: u8,
    },
    /// A keyword: the index of the value in the property's enum.
    Kw(u8),
    Auto,
    None,
    Normal,
    Len(SpecLen),
    Num(f32),
    Int(i32),
    Color(SpecColor),
    /// Two lengths: a corner radius, `border-spacing`,
    /// `background-position` (horizontal, vertical), `transform-origin`.
    Pair(Box<(SpecLen, SpecLen)>),
    /// `clip: rect()`: top, right, bottom, left; `None` is `auto`.
    Rect(Box<[Option<SpecLen>; 4]>),
    /// `counter-reset`, `counter-increment`, `counter-set`.
    Counters(CounterList),
    /// `quotes`.
    Quotes(Quotes),
    /// `aspect-ratio`.
    Ratio(bool, Option<f32>),
    Families(Arc<[FontFamily]>),
    Url(Arc<str>),
    Content(Arc<[ContentSpec]>),
    /// `background-size`.
    BgSize(Box<SpecBackgroundSize>),
    /// Gradient `background-image`.
    Gradient(Arc<SpecGradient>),
    /// `box-shadow`.
    BoxShadows(Arc<[SpecBoxShadow]>),
    /// `transform`.
    Transforms(Arc<[SpecTransformOp]>),
    /// `filter`.
    Filters(Arc<[SpecFilterFunction]>),
    /// `clip-path`.
    ClipPath(Box<SpecBasicShape>),
    /// `grid-template-columns` and `grid-template-rows`.
    GridTracks(Arc<SpecTrackTemplate>),
    /// `grid-template-columns` and `grid-template-rows`: `subgrid`.
    Subgrid(Arc<SubgridNames>),
    /// `grid-auto-columns` and `grid-auto-rows`.
    GridAutoTracks(Arc<[SpecTrackSize]>),
    /// `grid-template-areas`.
    GridAreas(Arc<GridAreasData>),
    /// `grid-column-start`, `grid-column-end`, `grid-row-start`, `grid-row-end`.
    GridLine(Box<GridLine>),
    /// The `transition-*` and `animation-*` lists.
    Motion(MotionSpec),
}

/// The shorthand properties.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
#[repr(u8)]
pub(crate) enum Shorthand {
    All,
    Margin,
    Padding,
    Inset,
    Border,
    BorderTop,
    BorderRight,
    BorderBottom,
    BorderLeft,
    BorderWidth,
    BorderStyle,
    BorderColor,
    BorderRadius,
    Outline,
    Font,
    ListStyle,
    Background,
    TextDecoration,
    Overflow,
    Flex,
    FlexFlow,
    Gap,
    PlaceContent,
    PlaceItems,
    PlaceSelf,
    MarginBlock,
    MarginInline,
    PaddingBlock,
    PaddingInline,
    InsetBlock,
    InsetInline,
    BorderBlock,
    BorderInline,
    BorderInlineStart,
    BorderInlineEnd,
    BorderBlockStart,
    BorderBlockEnd,
    BorderBlockWidth,
    BorderBlockStyle,
    BorderBlockColor,
    BorderInlineWidth,
    BorderInlineStyle,
    BorderInlineColor,
    GridTemplate,
    Grid,
    GridColumn,
    GridRow,
    GridArea,
    Transition,
    Animation,
}

impl Shorthand {
    const TABLE: &'static [Shorthand] = &[
        Shorthand::All,
        Shorthand::Margin,
        Shorthand::Padding,
        Shorthand::Inset,
        Shorthand::Border,
        Shorthand::BorderTop,
        Shorthand::BorderRight,
        Shorthand::BorderBottom,
        Shorthand::BorderLeft,
        Shorthand::BorderWidth,
        Shorthand::BorderStyle,
        Shorthand::BorderColor,
        Shorthand::BorderRadius,
        Shorthand::Outline,
        Shorthand::Font,
        Shorthand::ListStyle,
        Shorthand::Background,
        Shorthand::TextDecoration,
        Shorthand::Overflow,
        Shorthand::Flex,
        Shorthand::FlexFlow,
        Shorthand::Gap,
        Shorthand::PlaceContent,
        Shorthand::PlaceItems,
        Shorthand::PlaceSelf,
        Shorthand::MarginBlock,
        Shorthand::MarginInline,
        Shorthand::PaddingBlock,
        Shorthand::PaddingInline,
        Shorthand::InsetBlock,
        Shorthand::InsetInline,
        Shorthand::BorderBlock,
        Shorthand::BorderInline,
        Shorthand::BorderInlineStart,
        Shorthand::BorderInlineEnd,
        Shorthand::BorderBlockStart,
        Shorthand::BorderBlockEnd,
        Shorthand::BorderBlockWidth,
        Shorthand::BorderBlockStyle,
        Shorthand::BorderBlockColor,
        Shorthand::BorderInlineWidth,
        Shorthand::BorderInlineStyle,
        Shorthand::BorderInlineColor,
        Shorthand::GridTemplate,
        Shorthand::Grid,
        Shorthand::GridColumn,
        Shorthand::GridRow,
        Shorthand::GridArea,
        Shorthand::Transition,
        Shorthand::Animation,
    ];

    pub(crate) fn from_index(index: u8) -> Option<Shorthand> {
        Self::TABLE.get(index as usize).copied()
    }

    /// The longhands a shorthand sets, in the order `parse.rs` emits them.
    pub(crate) fn longhands(self) -> &'static [PropertyId] {
        use PropertyId as P;
        match self {
            Shorthand::All => all_longhands(),
            Shorthand::Margin => &[P::MarginTop, P::MarginRight, P::MarginBottom, P::MarginLeft],
            Shorthand::Padding => &[
                P::PaddingTop,
                P::PaddingRight,
                P::PaddingBottom,
                P::PaddingLeft,
            ],
            Shorthand::Inset => &[P::Top, P::Right, P::Bottom, P::Left],
            Shorthand::Border => &[
                P::BorderTopWidth,
                P::BorderRightWidth,
                P::BorderBottomWidth,
                P::BorderLeftWidth,
                P::BorderTopStyle,
                P::BorderRightStyle,
                P::BorderBottomStyle,
                P::BorderLeftStyle,
                P::BorderTopColor,
                P::BorderRightColor,
                P::BorderBottomColor,
                P::BorderLeftColor,
            ],
            Shorthand::BorderTop => &[P::BorderTopWidth, P::BorderTopStyle, P::BorderTopColor],
            Shorthand::BorderRight => &[
                P::BorderRightWidth,
                P::BorderRightStyle,
                P::BorderRightColor,
            ],
            Shorthand::BorderBottom => &[
                P::BorderBottomWidth,
                P::BorderBottomStyle,
                P::BorderBottomColor,
            ],
            Shorthand::BorderLeft => &[P::BorderLeftWidth, P::BorderLeftStyle, P::BorderLeftColor],
            Shorthand::BorderWidth => &[
                P::BorderTopWidth,
                P::BorderRightWidth,
                P::BorderBottomWidth,
                P::BorderLeftWidth,
            ],
            Shorthand::BorderStyle => &[
                P::BorderTopStyle,
                P::BorderRightStyle,
                P::BorderBottomStyle,
                P::BorderLeftStyle,
            ],
            Shorthand::BorderColor => &[
                P::BorderTopColor,
                P::BorderRightColor,
                P::BorderBottomColor,
                P::BorderLeftColor,
            ],
            Shorthand::BorderRadius => &[
                P::BorderTopLeftRadius,
                P::BorderTopRightRadius,
                P::BorderBottomRightRadius,
                P::BorderBottomLeftRadius,
            ],
            Shorthand::Outline => &[P::OutlineWidth, P::OutlineStyle, P::OutlineColor],
            Shorthand::Font => &[
                P::FontStyle,
                P::FontVariantCaps,
                P::FontWeight,
                P::FontStretch,
                P::FontSize,
                P::LineHeight,
                P::FontFamily,
            ],
            Shorthand::ListStyle => &[P::ListStyleType, P::ListStylePosition, P::ListStyleImage],
            Shorthand::Background => &[
                P::BackgroundColor,
                P::BackgroundImage,
                P::BackgroundRepeat,
                P::BackgroundAttachment,
                P::BackgroundPosition,
                P::BackgroundSize,
                P::BackgroundOrigin,
                P::BackgroundClip,
            ],
            Shorthand::TextDecoration => &[
                P::TextDecorationLine,
                P::TextDecorationStyle,
                P::TextDecorationColor,
            ],
            Shorthand::Overflow => &[P::OverflowX, P::OverflowY],
            Shorthand::Flex => &[P::FlexGrow, P::FlexShrink, P::FlexBasis],
            Shorthand::FlexFlow => &[P::FlexDirection, P::FlexWrap],
            Shorthand::Gap => &[P::RowGap, P::ColumnGap],
            Shorthand::PlaceContent => &[P::AlignContent, P::JustifyContent],
            Shorthand::PlaceItems => &[P::AlignItems, P::JustifyItems],
            Shorthand::PlaceSelf => &[P::AlignSelf, P::JustifySelf],
            Shorthand::MarginBlock => &[P::MarginBlockStart, P::MarginBlockEnd],
            Shorthand::MarginInline => &[P::MarginInlineStart, P::MarginInlineEnd],
            Shorthand::PaddingBlock => &[P::PaddingBlockStart, P::PaddingBlockEnd],
            Shorthand::PaddingInline => &[P::PaddingInlineStart, P::PaddingInlineEnd],
            Shorthand::InsetBlock => &[P::InsetBlockStart, P::InsetBlockEnd],
            Shorthand::InsetInline => &[P::InsetInlineStart, P::InsetInlineEnd],
            Shorthand::BorderBlock => &[
                P::BorderBlockStartWidth,
                P::BorderBlockEndWidth,
                P::BorderBlockStartStyle,
                P::BorderBlockEndStyle,
                P::BorderBlockStartColor,
                P::BorderBlockEndColor,
            ],
            Shorthand::BorderBlockStart => &[
                P::BorderBlockStartWidth,
                P::BorderBlockStartStyle,
                P::BorderBlockStartColor,
            ],
            Shorthand::BorderBlockEnd => &[
                P::BorderBlockEndWidth,
                P::BorderBlockEndStyle,
                P::BorderBlockEndColor,
            ],
            Shorthand::BorderInline => &[
                P::BorderInlineStartWidth,
                P::BorderInlineEndWidth,
                P::BorderInlineStartStyle,
                P::BorderInlineEndStyle,
                P::BorderInlineStartColor,
                P::BorderInlineEndColor,
            ],
            Shorthand::BorderInlineStart => &[
                P::BorderInlineStartWidth,
                P::BorderInlineStartStyle,
                P::BorderInlineStartColor,
            ],
            Shorthand::BorderInlineEnd => &[
                P::BorderInlineEndWidth,
                P::BorderInlineEndStyle,
                P::BorderInlineEndColor,
            ],
            Shorthand::BorderBlockWidth => &[P::BorderBlockStartWidth, P::BorderBlockEndWidth],
            Shorthand::BorderBlockStyle => &[P::BorderBlockStartStyle, P::BorderBlockEndStyle],
            Shorthand::BorderBlockColor => &[P::BorderBlockStartColor, P::BorderBlockEndColor],
            Shorthand::BorderInlineWidth => &[P::BorderInlineStartWidth, P::BorderInlineEndWidth],
            Shorthand::BorderInlineStyle => &[P::BorderInlineStartStyle, P::BorderInlineEndStyle],
            Shorthand::BorderInlineColor => &[P::BorderInlineStartColor, P::BorderInlineEndColor],
            Shorthand::GridTemplate => &[
                P::GridTemplateRows,
                P::GridTemplateColumns,
                P::GridTemplateAreas,
            ],
            Shorthand::Grid => &[
                P::GridTemplateRows,
                P::GridTemplateColumns,
                P::GridTemplateAreas,
                P::GridAutoRows,
                P::GridAutoColumns,
                P::GridAutoFlow,
            ],
            Shorthand::GridColumn => &[P::GridColumnStart, P::GridColumnEnd],
            Shorthand::GridRow => &[P::GridRowStart, P::GridRowEnd],
            Shorthand::GridArea => &[
                P::GridRowStart,
                P::GridColumnStart,
                P::GridRowEnd,
                P::GridColumnEnd,
            ],
            Shorthand::Transition => &[
                P::TransitionProperty,
                P::TransitionDuration,
                P::TransitionTimingFunction,
                P::TransitionDelay,
                P::TransitionBehavior,
            ],
            Shorthand::Animation => &[
                P::AnimationName,
                P::AnimationDuration,
                P::AnimationTimingFunction,
                P::AnimationDelay,
                P::AnimationIterationCount,
                P::AnimationDirection,
                P::AnimationFillMode,
                P::AnimationPlayState,
            ],
        }
    }
}

/// What `all` resets: every stored longhand except `direction` and
/// `unicode-bidi` (CSS Cascade 4, section 3.2).
fn all_longhands() -> &'static [PropertyId] {
    static LIST: OnceLock<Vec<PropertyId>> = OnceLock::new();
    LIST.get_or_init(|| {
        PropertyId::ALL
            .iter()
            .copied()
            .filter(|id| {
                id.physical().is_none()
                    && !matches!(id, PropertyId::Direction | PropertyId::UnicodeBidi)
            })
            .collect()
    })
}

/// What a property name refers to.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum PropertyName {
    Longhand(PropertyId),
    Shorthand(Shorthand),
}

/// Looks up a property by name. `name` must already be ASCII lowercase.
pub(crate) fn lookup(name: &str) -> Option<PropertyName> {
    static TABLE: OnceLock<HashMap<&'static str, PropertyName>> = OnceLock::new();
    TABLE.get_or_init(build_table).get(name).copied()
}

/// Every property name [`lookup`] knows, sorted: longhands, shorthands
/// and the other spellings of both.
pub(crate) fn names() -> Vec<&'static str> {
    let mut names: Vec<&'static str> = build_table().into_keys().collect();
    names.sort_unstable();
    names
}

fn build_table() -> HashMap<&'static str, PropertyName> {
    use PropertyId as P;
    use PropertyName::{Longhand as L, Shorthand as S};
    let mut table = HashMap::new();
    for &id in PropertyId::ALL {
        table.insert(id.name(), L(id));
    }
    let shorthands: &[(&str, Shorthand)] = &[
        ("all", Shorthand::All),
        ("margin", Shorthand::Margin),
        ("padding", Shorthand::Padding),
        ("inset", Shorthand::Inset),
        ("border", Shorthand::Border),
        ("border-top", Shorthand::BorderTop),
        ("border-right", Shorthand::BorderRight),
        ("border-bottom", Shorthand::BorderBottom),
        ("border-left", Shorthand::BorderLeft),
        ("border-width", Shorthand::BorderWidth),
        ("border-style", Shorthand::BorderStyle),
        ("border-color", Shorthand::BorderColor),
        ("border-radius", Shorthand::BorderRadius),
        ("outline", Shorthand::Outline),
        ("font", Shorthand::Font),
        ("list-style", Shorthand::ListStyle),
        ("background", Shorthand::Background),
        ("text-decoration", Shorthand::TextDecoration),
        ("overflow", Shorthand::Overflow),
        ("flex", Shorthand::Flex),
        ("flex-flow", Shorthand::FlexFlow),
        ("gap", Shorthand::Gap),
        ("grid-gap", Shorthand::Gap),
        ("place-content", Shorthand::PlaceContent),
        ("place-items", Shorthand::PlaceItems),
        ("place-self", Shorthand::PlaceSelf),
        ("grid-template", Shorthand::GridTemplate),
        ("grid", Shorthand::Grid),
        ("grid-column", Shorthand::GridColumn),
        ("grid-row", Shorthand::GridRow),
        ("grid-area", Shorthand::GridArea),
        ("margin-block", Shorthand::MarginBlock),
        ("margin-inline", Shorthand::MarginInline),
        ("padding-block", Shorthand::PaddingBlock),
        ("padding-inline", Shorthand::PaddingInline),
        ("inset-block", Shorthand::InsetBlock),
        ("inset-inline", Shorthand::InsetInline),
        ("border-block", Shorthand::BorderBlock),
        ("border-inline", Shorthand::BorderInline),
        ("border-block-start", Shorthand::BorderBlockStart),
        ("border-block-end", Shorthand::BorderBlockEnd),
        ("border-inline-start", Shorthand::BorderInlineStart),
        ("border-inline-end", Shorthand::BorderInlineEnd),
        ("border-block-width", Shorthand::BorderBlockWidth),
        ("border-block-style", Shorthand::BorderBlockStyle),
        ("border-block-color", Shorthand::BorderBlockColor),
        ("border-inline-width", Shorthand::BorderInlineWidth),
        ("border-inline-style", Shorthand::BorderInlineStyle),
        ("border-inline-color", Shorthand::BorderInlineColor),
        // Prefixed spellings browsers still accept.
        ("-webkit-border-radius", Shorthand::BorderRadius),
        ("-moz-border-radius", Shorthand::BorderRadius),
        ("-webkit-flex", Shorthand::Flex),
        ("-webkit-flex-flow", Shorthand::FlexFlow),
        ("-webkit-text-decoration", Shorthand::TextDecoration),
        ("transition", Shorthand::Transition),
        ("-webkit-transition", Shorthand::Transition),
        ("animation", Shorthand::Animation),
        ("-webkit-animation", Shorthand::Animation),
    ];
    for &(name, shorthand) in shorthands {
        table.insert(name, S(shorthand));
    }
    // Other names for longhands: legacy names and prefixes.
    let aliases: &[(&str, PropertyId)] = &[
        ("font-variant", P::FontVariantCaps),
        ("font-width", P::FontStretch),
        ("word-wrap", P::OverflowWrap),
        ("grid-row-gap", P::RowGap),
        ("grid-column-gap", P::ColumnGap),
        ("-webkit-writing-mode", P::WritingMode),
        ("-webkit-text-orientation", P::TextOrientation),
        ("-webkit-text-combine-upright", P::TextCombineUpright),
        ("-webkit-box-sizing", P::BoxSizing),
        ("-moz-box-sizing", P::BoxSizing),
        ("-webkit-user-select", P::UserSelect),
        ("-moz-user-select", P::UserSelect),
        ("-ms-user-select", P::UserSelect),
        ("-webkit-opacity", P::Opacity),
        ("-webkit-flex-direction", P::FlexDirection),
        ("-webkit-flex-wrap", P::FlexWrap),
        ("-webkit-flex-grow", P::FlexGrow),
        ("-webkit-flex-shrink", P::FlexShrink),
        ("-webkit-flex-basis", P::FlexBasis),
        ("-webkit-justify-content", P::JustifyContent),
        ("-webkit-align-items", P::AlignItems),
        ("-webkit-align-self", P::AlignSelf),
        ("-webkit-align-content", P::AlignContent),
        ("-webkit-order", P::Order),
        ("-webkit-border-top-left-radius", P::BorderTopLeftRadius),
        ("-webkit-border-top-right-radius", P::BorderTopRightRadius),
        (
            "-webkit-border-bottom-right-radius",
            P::BorderBottomRightRadius,
        ),
        (
            "-webkit-border-bottom-left-radius",
            P::BorderBottomLeftRadius,
        ),
        ("-moz-tab-size", P::TabSize),
        ("-webkit-background-size", P::BackgroundSize),
        ("-webkit-background-origin", P::BackgroundOrigin),
        ("-webkit-background-clip", P::BackgroundClip),
        ("-webkit-box-shadow", P::BoxShadow),
        ("-moz-box-shadow", P::BoxShadow),
        ("-webkit-transform", P::Transform),
        ("-webkit-transform-origin", P::TransformOrigin),
        ("-webkit-filter", P::Filter),
        ("-webkit-clip-path", P::ClipPath),
        ("-webkit-transition-property", P::TransitionProperty),
        ("-webkit-transition-duration", P::TransitionDuration),
        ("-webkit-transition-timing-function", P::TransitionTimingFunction),
        ("-webkit-transition-delay", P::TransitionDelay),
        ("-webkit-animation-name", P::AnimationName),
        ("-webkit-animation-duration", P::AnimationDuration),
        ("-webkit-animation-timing-function", P::AnimationTimingFunction),
        ("-webkit-animation-delay", P::AnimationDelay),
        ("-webkit-animation-iteration-count", P::AnimationIterationCount),
        ("-webkit-animation-direction", P::AnimationDirection),
        ("-webkit-animation-fill-mode", P::AnimationFillMode),
        ("-webkit-animation-play-state", P::AnimationPlayState),
    ];
    for &(name, id) in aliases {
        table.insert(name, L(id));
    }
    table
}

/// The longhands whose value is one keyword from an enum: how to parse the
/// keyword and where to store it.
macro_rules! keyword_properties {
    ($( $id:ident : $ty:ident => $group:ident $(. $rest:ident)+ ; )*) => {
        /// For a keyword property, the index of `keyword` in its enum.
        /// `None` if the property is not a plain keyword property or the
        /// keyword is not one of its values.
        pub(crate) fn parse_keyword_property(id: PropertyId, keyword: &str) -> Option<u8> {
            match id {
                $( PropertyId::$id => $ty::from_css(keyword).map(|value| value as u8), )*
                _ => None,
            }
        }

        /// Stores a keyword value. Returns false if `id` is not a plain
        /// keyword property.
        pub(crate) fn apply_keyword_property(id: PropertyId, index: u8, style: &mut ComputedStyle) -> bool {
            match id {
                $(
                    PropertyId::$id => {
                        let value = $ty::from_index(index);
                        if style.$group$(.$rest)+ != value {
                            Arc::make_mut(&mut style.$group)$(.$rest)+ = value;
                        }
                        true
                    }
                )*
                _ => false,
            }
        }
    };
}

keyword_properties! {
    FontStyle: FontStyle => font.style;
    FontVariantCaps: FontVariantCaps => font.variant_caps;
    TextTransform: TextTransform => text.text_transform;
    WhiteSpace: WhiteSpace => text.white_space;
    WordBreak: WordBreak => text.word_break;
    OverflowWrap: OverflowWrap => text.overflow_wrap;
    Direction: Direction => text.direction;
    Visibility: Visibility => text.visibility;
    PointerEvents: PointerEvents => text.pointer_events;
    UserSelect: UserSelect => text.user_select;
    ListStyleType: ListStyleType => text.list_style_type;
    ListStylePosition: ListStylePosition => text.list_style_position;
    BorderCollapse: BorderCollapse => text.border_collapse;
    CaptionSide: CaptionSide => text.caption_side;
    EmptyCells: EmptyCells => text.empty_cells;
    WritingMode: WritingMode => text.writing_mode;
    TextOrientation: TextOrientation => text.text_orientation;
    TextCombineUpright: TextCombineUpright => text.text_combine_upright;
    Position: Position => layout.position;
    Float: Float => layout.float;
    Clear: Clear => layout.clear;
    OverflowX: Overflow => layout.overflow_x;
    OverflowY: Overflow => layout.overflow_y;
    TableLayout: TableLayout => layout.table_layout;
    UnicodeBidi: UnicodeBidi => layout.unicode_bidi;
    BoxSizing: BoxSizing => size.box_sizing;
    BorderTopStyle: BorderStyle => border.top.style;
    BorderRightStyle: BorderStyle => border.right.style;
    BorderBottomStyle: BorderStyle => border.bottom.style;
    BorderLeftStyle: BorderStyle => border.left.style;
    PageBreakBefore: PageBreak => paint.extra.page_break_before;
    PageBreakAfter: PageBreak => paint.extra.page_break_after;
    PageBreakInside: PageBreakInside => paint.extra.page_break_inside;
    ContainerType: ContainerType => paint.extra.container_type;
    BackgroundRepeat: BackgroundRepeat => paint.background_repeat;
    BackgroundAttachment: BackgroundAttachment => paint.background_attachment;
    BackgroundOrigin: BackgroundBox => paint.extra.background_origin;
    BackgroundClip: BackgroundBox => paint.extra.background_clip;
    TextDecorationStyle: TextDecorationStyle => paint.text_decoration_style;
    TextOverflow: TextOverflow => paint.text_overflow;
    OutlineStyle: OutlineStyle => paint.outline_style;
    ObjectFit: ObjectFit => paint.object_fit;
    ImageRendering: ImageRendering => text.extra.image_rendering;
    FlexDirection: FlexDirection => flex.direction;
    FlexWrap: FlexWrap => flex.wrap;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_dense_and_named() {
        const { assert!(PropertyId::COUNT <= u8::MAX as usize) };
        for (index, &id) in PropertyId::ALL.iter().enumerate() {
            assert_eq!(id as usize, index);
            assert_eq!(lookup(id.name()), Some(PropertyName::Longhand(id)));
        }
        for (index, &shorthand) in Shorthand::TABLE.iter().enumerate() {
            assert_eq!(shorthand as usize, index);
            assert!(!shorthand.longhands().is_empty());
        }
    }

    #[test]
    fn logical_sides_in_every_writing_mode() {
        use Logical::{BlockEnd, BlockStart, InlineEnd, InlineStart};
        // (mode, rtl) -> [block-start, block-end, inline-start, inline-end]
        let cases = [
            (WritingMode::HorizontalTb, false, [0, 2, 3, 1]),
            (WritingMode::HorizontalTb, true, [0, 2, 1, 3]),
            (WritingMode::VerticalRl, false, [1, 3, 0, 2]),
            (WritingMode::VerticalRl, true, [1, 3, 2, 0]),
            (WritingMode::VerticalLr, false, [3, 1, 0, 2]),
            (WritingMode::SidewaysRl, false, [1, 3, 0, 2]),
            (WritingMode::SidewaysLr, false, [3, 1, 2, 0]),
            (WritingMode::SidewaysLr, true, [3, 1, 0, 2]),
        ];
        for (mode, rtl, sides) in cases {
            let found = [BlockStart, BlockEnd, InlineStart, InlineEnd]
                .map(|side| physical_side(side, mode, rtl));
            assert_eq!(found, sides, "{mode:?} rtl={rtl}");
        }
        assert_eq!(
            PropertyId::MaxBlockSize.physical_in(WritingMode::VerticalRl, false),
            Some(PropertyId::MaxWidth)
        );
        assert_eq!(
            PropertyId::BorderEndStartRadius.physical_in(WritingMode::VerticalLr, false),
            Some(PropertyId::BorderTopRightRadius)
        );
        assert_eq!(PropertyId::InsetInlineEnd.syntax(), PropertyId::Right);
    }

    #[test]
    fn all_skips_direction() {
        let all = Shorthand::All.longhands();
        assert!(!all.contains(&PropertyId::Direction));
        assert!(!all.contains(&PropertyId::UnicodeBidi));
        assert!(all.contains(&PropertyId::Display));
        assert!(!all.contains(&PropertyId::MarginInlineStart));
    }
}

#[cfg(test)]
mod inheritance_tests {
    use super::{PropertyName, lookup};

    fn inherited(name: &str) -> bool {
        match lookup(name) {
            Some(PropertyName::Longhand(id)) => id.inherited(),
            other => panic!("{name}: {}", other.is_some()),
        }
    }

    /// CSS 2.1 appendix F and the later modules: which properties are
    /// inherited by default.
    #[test]
    fn inherited_flags() {
        for name in [
            "color",
            "font-size",
            "font-family",
            "line-height",
            "text-align",
            "white-space",
            "visibility",
            "cursor",
            "list-style-type",
            "border-collapse",
            "direction",
        ] {
            assert!(inherited(name), "{name}");
        }
        for name in [
            "display",
            "margin-top",
            "width",
            "background-color",
            "border-top-width",
            "text-decoration-line",
            "vertical-align",
            "opacity",
            "overflow-x",
            "flex-grow",
            "margin-inline-start",
        ] {
            assert!(!inherited(name), "{name}");
        }
    }
}
