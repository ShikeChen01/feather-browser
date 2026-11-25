//! The table of supported properties: their names, whether they inherit,
//! where their computed value lives, and how shorthands expand.

use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

use crate::calc::SpecLen;
use crate::computed::ComputedStyle;
use crate::values::*;

fn dup<T: Clone>(value: &T) -> T {
    value.clone()
}

#[cfg(test)]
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
        logical { $( $lid:ident $lname:literal $ltr:ident $rtl:ident ; )* }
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
            #[cfg(test)]
            pub(crate) fn inherited(self) -> bool {
                match self {
                    $( PropertyId::$id => flag!($inh), )*
                    $( PropertyId::$lid => false, )*
                }
            }

            /// For a direction-dependent logical property: the physical
            /// property it stands for in left-to-right and in right-to-left
            /// text.
            pub(crate) fn physical(self) -> Option<(PropertyId, PropertyId)> {
                match self {
                    $( PropertyId::$lid => Some((PropertyId::$ltr, PropertyId::$rtl)), )*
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
        Quotes "quotes" inherited text.extra.quotes;
        Orphans "orphans" inherited text.extra.orphans;
        Widows "widows" inherited text.extra.widows;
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
        Clip "clip" reset paint.extra.clip;
        PageBreakBefore "page-break-before" reset paint.extra.page_break_before;
        PageBreakAfter "page-break-after" reset paint.extra.page_break_after;
        PageBreakInside "page-break-inside" reset paint.extra.page_break_inside;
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
        CounterReset "counter-reset" reset paint.extra.counter_reset;
        CounterIncrement "counter-increment" reset paint.extra.counter_increment;
        CounterSet "counter-set" reset paint.extra.counter_set;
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
    }
    logical {
        MarginInlineStart "margin-inline-start" MarginLeft MarginRight;
        MarginInlineEnd "margin-inline-end" MarginRight MarginLeft;
        PaddingInlineStart "padding-inline-start" PaddingLeft PaddingRight;
        PaddingInlineEnd "padding-inline-end" PaddingRight PaddingLeft;
        InsetInlineStart "inset-inline-start" Left Right;
        InsetInlineEnd "inset-inline-end" Right Left;
        BorderInlineStartWidth "border-inline-start-width" BorderLeftWidth BorderRightWidth;
        BorderInlineStartStyle "border-inline-start-style" BorderLeftStyle BorderRightStyle;
        BorderInlineStartColor "border-inline-start-color" BorderLeftColor BorderRightColor;
        BorderInlineEndWidth "border-inline-end-width" BorderRightWidth BorderLeftWidth;
        BorderInlineEndStyle "border-inline-end-style" BorderRightStyle BorderLeftStyle;
        BorderInlineEndColor "border-inline-end-color" BorderRightColor BorderLeftColor;
    }
}

impl PropertyId {
    pub(crate) fn from_index(index: usize) -> Option<PropertyId> {
        Self::ALL.get(index).copied()
    }

    /// The property whose value syntax this one shares: itself, or for a
    /// logical property its physical counterpart.
    pub(crate) fn syntax(self) -> PropertyId {
        self.physical().map_or(self, |(ltr, _)| ltr)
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
    /// `background-position` (horizontal, vertical).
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
    BorderBlockWidth,
    BorderBlockStyle,
    BorderBlockColor,
    BorderInlineWidth,
    BorderInlineStyle,
    BorderInlineColor,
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
        Shorthand::BorderBlockWidth,
        Shorthand::BorderBlockStyle,
        Shorthand::BorderBlockColor,
        Shorthand::BorderInlineWidth,
        Shorthand::BorderInlineStyle,
        Shorthand::BorderInlineColor,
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
            Shorthand::MarginBlock => &[P::MarginTop, P::MarginBottom],
            Shorthand::MarginInline => &[P::MarginInlineStart, P::MarginInlineEnd],
            Shorthand::PaddingBlock => &[P::PaddingTop, P::PaddingBottom],
            Shorthand::PaddingInline => &[P::PaddingInlineStart, P::PaddingInlineEnd],
            Shorthand::InsetBlock => &[P::Top, P::Bottom],
            Shorthand::InsetInline => &[P::InsetInlineStart, P::InsetInlineEnd],
            Shorthand::BorderBlock => &[
                P::BorderTopWidth,
                P::BorderBottomWidth,
                P::BorderTopStyle,
                P::BorderBottomStyle,
                P::BorderTopColor,
                P::BorderBottomColor,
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
            Shorthand::BorderBlockWidth => &[P::BorderTopWidth, P::BorderBottomWidth],
            Shorthand::BorderBlockStyle => &[P::BorderTopStyle, P::BorderBottomStyle],
            Shorthand::BorderBlockColor => &[P::BorderTopColor, P::BorderBottomColor],
            Shorthand::BorderInlineWidth => &[P::BorderInlineStartWidth, P::BorderInlineEndWidth],
            Shorthand::BorderInlineStyle => &[P::BorderInlineStartStyle, P::BorderInlineEndStyle],
            Shorthand::BorderInlineColor => &[P::BorderInlineStartColor, P::BorderInlineEndColor],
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
        ("margin-block", Shorthand::MarginBlock),
        ("margin-inline", Shorthand::MarginInline),
        ("padding-block", Shorthand::PaddingBlock),
        ("padding-inline", Shorthand::PaddingInline),
        ("inset-block", Shorthand::InsetBlock),
        ("inset-inline", Shorthand::InsetInline),
        ("border-block", Shorthand::BorderBlock),
        ("border-inline", Shorthand::BorderInline),
        // The block axis is vertical (only horizontal writing is
        // supported), so these two are the physical shorthands.
        ("border-block-start", Shorthand::BorderTop),
        ("border-block-end", Shorthand::BorderBottom),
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
    ];
    for &(name, shorthand) in shorthands {
        table.insert(name, S(shorthand));
    }
    // Other names for longhands: the block-axis logical properties (the
    // block axis is always vertical here), legacy names and prefixes.
    let aliases: &[(&str, PropertyId)] = &[
        ("font-variant", P::FontVariantCaps),
        ("font-width", P::FontStretch),
        ("word-wrap", P::OverflowWrap),
        ("grid-row-gap", P::RowGap),
        ("grid-column-gap", P::ColumnGap),
        ("margin-block-start", P::MarginTop),
        ("margin-block-end", P::MarginBottom),
        ("padding-block-start", P::PaddingTop),
        ("padding-block-end", P::PaddingBottom),
        ("inset-block-start", P::Top),
        ("inset-block-end", P::Bottom),
        ("border-block-start-width", P::BorderTopWidth),
        ("border-block-start-style", P::BorderTopStyle),
        ("border-block-start-color", P::BorderTopColor),
        ("border-block-end-width", P::BorderBottomWidth),
        ("border-block-end-style", P::BorderBottomStyle),
        ("border-block-end-color", P::BorderBottomColor),
        ("inline-size", P::Width),
        ("block-size", P::Height),
        ("min-inline-size", P::MinWidth),
        ("min-block-size", P::MinHeight),
        ("max-inline-size", P::MaxWidth),
        ("max-block-size", P::MaxHeight),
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
    BackgroundRepeat: BackgroundRepeat => paint.background_repeat;
    BackgroundAttachment: BackgroundAttachment => paint.background_attachment;
    TextDecorationStyle: TextDecorationStyle => paint.text_decoration_style;
    TextOverflow: TextOverflow => paint.text_overflow;
    OutlineStyle: OutlineStyle => paint.outline_style;
    ObjectFit: ObjectFit => paint.object_fit;
    FlexDirection: FlexDirection => flex.direction;
    FlexWrap: FlexWrap => flex.wrap;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_dense_and_named() {
        const { assert!(PropertyId::COUNT < 128) };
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
