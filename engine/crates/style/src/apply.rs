//! From a declared value ([`Spec`]) to the computed value stored in a
//! [`ComputedStyle`], and the adjustments made once every property of an
//! element is known.

use std::sync::Arc;

use feather_dom::{Document, NodeId};

use crate::calc::{LengthContext, SpecLen, Unit, non_negative};
use crate::computed::{BORDER_MEDIUM, ComputedStyle, CornerRadius, DEFAULT_FONT_SIZE, Font};
use crate::parse::{FLEX_BASIS_CONTENT, TEXT_ALIGN_MATCH_PARENT};
use crate::properties::{ContentSpec, PropertyId, Spec, SpecColor, apply_keyword_property};
use crate::values::*;

/// What computing a value needs to know besides the value.
pub(crate) struct Context<'a> {
    /// The parent's style; the initial style for the root element.
    pub parent: &'a ComputedStyle,
    /// What relative lengths refer to. While `font-size` is applied its
    /// font size is the parent's; afterwards the element's own.
    pub lengths: LengthContext,
    pub doc: &'a Document,
    /// The element `attr()` reads from.
    pub node: NodeId,
    /// What `font-size: medium` is when `font-family` is `monospace`
    /// alone; [`DEFAULT_FONT_SIZE`] turns the distinction off.
    pub monospace_font_size: f32,
}

impl Context<'_> {
    /// The size of `font-size: medium` in the given font.
    pub(crate) fn medium(&self, font: &Font) -> f32 {
        if font.is_monospace() {
            self.monospace_font_size
        } else {
            DEFAULT_FONT_SIZE
        }
    }

    /// True if `medium` is another size in a monospace font. Only then is
    /// `Font::size_keyword` kept up to date; otherwise it stays at its
    /// initial value and takes no part in telling fonts apart.
    pub(crate) fn monospace_differs(&self) -> bool {
        self.monospace_font_size != DEFAULT_FONT_SIZE
    }

    /// The rule browsers have for `font-family` changing to or from
    /// `monospace`: a font size that still is a multiple of `medium` is
    /// that multiple of the new font's `medium`. Call when `font-family`
    /// and `font-size` have both been applied.
    pub(crate) fn fit_font_size_to_family(&self, style: &mut ComputedStyle) {
        if !self.monospace_differs() || style.font.is_monospace() == self.parent.font.is_monospace()
        {
            return;
        }
        if let Some(factor) = style.font.size_keyword() {
            let size = clean(self.medium(&style.font) * factor * style.font.zoom);
            if style.font.size != size {
                Arc::make_mut(&mut style.font).size = size;
            }
        }
    }
}

/// Writes `value` only if it differs, so that a group stays shared when a
/// declaration repeats what is already there.
macro_rules! set {
    ($style:ident . $group:ident . $($field:ident).+ = $value:expr) => {{
        let value = $value;
        if $style.$group.$($field).+ != value {
            Arc::make_mut(&mut $style.$group).$($field).+ = value;
        }
    }};
}

/// CSS Fonts 4, section 3.5.1: the absolute sizes relative to `medium`.
const FONT_SIZE_FACTORS: [f32; 8] = [
    3.0 / 5.0,
    3.0 / 4.0,
    8.0 / 9.0,
    1.0,
    6.0 / 5.0,
    3.0 / 2.0,
    2.0,
    3.0,
];

/// The step `larger` and `smaller` take.
const FONT_SIZE_STEP: f32 = 1.2;

/// CSS Fonts 4, section 2.2.1.
fn bolder(weight: u16) -> u16 {
    match weight {
        0..350 => 400,
        350..550 => 700,
        550..900 => 900,
        other => other,
    }
}

fn lighter(weight: u16) -> u16 {
    match weight {
        0..100 => weight,
        100..550 => 100,
        550..750 => 400,
        _ => 700,
    }
}

fn length_or_auto(spec: &Spec, cx: &Context) -> Option<LengthPercentageAuto> {
    match spec {
        Spec::Auto => Some(LengthPercentageAuto::Auto),
        Spec::Len(length) => Some(length.compute(&cx.lengths).into()),
        _ => None,
    }
}

fn size_keyword(index: u8) -> Size {
    match index {
        0 => Size::MinContent,
        1 => Size::MaxContent,
        _ => Size::FitContent,
    }
}

fn size(spec: &Spec, cx: &Context) -> Option<Size> {
    match spec {
        Spec::Auto => Some(Size::Auto),
        Spec::Len(length) => Some(non_negative(length.compute(&cx.lengths)).into()),
        Spec::Kw(index) => Some(size_keyword(*index)),
        _ => None,
    }
}

fn max_size(spec: &Spec, cx: &Context) -> Option<MaxSize> {
    match spec {
        Spec::None => Some(MaxSize::None),
        Spec::Len(length) => Some(match non_negative(length.compute(&cx.lengths)) {
            LengthPercentage::Px(px) => MaxSize::Px(px),
            LengthPercentage::Percent(percent) => MaxSize::Percent(percent),
            LengthPercentage::Calc(node) => MaxSize::Calc(node),
        }),
        Spec::Kw(index) => Some(match index {
            0 => MaxSize::MinContent,
            1 => MaxSize::MaxContent,
            _ => MaxSize::FitContent,
        }),
        _ => None,
    }
}

fn color(spec: &Spec) -> Option<Color> {
    match spec {
        Spec::Color(SpecColor::Rgba(rgba)) => Some(Color::Rgba(*rgba)),
        Spec::Color(SpecColor::CurrentColor) => Some(Color::CurrentColor),
        _ => None,
    }
}

/// A length that must come out in pixels (no percentage), not negative.
fn pixels(spec: &Spec, cx: &Context) -> Option<f32> {
    match spec {
        Spec::Len(length) => Some(length.compute_px(&cx.lengths, 0.0).max(0.0)),
        _ => None,
    }
}

fn radius(spec: &Spec, cx: &Context) -> Option<CornerRadius> {
    match spec {
        Spec::Pair(pair) => Some(CornerRadius {
            horizontal: non_negative(pair.0.compute(&cx.lengths)),
            vertical: non_negative(pair.1.compute(&cx.lengths)),
        }),
        _ => None,
    }
}

fn gap(spec: &Spec, cx: &Context) -> Option<Gap> {
    match spec {
        Spec::Normal => Some(Gap::Normal),
        Spec::Len(length) => Some(Gap::Length(non_negative(length.compute(&cx.lengths)))),
        _ => None,
    }
}

fn content(spec: &Spec, cx: &Context) -> Option<Content> {
    match spec {
        Spec::Normal => Some(Content::Normal),
        Spec::None => Some(Content::None),
        Spec::Content(items) => {
            let items: Vec<ContentItem> = items
                .iter()
                .map(|item| match item {
                    ContentSpec::Item(item) => item.clone(),
                    ContentSpec::Attr(name) => {
                        // Attribute names of HTML elements are lowercase.
                        let value = if crate::selector::is_html(cx.doc, cx.node) {
                            cx.doc.lookup_atom(&name.to_ascii_lowercase())
                        } else {
                            cx.doc.lookup_atom(name)
                        }
                        .and_then(|atom| cx.doc.attribute(cx.node, atom))
                        .unwrap_or("");
                        ContentItem::Text(Arc::from(value))
                    }
                })
                .collect();
            Some(Content::Items(Arc::from(items)))
        }
        _ => None,
    }
}

/// Stores the computed value of `spec` for property `id`. Returns false
/// if `spec` is not a value of that property (which would be a bug in
/// `parse.rs`; nothing is stored then). CSS-wide keywords and `var()` are
/// the cascade's business and never get here.
pub(crate) fn apply(id: PropertyId, spec: &Spec, style: &mut ComputedStyle, cx: &Context) -> bool {
    use PropertyId as P;
    if let Spec::Motion(value) = spec {
        let mut motion = (*style.paint.motion).clone();
        if !crate::motion::apply(id, value, &mut motion) {
            return false;
        }
        if motion != *style.paint.motion {
            *Arc::make_mut(&mut style.paint).motion = motion;
        }
        return true;
    }
    match id {
        P::FontFamily => {
            let Spec::Families(list) = spec else {
                return false;
            };
            if style.font.family != *list {
                Arc::make_mut(&mut style.font).family = list.clone();
            }
        }
        P::FontSize => {
            // `em` and percentages refer to the parent's font size. The
            // second value is the size as a multiple of `medium`, where
            // it still is one (`Font::size_keyword`). `font-family` has
            // been applied already: `medium` depends on it.
            // The parent's size in this element's zoom.
            let zoom = cx.lengths.zoom;
            let parent = cx.lengths.font_size * zoom;
            let inherited = cx.parent.font.size_keyword();
            let (size, keyword) = match spec {
                Spec::Kw(index @ 0..=7) => {
                    let factor = FONT_SIZE_FACTORS[*index as usize];
                    (cx.medium(&style.font) * factor * zoom, Some(factor))
                }
                Spec::Kw(8) => (
                    parent / FONT_SIZE_STEP,
                    inherited.map(|factor| factor / FONT_SIZE_STEP),
                ),
                Spec::Kw(9) => (
                    parent * FONT_SIZE_STEP,
                    inherited.map(|factor| factor * FONT_SIZE_STEP),
                ),
                Spec::Len(length) => (
                    length.compute_px(&cx.lengths, parent),
                    match length {
                        SpecLen::Relative(ems, Unit::Em) => inherited.map(|factor| factor * ems),
                        SpecLen::Percent(percent) => {
                            inherited.map(|factor| factor * percent / 100.0)
                        }
                        _ => None,
                    },
                ),
                _ => return false,
            };
            set!(style.font.size = clean(size.max(0.0)));
            if cx.monospace_differs() {
                let keyword = Font::keyword_factor_of(keyword.map(|factor| clean(factor.max(0.0))));
                set!(style.font.keyword_factor = keyword);
            }
        }
        P::FontWeight => {
            let weight = match spec {
                Spec::Num(weight) => weight.round().clamp(1.0, 1000.0) as u16,
                Spec::Kw(0) => bolder(cx.parent.font.weight),
                Spec::Kw(1) => lighter(cx.parent.font.weight),
                _ => return false,
            };
            set!(style.font.weight = weight);
        }
        P::FontStretch => {
            let Spec::Num(percent) = spec else {
                return false;
            };
            set!(style.font.stretch = clean(*percent));
        }
        P::LineHeight => {
            let value = match spec {
                Spec::Normal => LineHeight::Normal,
                Spec::Num(number) => LineHeight::Number(clean(*number)),
                // A percentage refers to the element's own font size.
                Spec::Len(length) => {
                    LineHeight::Px(length.compute_px(&cx.lengths, style.font.size).max(0.0))
                }
                _ => return false,
            };
            set!(style.font.line_height = value);
        }
        P::Color => {
            let value = match spec {
                Spec::Color(SpecColor::Rgba(rgba)) => *rgba,
                // `color: currentcolor` is `color: inherit`.
                Spec::Color(SpecColor::CurrentColor) => cx.parent.text.color,
                _ => return false,
            };
            set!(style.text.color = value);
        }
        P::TextAlign => {
            let Spec::Kw(index) = spec else {
                return false;
            };
            let value = if *index == TEXT_ALIGN_MATCH_PARENT {
                // CSS Text 3, section 6.1: the parent's value, with `start`
                // and `end` turned into a side by the parent's direction.
                match (cx.parent.text.text_align, cx.parent.text.direction) {
                    (TextAlign::Start, Direction::Ltr) | (TextAlign::End, Direction::Rtl) => {
                        TextAlign::Left
                    }
                    (TextAlign::Start, Direction::Rtl) | (TextAlign::End, Direction::Ltr) => {
                        TextAlign::Right
                    }
                    (other, _) => other,
                }
            } else {
                TextAlign::from_index(*index)
            };
            set!(style.text.text_align = value);
        }
        P::TextIndent => {
            let Spec::Len(length) = spec else {
                return false;
            };
            set!(style.text.text_indent = length.compute(&cx.lengths));
        }
        P::LetterSpacing | P::WordSpacing => {
            let value = match spec {
                Spec::Normal => 0.0,
                Spec::Len(length) => length.compute_px(&cx.lengths, 0.0),
                _ => return false,
            };
            if id == P::LetterSpacing {
                set!(style.text.letter_spacing = value);
            } else {
                set!(style.text.word_spacing = value);
            }
        }
        P::TabSize => {
            let Spec::Num(number) = spec else {
                return false;
            };
            set!(style.text.tab_size = clean(*number));
        }
        P::Cursor => {
            let Spec::Kw(index) = spec else {
                return false;
            };
            set!(style.text.cursor = Cursor::from_index(*index));
        }
        P::ListStyleImage => {
            let value = match spec {
                Spec::None => ListStyleImage::None,
                Spec::Url(address) => ListStyleImage::Url(address.clone()),
                _ => return false,
            };
            set!(style.text.list_style_image = value);
        }
        P::BorderSpacing => {
            let Spec::Pair(pair) = spec else {
                return false;
            };
            let value = (
                pair.0.compute_px(&cx.lengths, 0.0).max(0.0),
                pair.1.compute_px(&cx.lengths, 0.0).max(0.0),
            );
            set!(style.text.border_spacing = value);
        }
        P::Display => {
            let Spec::Kw(index) = spec else {
                return false;
            };
            set!(style.layout.display = Display::from_index(*index));
        }
        P::Top | P::Right | P::Bottom | P::Left => {
            let Some(value) = length_or_auto(spec, cx) else {
                return false;
            };
            match id {
                P::Top => set!(style.layout.top = value),
                P::Right => set!(style.layout.right = value),
                P::Bottom => set!(style.layout.bottom = value),
                _ => set!(style.layout.left = value),
            }
        }
        P::ZIndex => {
            let value = match spec {
                Spec::Auto => ZIndex::Auto,
                Spec::Int(index) => ZIndex::Index(*index),
                _ => return false,
            };
            set!(style.layout.z_index = value);
        }
        P::VerticalAlign => {
            let value = match spec {
                Spec::Kw(0) => VerticalAlign::Baseline,
                Spec::Kw(1) => VerticalAlign::Sub,
                Spec::Kw(2) => VerticalAlign::Super,
                Spec::Kw(3) => VerticalAlign::TextTop,
                Spec::Kw(4) => VerticalAlign::TextBottom,
                Spec::Kw(5) => VerticalAlign::Middle,
                Spec::Kw(6) => VerticalAlign::Top,
                Spec::Kw(7) => VerticalAlign::Bottom,
                Spec::Len(length) => VerticalAlign::Offset(length.compute(&cx.lengths)),
                _ => return false,
            };
            set!(style.layout.vertical_align = value);
        }
        P::Width | P::Height | P::MinWidth | P::MinHeight => {
            let Some(value) = size(spec, cx) else {
                return false;
            };
            match id {
                P::Width => set!(style.size.width = value),
                P::Height => set!(style.size.height = value),
                P::MinWidth => set!(style.size.min_width = value),
                _ => set!(style.size.min_height = value),
            }
        }
        P::MaxWidth | P::MaxHeight => {
            let Some(value) = max_size(spec, cx) else {
                return false;
            };
            if id == P::MaxWidth {
                set!(style.size.max_width = value);
            } else {
                set!(style.size.max_height = value);
            }
        }
        P::AspectRatio => {
            let Spec::Ratio(auto, ratio) = spec else {
                return false;
            };
            let value = AspectRatio {
                auto: *auto,
                ratio: ratio.map(clean),
            };
            set!(style.size.aspect_ratio = value);
        }
        P::MarginTop | P::MarginRight | P::MarginBottom | P::MarginLeft => {
            let Some(value) = length_or_auto(spec, cx) else {
                return false;
            };
            match id {
                P::MarginTop => set!(style.margin.top = value),
                P::MarginRight => set!(style.margin.right = value),
                P::MarginBottom => set!(style.margin.bottom = value),
                _ => set!(style.margin.left = value),
            }
        }
        P::PaddingTop | P::PaddingRight | P::PaddingBottom | P::PaddingLeft => {
            let Spec::Len(length) = spec else {
                return false;
            };
            let value = non_negative(length.compute(&cx.lengths));
            match id {
                P::PaddingTop => set!(style.padding.top = value),
                P::PaddingRight => set!(style.padding.right = value),
                P::PaddingBottom => set!(style.padding.bottom = value),
                _ => set!(style.padding.left = value),
            }
        }
        P::BorderTopWidth | P::BorderRightWidth | P::BorderBottomWidth | P::BorderLeftWidth => {
            let Some(value) = pixels(spec, cx) else {
                return false;
            };
            match id {
                P::BorderTopWidth => set!(style.border.top.width = value),
                P::BorderRightWidth => set!(style.border.right.width = value),
                P::BorderBottomWidth => set!(style.border.bottom.width = value),
                _ => set!(style.border.left.width = value),
            }
        }
        P::BorderTopColor | P::BorderRightColor | P::BorderBottomColor | P::BorderLeftColor => {
            let Some(value) = color(spec) else {
                return false;
            };
            match id {
                P::BorderTopColor => set!(style.border.top.color = value),
                P::BorderRightColor => set!(style.border.right.color = value),
                P::BorderBottomColor => set!(style.border.bottom.color = value),
                _ => set!(style.border.left.color = value),
            }
        }
        P::BorderTopLeftRadius
        | P::BorderTopRightRadius
        | P::BorderBottomRightRadius
        | P::BorderBottomLeftRadius => {
            let Some(value) = radius(spec, cx) else {
                return false;
            };
            match id {
                P::BorderTopLeftRadius => set!(style.border.top_left_radius = value),
                P::BorderTopRightRadius => set!(style.border.top_right_radius = value),
                P::BorderBottomRightRadius => set!(style.border.bottom_right_radius = value),
                _ => set!(style.border.bottom_left_radius = value),
            }
        }
        P::BackgroundColor => {
            let Some(value) = color(spec) else {
                return false;
            };
            set!(style.paint.background_color = value);
        }
        P::BackgroundImage => {
            let value = match spec {
                Spec::None => BackgroundImage::None,
                Spec::Url(address) => BackgroundImage::Url(address.clone()),
                Spec::Gradient(grad) => BackgroundImage::Gradient(Arc::new(grad.compute(&cx.lengths))),
                Spec::Kw(_) => BackgroundImage::Other,
                _ => return false,
            };
            set!(style.paint.background_image = value);
        }
        P::Opacity => {
            let Spec::Num(number) = spec else {
                return false;
            };
            set!(style.paint.opacity = clean(number.clamp(0.0, 1.0)));
        }
        P::Zoom => {
            let Spec::Num(number) = spec else {
                return false;
            };
            let value = if *number > 0.0 && number.is_finite() { clean(*number) } else { 1.0 };
            set!(style.layout.zoom = value);
        }
        P::TextDecorationLine => {
            let Spec::Kw(bits) = spec else {
                return false;
            };
            set!(style.paint.text_decoration_line = TextDecorationLine::from_bits(*bits));
        }
        P::TextDecorationColor => {
            let Some(value) = color(spec) else {
                return false;
            };
            set!(style.paint.text_decoration_color = value);
        }
        P::OutlineWidth => {
            let Some(value) = pixels(spec, cx) else {
                return false;
            };
            set!(style.paint.outline_width = value);
        }
        P::OutlineColor => {
            let Some(value) = color(spec) else {
                return false;
            };
            set!(style.paint.outline_color = value);
        }
        P::OutlineOffset => {
            let Spec::Len(length) = spec else {
                return false;
            };
            set!(style.paint.outline_offset = length.compute_px(&cx.lengths, 0.0));
        }
        P::Content => {
            let Some(value) = content(spec, cx) else {
                return false;
            };
            set!(style.paint.content = value);
        }
        P::BackgroundPosition => {
            let Spec::Pair(pair) = spec else {
                return false;
            };
            let value = BackgroundPosition {
                x: pair.0.compute(&cx.lengths),
                y: pair.1.compute(&cx.lengths),
            };
            set!(style.paint.extra.background_position = value);
        }
        P::BackgroundSize => {
            let Spec::BgSize(size) = spec else {
                return false;
            };
            let value = size.compute(&cx.lengths);
            set!(style.paint.extra.background_size = value);
        }
        P::BoxShadow => {
            let value = match spec {
                Spec::None => BoxShadowList::NONE,
                Spec::BoxShadows(shadows) => BoxShadowList::new(
                    shadows.iter().map(|s| s.compute(&cx.lengths)).collect(),
                ),
                _ => return false,
            };
            set!(style.paint.extra.box_shadow = value);
        }
        P::Transform => {
            let value = match spec {
                Spec::None => TransformList::NONE,
                Spec::Transforms(ops) => {
                    TransformList::new(ops.iter().map(|op| op.compute(&cx.lengths)).collect())
                }
                _ => return false,
            };
            set!(style.paint.extra.transform = value);
        }
        P::ObjectPosition => {
            let Spec::Pair(pair) = spec else {
                return false;
            };
            let value = BackgroundPosition {
                x: pair.0.compute(&cx.lengths),
                y: pair.1.compute(&cx.lengths),
            };
            set!(style.paint.extra.object_position = value);
        }
        P::TransformOrigin => {
            let Spec::Pair(pair) = spec else {
                return false;
            };
            let value = TransformOrigin {
                x: pair.0.compute(&cx.lengths),
                y: pair.1.compute(&cx.lengths),
            };
            set!(style.paint.extra.transform_origin = value);
        }
        P::Filter => {
            let value = match spec {
                Spec::None => FilterList::NONE,
                Spec::Filters(ops) => {
                    FilterList::new(ops.iter().map(|op| op.compute(&cx.lengths)).collect())
                }
                _ => return false,
            };
            set!(style.paint.extra.filter = value);
        }
        P::ClipPath => {
            let value = match spec {
                Spec::None => ClipPath::None,
                Spec::ClipPath(shape) => ClipPath::Shape(Box::new(shape.compute(&cx.lengths))),
                _ => return false,
            };
            set!(style.paint.extra.clip_path = value);
        }
        P::Clip => {
            let value = match spec {
                Spec::Auto => Clip::Auto,
                Spec::Rect(edges) => {
                    let [top, right, bottom, left] = &**edges;
                    let edge = |length: &Option<SpecLen>| {
                        length
                            .as_ref()
                            .map(|length| length.compute_px(&cx.lengths, 0.0))
                    };
                    Clip::Rect(Box::new(ClipRect {
                        top: edge(top),
                        right: edge(right),
                        bottom: edge(bottom),
                        left: edge(left),
                    }))
                }
                _ => return false,
            };
            set!(style.paint.extra.clip = value);
        }
        P::CounterReset | P::CounterIncrement | P::CounterSet => {
            let Spec::Counters(list) = spec else {
                return false;
            };
            match id {
                P::CounterReset => {
                    if style.paint.extra.counter_reset != *list {
                        Arc::make_mut(&mut style.paint).extra.counter_reset = list.clone();
                    }
                }
                P::CounterIncrement => {
                    if style.paint.extra.counter_increment != *list {
                        Arc::make_mut(&mut style.paint).extra.counter_increment = list.clone();
                    }
                }
                _ => {
                    if style.paint.extra.counter_set != *list {
                        Arc::make_mut(&mut style.paint).extra.counter_set = list.clone();
                    }
                }
            }
        }
        P::Quotes => {
            let Spec::Quotes(quotes) = spec else {
                return false;
            };
            if style.text.extra.quotes != *quotes {
                Arc::make_mut(&mut style.text).extra.quotes = quotes.clone();
            }
        }
        P::Contain => {
            let Spec::Int(bits) = spec else {
                return false;
            };
            let value = Containment((*bits).clamp(0, 31) as u8);
            set!(style.paint.extra.contain = value);
        }
        P::Orphans | P::Widows => {
            let Spec::Int(count) = spec else {
                return false;
            };
            let count = (*count).max(1);
            if id == P::Orphans {
                set!(style.text.extra.orphans = count);
            } else {
                set!(style.text.extra.widows = count);
            }
        }
        P::FlexGrow | P::FlexShrink => {
            let Spec::Num(number) = spec else {
                return false;
            };
            let value = clean(number.max(0.0));
            if id == P::FlexGrow {
                set!(style.flex.grow = value);
            } else {
                set!(style.flex.shrink = value);
            }
        }
        P::FlexBasis => {
            let value = match spec {
                Spec::Kw(FLEX_BASIS_CONTENT) => FlexBasis::Content,
                other => match size(other, cx) {
                    Some(size) => FlexBasis::Size(size),
                    None => return false,
                },
            };
            set!(style.flex.basis = value);
        }
        P::JustifyContent | P::JustifyItems | P::JustifySelf => {
            let Spec::Kw(index) = spec else {
                return false;
            };
            let value = JustifyContent::from_index(*index);
            match id {
                P::JustifyContent => set!(style.flex.justify_content = value),
                P::JustifyItems => set!(style.flex.justify_items = value),
                _ => set!(style.flex.justify_self = value),
            }
        }
        P::AlignItems | P::AlignSelf => {
            let Spec::Kw(index) = spec else {
                return false;
            };
            let value = AlignItems::from_index(*index);
            if id == P::AlignItems {
                set!(style.flex.align_items = value);
            } else {
                set!(style.flex.align_self = value);
            }
        }
        P::AlignContent => {
            let Spec::Kw(index) = spec else {
                return false;
            };
            set!(style.flex.align_content = AlignContent::from_index(*index));
        }
        P::RowGap | P::ColumnGap => {
            let Some(value) = gap(spec, cx) else {
                return false;
            };
            if id == P::RowGap {
                set!(style.flex.row_gap = value);
            } else {
                set!(style.flex.column_gap = value);
            }
        }
        P::Order => {
            let Spec::Int(order) = spec else {
                return false;
            };
            set!(style.flex.order = *order);
        }
        P::GridTemplateColumns | P::GridTemplateRows => {
            let value = match spec {
                Spec::None => GridTrackList::None,
                Spec::GridTracks(template) => {
                    GridTrackList::Tracks(Arc::new(template.compute(&cx.lengths)))
                }
                Spec::Subgrid(names) => GridTrackList::Subgrid(names.clone()),
                _ => return false,
            };
            if id == P::GridTemplateColumns {
                set!(style.flex.grid.template_columns = value);
            } else {
                set!(style.flex.grid.template_rows = value);
            }
        }
        P::GridTemplateAreas => {
            let value = match spec {
                Spec::None => GridTemplateAreas::None,
                Spec::GridAreas(areas) => GridTemplateAreas::Areas(areas.clone()),
                _ => return false,
            };
            set!(style.flex.grid.template_areas = value);
        }
        P::GridAutoColumns | P::GridAutoRows => {
            let value = match spec {
                Spec::GridAutoTracks(tracks) => {
                    let computed: Vec<TrackSize> =
                        tracks.iter().map(|t| t.compute(&cx.lengths)).collect();
                    GridAutoTracks::new(computed)
                }
                _ => return false,
            };
            if id == P::GridAutoColumns {
                set!(style.flex.grid.auto_columns = value);
            } else {
                set!(style.flex.grid.auto_rows = value);
            }
        }
        P::GridAutoFlow => {
            let Spec::Kw(index) = spec else {
                return false;
            };
            set!(style.flex.grid.auto_flow = GridAutoFlow::from_index(*index));
        }
        P::GridColumnStart | P::GridColumnEnd | P::GridRowStart | P::GridRowEnd => {
            let value = match spec {
                Spec::Auto => GridLine::Auto,
                Spec::GridLine(line) => (**line).clone(),
                _ => return false,
            };
            match id {
                P::GridColumnStart => set!(style.flex.grid.column_start = value),
                P::GridColumnEnd => set!(style.flex.grid.column_end = value),
                P::GridRowStart => set!(style.flex.grid.row_start = value),
                _ => set!(style.flex.grid.row_end = value),
            }
        }
        P::Float | P::Clear
            if matches!(spec, Spec::Kw(index) if *index >= crate::parse::LOGICAL_INLINE_START) =>
        {
            // `inline-start` and `inline-end` (CSS Logical 1, 2.1): the
            // physical side for the element's direction.
            let start = matches!(spec, Spec::Kw(index) if *index == crate::parse::LOGICAL_INLINE_START);
            let left = start != (style.text.direction == Direction::Rtl);
            if id == P::Float {
                set!(style.layout.float = if left { Float::Left } else { Float::Right });
            } else {
                set!(style.layout.clear = if left { Clear::Left } else { Clear::Right });
            }
        }
        other => {
            let Spec::Kw(index) = spec else {
                return false;
            };
            return apply_keyword_property(other, *index, style);
        }
    }
    true
}

/// Multiplies the inherited lengths of `style` by `factor`: what an
/// element whose effective zoom differs from its parent's does to the
/// values it inherits (CSS Viewport 1, `zoom`).
pub(crate) fn rescale_inherited(style: &mut ComputedStyle, factor: f32) {
    for id in [
        PropertyId::FontSize,
        PropertyId::LineHeight,
        PropertyId::TextIndent,
        PropertyId::LetterSpacing,
        PropertyId::WordSpacing,
        PropertyId::BorderSpacing,
    ] {
        rescale_longhand(id, style, factor);
    }
}

fn scale_lp(value: &LengthPercentage, factor: f32) -> LengthPercentage {
    match value {
        LengthPercentage::Px(px) => LengthPercentage::Px(clean(px * factor)),
        LengthPercentage::Calc(node) => {
            LengthPercentage::Calc(Arc::new(node.scaled_lengths(factor)))
        }
        other => other.clone(),
    }
}

fn scale_lpa(value: &LengthPercentageAuto, factor: f32) -> LengthPercentageAuto {
    match value {
        LengthPercentageAuto::Px(px) => LengthPercentageAuto::Px(clean(px * factor)),
        LengthPercentageAuto::Calc(node) => {
            LengthPercentageAuto::Calc(Arc::new(node.scaled_lengths(factor)))
        }
        other => other.clone(),
    }
}

fn scale_size(value: &Size, factor: f32) -> Size {
    match value {
        Size::Px(px) => Size::Px(clean(px * factor)),
        Size::Calc(node) => Size::Calc(Arc::new(node.scaled_lengths(factor))),
        other => other.clone(),
    }
}

fn scale_max(value: &MaxSize, factor: f32) -> MaxSize {
    match value {
        MaxSize::Px(px) => MaxSize::Px(clean(px * factor)),
        MaxSize::Calc(node) => MaxSize::Calc(Arc::new(node.scaled_lengths(factor))),
        other => other.clone(),
    }
}

/// Multiplies the lengths of property `id` in `style` by `factor`: a
/// value inherited (explicitly, or by default) from a parent of another
/// effective zoom. Properties without lengths, and the rarer ones, are
/// left alone.
pub(crate) fn rescale_longhand(id: PropertyId, style: &mut ComputedStyle, factor: f32) {
    use PropertyId as P;
    if factor == 1.0 || !factor.is_finite() {
        return;
    }
    let f = factor;
    match id {
        P::FontSize => set!(style.font.size = clean(style.font.size * f)),
        P::LineHeight => {
            if let LineHeight::Px(px) = style.font.line_height {
                set!(style.font.line_height = LineHeight::Px(clean(px * f)));
            }
        }
        P::TextIndent => set!(style.text.text_indent = scale_lp(&style.text.text_indent, f)),
        P::LetterSpacing => set!(style.text.letter_spacing = clean(style.text.letter_spacing * f)),
        P::WordSpacing => set!(style.text.word_spacing = clean(style.text.word_spacing * f)),
        P::BorderSpacing => {
            let (x, y) = style.text.border_spacing;
            set!(style.text.border_spacing = (clean(x * f), clean(y * f)));
        }
        P::Width => set!(style.size.width = scale_size(&style.size.width, f)),
        P::Height => set!(style.size.height = scale_size(&style.size.height, f)),
        P::MinWidth => set!(style.size.min_width = scale_size(&style.size.min_width, f)),
        P::MinHeight => set!(style.size.min_height = scale_size(&style.size.min_height, f)),
        P::MaxWidth => set!(style.size.max_width = scale_max(&style.size.max_width, f)),
        P::MaxHeight => set!(style.size.max_height = scale_max(&style.size.max_height, f)),
        P::Top => set!(style.layout.top = scale_lpa(&style.layout.top, f)),
        P::Right => set!(style.layout.right = scale_lpa(&style.layout.right, f)),
        P::Bottom => set!(style.layout.bottom = scale_lpa(&style.layout.bottom, f)),
        P::Left => set!(style.layout.left = scale_lpa(&style.layout.left, f)),
        P::MarginTop => set!(style.margin.top = scale_lpa(&style.margin.top, f)),
        P::MarginRight => set!(style.margin.right = scale_lpa(&style.margin.right, f)),
        P::MarginBottom => set!(style.margin.bottom = scale_lpa(&style.margin.bottom, f)),
        P::MarginLeft => set!(style.margin.left = scale_lpa(&style.margin.left, f)),
        P::PaddingTop => set!(style.padding.top = scale_lp(&style.padding.top, f)),
        P::PaddingRight => set!(style.padding.right = scale_lp(&style.padding.right, f)),
        P::PaddingBottom => set!(style.padding.bottom = scale_lp(&style.padding.bottom, f)),
        P::PaddingLeft => set!(style.padding.left = scale_lp(&style.padding.left, f)),
        P::BorderTopWidth => set!(style.border.top.width = clean(style.border.top.width * f)),
        P::BorderRightWidth => {
            set!(style.border.right.width = clean(style.border.right.width * f))
        }
        P::BorderBottomWidth => {
            set!(style.border.bottom.width = clean(style.border.bottom.width * f))
        }
        P::BorderLeftWidth => set!(style.border.left.width = clean(style.border.left.width * f)),
        P::OutlineWidth => set!(style.paint.outline_width = clean(style.paint.outline_width * f)),
        P::OutlineOffset => {
            set!(style.paint.outline_offset = clean(style.paint.outline_offset * f))
        }
        _ => {}
    }
}

/// What the adjustments need to know about how the style came about.
#[derive(Clone, Copy, Default)]
pub(crate) struct Adjust {
    /// The element is the document's root element.
    pub root: bool,
    /// The style is for `::before` or `::after`.
    pub pseudo: bool,
    /// For top, right, bottom, left: the cascade gave `border-*-width` a
    /// value (other than `initial`).
    pub border_width_set: [bool; 4],
    /// The same for `outline-width`.
    pub outline_width_set: bool,
}

/// The rules that tie properties together, applied when all of an
/// element's properties have their own computed values.
pub(crate) fn adjust(style: &mut ComputedStyle, parent: &ComputedStyle, how: &Adjust) {
    // CSS Backgrounds 3, section 3.3: a border with style `none` or
    // `hidden` has width 0; `medium` is the initial width otherwise.
    let medium = BORDER_MEDIUM * style.font.zoom;
    let widths = [
        style.border.top,
        style.border.right,
        style.border.bottom,
        style.border.left,
    ]
    .map(|side| (side.style.is_visible(), side.width));
    let mut wanted = [0.0f32; 4];
    for (index, (visible, width)) in widths.into_iter().enumerate() {
        wanted[index] = if !visible {
            0.0
        } else if how.border_width_set[index] {
            width
        } else {
            medium
        };
    }
    if wanted[0] != style.border.top.width
        || wanted[1] != style.border.right.width
        || wanted[2] != style.border.bottom.width
        || wanted[3] != style.border.left.width
    {
        let border = Arc::make_mut(&mut style.border);
        border.top.width = wanted[0];
        border.right.width = wanted[1];
        border.bottom.width = wanted[2];
        border.left.width = wanted[3];
    }
    let outline = if style.paint.outline_style == OutlineStyle::None {
        0.0
    } else if how.outline_width_set {
        style.paint.outline_width
    } else {
        medium
    };
    set!(style.paint.outline_width = outline);

    // On a pseudo-element `content: normal` computes to `none`.
    if how.pseudo && style.paint.content == Content::Normal {
        Arc::make_mut(&mut style.paint).content = Content::None;
    }

    // CSS 2.1 section 9.7 and CSS Display 3 section 2.7: absolutely
    // positioned elements do not float; they, floats, the root element and
    // flex and grid items are blockified.
    let display = style.layout.display;
    if display != Display::None {
        let out_of_flow = style.is_out_of_flow_positioned();
        if out_of_flow && style.layout.float != Float::None {
            Arc::make_mut(&mut style.layout).float = Float::None;
        }
        let item_of_flex_or_grid = matches!(
            parent.layout.display,
            Display::Flex | Display::InlineFlex | Display::Grid | Display::InlineGrid
        );
        let wanted = if display == Display::Contents {
            // The root element has to make a box.
            if how.root { Display::Block } else { display }
        } else if out_of_flow
            || style.layout.float != Float::None
            || how.root
            || item_of_flex_or_grid
        {
            display.blockified()
        } else {
            display
        };
        set!(style.layout.display = wanted);
    }

    // CSS Overflow 3, section 3.1: `visible` and `clip` next to a
    // scrolling value in the other axis compute to `auto` and `hidden`.
    let scrolls = |value: Overflow| !matches!(value, Overflow::Visible | Overflow::Clip);
    let (x, y) = (style.layout.overflow_x, style.layout.overflow_y);
    if scrolls(x) != scrolls(y) {
        let fix = |value: Overflow| match value {
            Overflow::Visible => Overflow::Auto,
            Overflow::Clip => Overflow::Hidden,
            other => other,
        };
        let layout = Arc::make_mut(&mut style.layout);
        layout.overflow_x = fix(x);
        layout.overflow_y = fix(y);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relative_weights() {
        // The table of CSS Fonts 4, section 2.2.1.
        assert_eq!((bolder(50), lighter(50)), (400, 50));
        assert_eq!((bolder(100), lighter(100)), (400, 100));
        assert_eq!((bolder(349), lighter(349)), (400, 100));
        assert_eq!((bolder(350), lighter(350)), (700, 100));
        assert_eq!((bolder(400), lighter(400)), (700, 100));
        assert_eq!((bolder(549), lighter(549)), (700, 100));
        assert_eq!((bolder(550), lighter(550)), (900, 400));
        assert_eq!((bolder(700), lighter(700)), (900, 400));
        assert_eq!((bolder(750), lighter(750)), (900, 700));
        assert_eq!((bolder(899), lighter(899)), (900, 700));
        assert_eq!((bolder(900), lighter(900)), (900, 700));
        assert_eq!((bolder(1000), lighter(1000)), (1000, 700));
    }

    #[test]
    fn adjustments() {
        let initial = ComputedStyle::initial();
        // A visible border without a width is medium.
        let mut style = initial.clone();
        Arc::make_mut(&mut style.border).top.style = BorderStyle::Solid;
        adjust(&mut style, &initial, &Adjust::default());
        assert_eq!(style.border.top.width, 3.0);
        assert_eq!(style.border.left.width, 0.0);
        // A width without a style is zero.
        let mut style = initial.clone();
        Arc::make_mut(&mut style.border).top.width = 5.0;
        let how = Adjust {
            border_width_set: [true; 4],
            ..Adjust::default()
        };
        adjust(&mut style, &initial, &how);
        assert_eq!(style.border.top.width, 0.0);
        // Floats are blocks; the root is a block.
        let mut style = initial.clone();
        Arc::make_mut(&mut style.layout).float = Float::Left;
        adjust(&mut style, &initial, &Adjust::default());
        assert_eq!(style.layout.display, Display::Block);
        let mut style = initial.clone();
        let how = Adjust {
            root: true,
            ..Adjust::default()
        };
        adjust(&mut style, &initial, &how);
        assert_eq!(style.layout.display, Display::Block);
        // Absolute positioning wins over float.
        let mut style = initial.clone();
        Arc::make_mut(&mut style.layout).float = Float::Left;
        Arc::make_mut(&mut style.layout).position = Position::Absolute;
        Arc::make_mut(&mut style.layout).display = Display::InlineFlex;
        adjust(&mut style, &initial, &Adjust::default());
        assert_eq!(style.layout.float, Float::None);
        assert_eq!(style.layout.display, Display::Flex);
        // overflow-x: hidden makes overflow-y: visible compute to auto.
        let mut style = initial.clone();
        Arc::make_mut(&mut style.layout).overflow_x = Overflow::Hidden;
        adjust(&mut style, &initial, &Adjust::default());
        assert_eq!(style.layout.overflow_y, Overflow::Auto);
        // An untouched style stays shared.
        let mut style = initial.clone();
        adjust(&mut style, &initial, &Adjust::default());
        assert!(style.ptr_eq(&initial));
    }
}
