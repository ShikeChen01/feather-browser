//! The value types found in a [`ComputedStyle`](crate::ComputedStyle).
//!
//! Everything here is in computed form: lengths are CSS pixels (`f32`),
//! colours are 8-bit RGBA, keywords are enums. What cannot be resolved
//! without layout stays symbolic: percentages, `auto`, and `calc()`
//! expressions that mix a percentage with a length.

use std::hash::Hasher;
use std::sync::Arc;

/// Hashing for the style interner. `f32` has no `Hash`, so the groups of a
/// computed style hash through this trait instead; floats hash by bit
/// pattern (the cascade never stores a NaN or a negative zero).
pub(crate) trait HashBits {
    fn hash_bits<H: Hasher>(&self, state: &mut H);
}

impl HashBits for f32 {
    fn hash_bits<H: Hasher>(&self, state: &mut H) {
        state.write_u32(self.to_bits());
    }
}

macro_rules! hash_bits_via_hash {
    ($($t:ty),* $(,)?) => {$(
        impl HashBits for $t {
            fn hash_bits<H: Hasher>(&self, state: &mut H) {
                std::hash::Hash::hash(self, state);
            }
        }
    )*};
}

hash_bits_via_hash!(
    u8,
    u16,
    u32,
    i32,
    bool,
    str,
    Rgba,
    Color,
    TextDecorationLine
);

impl<T: HashBits> HashBits for Option<T> {
    fn hash_bits<H: Hasher>(&self, state: &mut H) {
        match self {
            None => state.write_u8(0),
            Some(value) => {
                state.write_u8(1);
                value.hash_bits(state);
            }
        }
    }
}

impl<T: HashBits + ?Sized> HashBits for Arc<T> {
    fn hash_bits<H: Hasher>(&self, state: &mut H) {
        (**self).hash_bits(state);
    }
}

impl<T: HashBits + ?Sized> HashBits for Box<T> {
    fn hash_bits<H: Hasher>(&self, state: &mut H) {
        (**self).hash_bits(state);
    }
}

impl<T: HashBits> HashBits for [T] {
    fn hash_bits<H: Hasher>(&self, state: &mut H) {
        state.write_usize(self.len());
        for item in self {
            item.hash_bits(state);
        }
    }
}

/// Implements [`HashBits`] for a struct by hashing the named fields.
macro_rules! hash_struct {
    ($name:ident { $($field:ident),* $(,)? }) => {
        impl $crate::values::HashBits for $name {
            fn hash_bits<H: std::hash::Hasher>(&self, state: &mut H) {
                $( $crate::values::HashBits::hash_bits(&self.$field, state); )*
            }
        }
    };
}
pub(crate) use hash_struct;

/// Defines a keyword enum: the variants in CSS order with their spelling.
macro_rules! keyword_enum {
    ($(#[$meta:meta])* $name:ident { $($(#[$vmeta:meta])* $variant:ident = $css:literal),+ $(,)? }) => {
        $(#[$meta])*
        #[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
        #[repr(u8)]
        pub enum $name {
            $($(#[$vmeta])* $variant),+
        }

        impl $name {
            /// Every value with its CSS spelling, in declaration order.
            pub const ALL: &'static [(&'static str, $name)] = &[$(($css, $name::$variant)),+];

            /// The CSS keyword for this value.
            pub fn as_css(self) -> &'static str {
                match self {
                    $($name::$variant => $css),+
                }
            }

            /// Parses the CSS keyword, ASCII case-insensitively.
            pub fn from_css(keyword: &str) -> Option<$name> {
                Self::ALL
                    .iter()
                    .find(|entry| entry.0.eq_ignore_ascii_case(keyword))
                    .map(|entry| entry.1)
            }

            #[allow(dead_code)] // not every enum is stored by index
            pub(crate) fn from_index(index: u8) -> $name {
                match Self::ALL.get(index as usize) {
                    Some(entry) => entry.1,
                    None => Self::ALL[0].1,
                }
            }
        }

        impl $crate::values::HashBits for $name {
            fn hash_bits<H: std::hash::Hasher>(&self, state: &mut H) {
                state.write_u8(*self as u8);
            }
        }
    };
}

// ----- colours -----

/// An sRGB colour, 8 bits per channel, alpha not premultiplied.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Rgba {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    /// 0 is transparent, 255 opaque.
    pub a: u8,
}

impl Rgba {
    pub const BLACK: Rgba = Rgba::rgb(0, 0, 0);
    pub const WHITE: Rgba = Rgba::rgb(255, 255, 255);
    pub const TRANSPARENT: Rgba = Rgba::new(0, 0, 0, 0);

    pub const fn new(r: u8, g: u8, b: u8, a: u8) -> Rgba {
        Rgba { r, g, b, a }
    }

    /// An opaque colour.
    pub const fn rgb(r: u8, g: u8, b: u8) -> Rgba {
        Rgba { r, g, b, a: 255 }
    }

    pub fn is_transparent(self) -> bool {
        self.a == 0
    }
}

/// The computed value of a colour property other than `color` itself:
/// either a colour, or `currentcolor`, which stands for the element's own
/// `color` and is resolved with [`Color::resolve`] (the
/// [`ComputedStyle`](crate::ComputedStyle) accessors do it for you).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Color {
    CurrentColor,
    Rgba(Rgba),
}

impl Color {
    pub const TRANSPARENT: Color = Color::Rgba(Rgba::TRANSPARENT);

    /// The colour to paint with, given the element's `color`.
    pub fn resolve(self, current_color: Rgba) -> Rgba {
        match self {
            Color::CurrentColor => current_color,
            Color::Rgba(rgba) => rgba,
        }
    }
}

// ----- lengths -----

/// A `calc()`, `min()`, `max()` or `clamp()` expression that still contains
/// a percentage after every length in it was converted to pixels. Evaluate
/// it with [`CalcNode::resolve`] once the percentage basis is known.
#[derive(Clone, PartialEq, Debug)]
pub enum CalcNode {
    Px(f32),
    /// A percentage of the basis: `50%` is `Percent(50.0)`.
    Percent(f32),
    Sum(Box<[CalcNode]>),
    /// A node multiplied by a number.
    Scale(f32, Box<CalcNode>),
    Min(Box<[CalcNode]>),
    Max(Box<[CalcNode]>),
    /// `clamp(min, value, max)`.
    Clamp(Box<[CalcNode; 3]>),
}

impl CalcNode {
    /// The value in pixels when a percentage is taken of `basis`.
    pub fn resolve(&self, basis: f32) -> f32 {
        // Trees are at most `calc::MAX_DEPTH` deep (the parser refuses
        // deeper ones), so this recursion is bounded.
        let value = match self {
            CalcNode::Px(px) => *px,
            CalcNode::Percent(percent) => basis * percent / 100.0,
            CalcNode::Sum(terms) => terms.iter().map(|term| term.resolve(basis)).sum(),
            CalcNode::Scale(factor, node) => factor * node.resolve(basis),
            CalcNode::Min(items) => items
                .iter()
                .map(|item| item.resolve(basis))
                .fold(f32::INFINITY, f32::min),
            CalcNode::Max(items) => items
                .iter()
                .map(|item| item.resolve(basis))
                .fold(f32::NEG_INFINITY, f32::max),
            CalcNode::Clamp(parts) => {
                let [min, value, max] = &**parts;
                let (min, value, max) =
                    (min.resolve(basis), value.resolve(basis), max.resolve(basis));
                // CSS: clamp(a, b, c) is max(a, min(b, c)).
                min.max(value.min(max))
            }
        };
        if value.is_finite() { value } else { 0.0 }
    }

    /// The same expression with every length multiplied by `factor`
    /// (percentages unchanged): for a change of effective zoom.
    pub fn scaled_lengths(&self, factor: f32) -> CalcNode {
        let list = |items: &[CalcNode]| -> Box<[CalcNode]> {
            items.iter().map(|item| item.scaled_lengths(factor)).collect()
        };
        match self {
            CalcNode::Px(px) => CalcNode::Px(clean(px * factor)),
            CalcNode::Percent(percent) => CalcNode::Percent(*percent),
            CalcNode::Sum(terms) => CalcNode::Sum(list(terms)),
            CalcNode::Scale(by, node) => CalcNode::Scale(*by, Box::new(node.scaled_lengths(factor))),
            CalcNode::Min(items) => CalcNode::Min(list(items)),
            CalcNode::Max(items) => CalcNode::Max(list(items)),
            CalcNode::Clamp(parts) => {
                let [min, value, max] = &**parts;
                CalcNode::Clamp(Box::new([
                    min.scaled_lengths(factor),
                    value.scaled_lengths(factor),
                    max.scaled_lengths(factor),
                ]))
            }
        }
    }
}

impl CalcNode {
    /// The computed value as CSS text (CSS Values 4 §10.12): `calc(100% -
    /// 16px)`, `min(320px, 100%)`; a lone length or percentage as itself.
    pub fn to_css(&self) -> String {
        let mut out = String::new();
        match self {
            CalcNode::Px(_) | CalcNode::Percent(_) | CalcNode::Min(_) | CalcNode::Max(_) | CalcNode::Clamp(_) => {
                self.write_css(&mut out, 0)
            }
            _ => {
                out.push_str("calc(");
                self.write_css(&mut out, 0);
                out.push(')');
            }
        }
        out
    }

    fn write_css(&self, out: &mut String, depth: usize) {
        if depth > 32 {
            out.push_str("0px");
            return;
        }
        match self {
            CalcNode::Px(v) => {
                out.push_str(&css_number(*v));
                out.push_str("px");
            }
            CalcNode::Percent(v) => {
                out.push_str(&css_number(*v));
                out.push('%');
            }
            CalcNode::Sum(terms) => {
                // Percentages first, then lengths, then the rest.
                let mut sorted: Vec<&CalcNode> = terms.iter().filter(|t| matches!(t, CalcNode::Percent(_))).collect();
                sorted.extend(terms.iter().filter(|t| matches!(t, CalcNode::Px(_))));
                sorted.extend(terms.iter().filter(|t| !matches!(t, CalcNode::Percent(_) | CalcNode::Px(_))));
                for (i, term) in sorted.into_iter().enumerate() {
                    let negative = match term {
                        CalcNode::Px(v) | CalcNode::Percent(v) => *v < 0.0,
                        CalcNode::Scale(f, _) => *f < 0.0,
                        _ => false,
                    };
                    if i > 0 {
                        out.push_str(if negative { " - " } else { " + " });
                        match term {
                            CalcNode::Px(v) if negative => CalcNode::Px(-*v).write_css(out, depth + 1),
                            CalcNode::Percent(v) if negative => CalcNode::Percent(-*v).write_css(out, depth + 1),
                            CalcNode::Scale(f, n) if negative => CalcNode::Scale(-*f, n.clone()).write_css(out, depth + 1),
                            other => other.write_css(out, depth + 1),
                        }
                    } else {
                        term.write_css(out, depth + 1);
                    }
                }
            }
            CalcNode::Scale(f, node) => match &**node {
                CalcNode::Px(v) => CalcNode::Px(f * v).write_css(out, depth + 1),
                CalcNode::Percent(v) => CalcNode::Percent(f * v).write_css(out, depth + 1),
                other => {
                    out.push_str(&css_number(*f));
                    out.push_str(" * ");
                    let wrap = matches!(other, CalcNode::Sum(_));
                    if wrap {
                        out.push('(');
                    }
                    other.write_css(out, depth + 1);
                    if wrap {
                        out.push(')');
                    }
                }
            },
            CalcNode::Min(items) | CalcNode::Max(items) => {
                out.push_str(if matches!(self, CalcNode::Min(_)) { "min(" } else { "max(" });
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    item.write_css(out, depth + 1);
                }
                out.push(')');
            }
            CalcNode::Clamp(parts) => {
                out.push_str("clamp(");
                for (i, item) in parts.iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    item.write_css(out, depth + 1);
                }
                out.push(')');
            }
        }
    }
}

/// A number as CSS serializes it: up to six decimals, no trailing zeros.
fn css_number(v: f32) -> String {
    if !v.is_finite() {
        return "0".into();
    }
    let rounded = (f64::from(v) * 1e6).round() / 1e6;
    let s = format!("{rounded}");
    if s == "-0" { "0".into() } else { s }
}

impl HashBits for CalcNode {
    fn hash_bits<H: Hasher>(&self, state: &mut H) {
        match self {
            CalcNode::Px(px) => {
                state.write_u8(0);
                px.hash_bits(state);
            }
            CalcNode::Percent(percent) => {
                state.write_u8(1);
                percent.hash_bits(state);
            }
            CalcNode::Sum(items) => {
                state.write_u8(2);
                items.hash_bits(state);
            }
            CalcNode::Scale(factor, node) => {
                state.write_u8(3);
                factor.hash_bits(state);
                node.hash_bits(state);
            }
            CalcNode::Min(items) => {
                state.write_u8(4);
                items.hash_bits(state);
            }
            CalcNode::Max(items) => {
                state.write_u8(5);
                items.hash_bits(state);
            }
            CalcNode::Clamp(parts) => {
                state.write_u8(6);
                parts[..].hash_bits(state);
            }
        }
    }
}

/// A length, a percentage, or an expression mixing the two.
#[derive(Clone, PartialEq, Debug)]
pub enum LengthPercentage {
    /// CSS pixels.
    Px(f32),
    /// A percentage: `50%` is `Percent(50.0)`.
    Percent(f32),
    Calc(Arc<CalcNode>),
}

impl LengthPercentage {
    pub const ZERO: LengthPercentage = LengthPercentage::Px(0.0);

    /// The value in pixels when a percentage is taken of `basis`.
    pub fn resolve(&self, basis: f32) -> f32 {
        match self {
            LengthPercentage::Px(px) => *px,
            LengthPercentage::Percent(percent) => basis * percent / 100.0,
            LengthPercentage::Calc(node) => node.resolve(basis),
        }
    }

    /// The value in pixels if it does not depend on a percentage basis.
    pub fn as_px(&self) -> Option<f32> {
        match self {
            LengthPercentage::Px(px) => Some(*px),
            _ => None,
        }
    }

    /// True if resolving needs a percentage basis.
    pub fn has_percentage(&self) -> bool {
        !matches!(self, LengthPercentage::Px(_))
    }

    /// True for a plain `0px` or `0%`.
    pub fn is_zero(&self) -> bool {
        matches!(self, LengthPercentage::Px(v) | LengthPercentage::Percent(v) if *v == 0.0)
    }
}

impl HashBits for LengthPercentage {
    fn hash_bits<H: Hasher>(&self, state: &mut H) {
        match self {
            LengthPercentage::Px(px) => {
                state.write_u8(0);
                px.hash_bits(state);
            }
            LengthPercentage::Percent(percent) => {
                state.write_u8(1);
                percent.hash_bits(state);
            }
            LengthPercentage::Calc(node) => {
                state.write_u8(2);
                node.hash_bits(state);
            }
        }
    }
}

/// `auto`, or a length or percentage: margins and `top`/`right`/`bottom`/`left`.
#[derive(Clone, PartialEq, Debug)]
pub enum LengthPercentageAuto {
    Auto,
    Px(f32),
    Percent(f32),
    Calc(Arc<CalcNode>),
}

impl LengthPercentageAuto {
    pub const ZERO: LengthPercentageAuto = LengthPercentageAuto::Px(0.0);

    pub fn is_auto(&self) -> bool {
        matches!(self, LengthPercentageAuto::Auto)
    }

    /// The value in pixels, or `None` for `auto`.
    pub fn resolve(&self, basis: f32) -> Option<f32> {
        match self {
            LengthPercentageAuto::Auto => None,
            LengthPercentageAuto::Px(px) => Some(*px),
            LengthPercentageAuto::Percent(percent) => Some(basis * percent / 100.0),
            LengthPercentageAuto::Calc(node) => Some(node.resolve(basis)),
        }
    }

    /// The value in pixels, with `auto` as zero.
    pub fn resolve_or_zero(&self, basis: f32) -> f32 {
        self.resolve(basis).unwrap_or(0.0)
    }
}

impl From<LengthPercentage> for LengthPercentageAuto {
    fn from(value: LengthPercentage) -> Self {
        match value {
            LengthPercentage::Px(px) => LengthPercentageAuto::Px(px),
            LengthPercentage::Percent(percent) => LengthPercentageAuto::Percent(percent),
            LengthPercentage::Calc(node) => LengthPercentageAuto::Calc(node),
        }
    }
}

impl HashBits for LengthPercentageAuto {
    fn hash_bits<H: Hasher>(&self, state: &mut H) {
        match self {
            LengthPercentageAuto::Auto => state.write_u8(0),
            LengthPercentageAuto::Px(px) => {
                state.write_u8(1);
                px.hash_bits(state);
            }
            LengthPercentageAuto::Percent(percent) => {
                state.write_u8(2);
                percent.hash_bits(state);
            }
            LengthPercentageAuto::Calc(node) => {
                state.write_u8(3);
                node.hash_bits(state);
            }
        }
    }
}

/// `width`, `height`, `min-width`, `min-height` (and the size in
/// `flex-basis`).
#[derive(Clone, PartialEq, Debug)]
pub enum Size {
    Auto,
    Px(f32),
    Percent(f32),
    Calc(Arc<CalcNode>),
    MinContent,
    MaxContent,
    FitContent,
}

impl Size {
    pub fn is_auto(&self) -> bool {
        matches!(self, Size::Auto)
    }

    /// The size in pixels if it is a length or a percentage of `basis`;
    /// `None` for `auto` and the content keywords.
    pub fn resolve(&self, basis: f32) -> Option<f32> {
        match self {
            Size::Px(px) => Some(*px),
            Size::Percent(percent) => Some(basis * percent / 100.0),
            Size::Calc(node) => Some(node.resolve(basis)),
            _ => None,
        }
    }

    /// True if resolving needs a percentage basis.
    pub fn has_percentage(&self) -> bool {
        matches!(self, Size::Percent(_) | Size::Calc(_))
    }
}

impl From<LengthPercentage> for Size {
    fn from(value: LengthPercentage) -> Self {
        match value {
            LengthPercentage::Px(px) => Size::Px(px),
            LengthPercentage::Percent(percent) => Size::Percent(percent),
            LengthPercentage::Calc(node) => Size::Calc(node),
        }
    }
}

impl HashBits for Size {
    fn hash_bits<H: Hasher>(&self, state: &mut H) {
        match self {
            Size::Auto => state.write_u8(0),
            Size::Px(px) => {
                state.write_u8(1);
                px.hash_bits(state);
            }
            Size::Percent(percent) => {
                state.write_u8(2);
                percent.hash_bits(state);
            }
            Size::Calc(node) => {
                state.write_u8(3);
                node.hash_bits(state);
            }
            Size::MinContent => state.write_u8(4),
            Size::MaxContent => state.write_u8(5),
            Size::FitContent => state.write_u8(6),
        }
    }
}

/// `max-width` and `max-height`.
#[derive(Clone, PartialEq, Debug)]
pub enum MaxSize {
    None,
    Px(f32),
    Percent(f32),
    Calc(Arc<CalcNode>),
    MinContent,
    MaxContent,
    FitContent,
}

impl MaxSize {
    pub fn is_none(&self) -> bool {
        matches!(self, MaxSize::None)
    }

    /// The limit in pixels if it is a length or a percentage of `basis`;
    /// `None` for `none` and the content keywords.
    pub fn resolve(&self, basis: f32) -> Option<f32> {
        match self {
            MaxSize::Px(px) => Some(*px),
            MaxSize::Percent(percent) => Some(basis * percent / 100.0),
            MaxSize::Calc(node) => Some(node.resolve(basis)),
            _ => None,
        }
    }
}

impl HashBits for MaxSize {
    fn hash_bits<H: Hasher>(&self, state: &mut H) {
        match self {
            MaxSize::None => state.write_u8(0),
            MaxSize::Px(px) => {
                state.write_u8(1);
                px.hash_bits(state);
            }
            MaxSize::Percent(percent) => {
                state.write_u8(2);
                percent.hash_bits(state);
            }
            MaxSize::Calc(node) => {
                state.write_u8(3);
                node.hash_bits(state);
            }
            MaxSize::MinContent => state.write_u8(4),
            MaxSize::MaxContent => state.write_u8(5),
            MaxSize::FitContent => state.write_u8(6),
        }
    }
}

/// Four values, one per side of a box.
#[derive(Clone, PartialEq, Debug)]
pub struct Edges<T> {
    pub top: T,
    pub right: T,
    pub bottom: T,
    pub left: T,
}

impl<T: Clone> Edges<T> {
    pub fn all(value: T) -> Edges<T> {
        Edges {
            top: value.clone(),
            right: value.clone(),
            bottom: value.clone(),
            left: value,
        }
    }
}

impl<T: HashBits> HashBits for Edges<T> {
    fn hash_bits<H: Hasher>(&self, state: &mut H) {
        self.top.hash_bits(state);
        self.right.hash_bits(state);
        self.bottom.hash_bits(state);
        self.left.hash_bits(state);
    }
}

// ----- keywords -----

keyword_enum! {
    /// `display`, after the adjustments of CSS 2.1 section 9.7 (a floated or
    /// absolutely positioned element, the root element and a flex or grid
    /// item are never `inline`).
    Display {
        Inline = "inline",
        Block = "block",
        InlineBlock = "inline-block",
        ListItem = "list-item",
        None = "none",
        Contents = "contents",
        FlowRoot = "flow-root",
        Flex = "flex",
        InlineFlex = "inline-flex",
        Grid = "grid",
        InlineGrid = "inline-grid",
        Table = "table",
        InlineTable = "inline-table",
        TableRowGroup = "table-row-group",
        TableHeaderGroup = "table-header-group",
        TableFooterGroup = "table-footer-group",
        TableRow = "table-row",
        TableColumnGroup = "table-column-group",
        TableColumn = "table-column",
        TableCell = "table-cell",
        TableCaption = "table-caption",
    }
}

impl Display {
    /// True for the values that take part in an inline formatting context
    /// as a whole: `inline`, `inline-block`, `inline-flex`, `inline-grid`,
    /// `inline-table`.
    pub fn is_inline_level(self) -> bool {
        matches!(
            self,
            Display::Inline
                | Display::InlineBlock
                | Display::InlineFlex
                | Display::InlineGrid
                | Display::InlineTable
        )
    }

    /// True for the parts of a table other than the table itself.
    pub fn is_table_internal(self) -> bool {
        matches!(
            self,
            Display::TableRowGroup
                | Display::TableHeaderGroup
                | Display::TableFooterGroup
                | Display::TableRow
                | Display::TableColumnGroup
                | Display::TableColumn
                | Display::TableCell
                | Display::TableCaption
        )
    }

    /// The block-level counterpart (CSS 2.1 section 9.7, CSS Display 3
    /// "blockification").
    pub fn blockified(self) -> Display {
        match self {
            Display::Inline | Display::InlineBlock => Display::Block,
            Display::InlineFlex => Display::Flex,
            Display::InlineGrid => Display::Grid,
            Display::InlineTable => Display::Table,
            Display::TableRowGroup
            | Display::TableHeaderGroup
            | Display::TableFooterGroup
            | Display::TableRow
            | Display::TableColumnGroup
            | Display::TableColumn
            | Display::TableCell
            | Display::TableCaption => Display::Block,
            other => other,
        }
    }
}

keyword_enum! {
    /// `position`.
    Position {
        Static = "static",
        Relative = "relative",
        Absolute = "absolute",
        Fixed = "fixed",
        Sticky = "sticky",
    }
}

keyword_enum! {
    /// `float`.
    Float {
        None = "none",
        Left = "left",
        Right = "right",
    }
}

keyword_enum! {
    /// `clear`.
    Clear {
        None = "none",
        Left = "left",
        Right = "right",
        Both = "both",
    }
}

keyword_enum! {
    /// `box-sizing`.
    BoxSizing {
        ContentBox = "content-box",
        BorderBox = "border-box",
    }
}

keyword_enum! {
    /// `visibility`.
    Visibility {
        Visible = "visible",
        Hidden = "hidden",
        Collapse = "collapse",
    }
}

keyword_enum! {
    /// `overflow-x` and `overflow-y`. When one axis is `visible` or `clip`
    /// and the other is not, the computed values are already adjusted
    /// (`visible` becomes `auto`, `clip` becomes `hidden`).
    Overflow {
        Visible = "visible",
        Hidden = "hidden",
        Clip = "clip",
        Scroll = "scroll",
        Auto = "auto",
    }
}

keyword_enum! {
    /// `font-style`.
    FontStyle {
        Normal = "normal",
        Italic = "italic",
        Oblique = "oblique",
    }
}

keyword_enum! {
    /// `font-variant` (`font-variant-caps`), CSS 2.1 values only.
    FontVariantCaps {
        Normal = "normal",
        SmallCaps = "small-caps",
    }
}

keyword_enum! {
    /// `text-align`. `match-parent` is already resolved to `left` or
    /// `right`. `Start` is the initial value: left in left-to-right text.
    TextAlign {
        Start = "start",
        End = "end",
        Left = "left",
        Right = "right",
        Center = "center",
        Justify = "justify",
    }
}

keyword_enum! {
    /// `text-transform`.
    TextTransform {
        None = "none",
        Capitalize = "capitalize",
        Uppercase = "uppercase",
        Lowercase = "lowercase",
    }
}

keyword_enum! {
    /// `white-space`.
    WhiteSpace {
        Normal = "normal",
        Pre = "pre",
        Nowrap = "nowrap",
        PreWrap = "pre-wrap",
        PreLine = "pre-line",
        BreakSpaces = "break-spaces",
    }
}

impl WhiteSpace {
    /// True if runs of white space collapse to one space.
    pub fn collapses_spaces(self) -> bool {
        matches!(
            self,
            WhiteSpace::Normal | WhiteSpace::Nowrap | WhiteSpace::PreLine
        )
    }

    /// True if a line feed in the text ends the line.
    pub fn preserves_newlines(self) -> bool {
        !matches!(self, WhiteSpace::Normal | WhiteSpace::Nowrap)
    }

    /// True if lines may wrap at soft wrap opportunities.
    pub fn wraps(self) -> bool {
        !matches!(self, WhiteSpace::Pre | WhiteSpace::Nowrap)
    }
}

keyword_enum! {
    /// `text-decoration-style`.
    TextDecorationStyle {
        Solid = "solid",
        Double = "double",
        Dotted = "dotted",
        Dashed = "dashed",
        Wavy = "wavy",
    }
}

/// `text-decoration-line`: a set of lines.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub struct TextDecorationLine {
    bits: u8,
}

impl TextDecorationLine {
    pub const NONE: TextDecorationLine = TextDecorationLine { bits: 0 };
    pub const UNDERLINE: TextDecorationLine = TextDecorationLine { bits: 1 };
    pub const OVERLINE: TextDecorationLine = TextDecorationLine { bits: 2 };
    pub const LINE_THROUGH: TextDecorationLine = TextDecorationLine { bits: 4 };

    pub fn is_none(self) -> bool {
        self.bits == 0
    }

    pub fn underline(self) -> bool {
        self.bits & 1 != 0
    }

    pub fn overline(self) -> bool {
        self.bits & 2 != 0
    }

    pub fn line_through(self) -> bool {
        self.bits & 4 != 0
    }

    /// Both sets of lines together.
    pub fn union(self, other: TextDecorationLine) -> TextDecorationLine {
        TextDecorationLine {
            bits: self.bits | other.bits,
        }
    }

    pub(crate) fn bits(self) -> u8 {
        self.bits
    }

    pub(crate) fn from_bits(bits: u8) -> TextDecorationLine {
        TextDecorationLine { bits: bits & 7 }
    }
}

keyword_enum! {
    /// `list-style-type`.
    ListStyleType {
        Disc = "disc",
        Circle = "circle",
        Square = "square",
        Decimal = "decimal",
        DecimalLeadingZero = "decimal-leading-zero",
        LowerRoman = "lower-roman",
        UpperRoman = "upper-roman",
        LowerGreek = "lower-greek",
        LowerAlpha = "lower-alpha",
        UpperAlpha = "upper-alpha",
        Armenian = "armenian",
        Georgian = "georgian",
        DisclosureOpen = "disclosure-open",
        DisclosureClosed = "disclosure-closed",
        None = "none",
    }
}

keyword_enum! {
    /// `list-style-position`.
    ListStylePosition {
        Outside = "outside",
        Inside = "inside",
    }
}

keyword_enum! {
    /// `border-*-style`.
    BorderStyle {
        None = "none",
        Hidden = "hidden",
        Dotted = "dotted",
        Dashed = "dashed",
        Solid = "solid",
        Double = "double",
        Groove = "groove",
        Ridge = "ridge",
        Inset = "inset",
        Outset = "outset",
    }
}

impl BorderStyle {
    /// False for `none` and `hidden`, which draw nothing and make the
    /// border width compute to zero.
    pub fn is_visible(self) -> bool {
        !matches!(self, BorderStyle::None | BorderStyle::Hidden)
    }
}

keyword_enum! {
    /// `outline-style`.
    OutlineStyle {
        None = "none",
        Auto = "auto",
        Dotted = "dotted",
        Dashed = "dashed",
        Solid = "solid",
        Double = "double",
        Groove = "groove",
        Ridge = "ridge",
        Inset = "inset",
        Outset = "outset",
    }
}

keyword_enum! {
    /// `cursor` (the keyword; `url()` cursors fall back to it).
    Cursor {
        Auto = "auto",
        Default = "default",
        None = "none",
        ContextMenu = "context-menu",
        Help = "help",
        Pointer = "pointer",
        Progress = "progress",
        Wait = "wait",
        Cell = "cell",
        Crosshair = "crosshair",
        Text = "text",
        VerticalText = "vertical-text",
        Alias = "alias",
        Copy = "copy",
        Move = "move",
        NoDrop = "no-drop",
        NotAllowed = "not-allowed",
        Grab = "grab",
        Grabbing = "grabbing",
        EResize = "e-resize",
        NResize = "n-resize",
        NeResize = "ne-resize",
        NwResize = "nw-resize",
        SResize = "s-resize",
        SeResize = "se-resize",
        SwResize = "sw-resize",
        WResize = "w-resize",
        EwResize = "ew-resize",
        NsResize = "ns-resize",
        NeswResize = "nesw-resize",
        NwseResize = "nwse-resize",
        ColResize = "col-resize",
        RowResize = "row-resize",
        AllScroll = "all-scroll",
        ZoomIn = "zoom-in",
        ZoomOut = "zoom-out",
    }
}

keyword_enum! {
    /// `direction`.
    Direction {
        Ltr = "ltr",
        Rtl = "rtl",
    }
}

keyword_enum! {
    /// `writing-mode` (CSS Writing Modes 3 and 4).
    WritingMode {
        HorizontalTb = "horizontal-tb",
        VerticalRl = "vertical-rl",
        VerticalLr = "vertical-lr",
        SidewaysRl = "sideways-rl",
        SidewaysLr = "sideways-lr",
    }
}

impl WritingMode {
    /// Lines run from top to bottom (every mode but `horizontal-tb`).
    pub fn is_vertical(self) -> bool {
        self != WritingMode::HorizontalTb
    }

    /// Blocks and lines progress from left to right.
    pub fn is_lr(self) -> bool {
        matches!(self, WritingMode::VerticalLr | WritingMode::SidewaysLr)
    }

    /// The SVG 1.1 spellings (`lr`, `tb-rl`, ...) browsers still accept,
    /// and the CSS ones.
    pub fn from_css_or_svg(keyword: &str) -> Option<WritingMode> {
        const SVG: [(&str, WritingMode); 6] = [
            ("lr", WritingMode::HorizontalTb),
            ("lr-tb", WritingMode::HorizontalTb),
            ("rl", WritingMode::HorizontalTb),
            ("rl-tb", WritingMode::HorizontalTb),
            ("tb", WritingMode::VerticalRl),
            ("tb-rl", WritingMode::VerticalRl),
        ];
        WritingMode::from_css(keyword).or_else(|| {
            SVG.iter()
                .find(|entry| entry.0.eq_ignore_ascii_case(keyword))
                .map(|entry| entry.1)
        })
    }
}

keyword_enum! {
    /// `text-orientation`.
    TextOrientation {
        Mixed = "mixed",
        Upright = "upright",
        Sideways = "sideways",
    }
}

keyword_enum! {
    /// `text-combine-upright`. `digits` alone is `digits 2`.
    TextCombineUpright {
        None = "none",
        All = "all",
        Digits2 = "digits 2",
        Digits3 = "digits 3",
        Digits4 = "digits 4",
    }
}

impl TextCombineUpright {
    /// For `digits <n>`: the longest run of ASCII digits combined.
    pub fn digits(self) -> Option<usize> {
        match self {
            TextCombineUpright::Digits2 => Some(2),
            TextCombineUpright::Digits3 => Some(3),
            TextCombineUpright::Digits4 => Some(4),
            _ => None,
        }
    }
}

keyword_enum! {
    /// `unicode-bidi`.
    UnicodeBidi {
        Normal = "normal",
        Embed = "embed",
        Isolate = "isolate",
        BidiOverride = "bidi-override",
        IsolateOverride = "isolate-override",
        Plaintext = "plaintext",
    }
}

keyword_enum! {
    /// `border-collapse`.
    BorderCollapse {
        Separate = "separate",
        Collapse = "collapse",
    }
}

keyword_enum! {
    /// `caption-side`.
    CaptionSide {
        Top = "top",
        Bottom = "bottom",
    }
}

keyword_enum! {
    /// `empty-cells`.
    EmptyCells {
        Show = "show",
        Hide = "hide",
    }
}

keyword_enum! {
    /// `table-layout`.
    TableLayout {
        Auto = "auto",
        Fixed = "fixed",
    }
}

keyword_enum! {
    /// `word-break`.
    WordBreak {
        Normal = "normal",
        BreakAll = "break-all",
        KeepAll = "keep-all",
        BreakWord = "break-word",
    }
}

keyword_enum! {
    /// `overflow-wrap` (also written `word-wrap`).
    OverflowWrap {
        Normal = "normal",
        BreakWord = "break-word",
        Anywhere = "anywhere",
    }
}

keyword_enum! {
    /// `pointer-events` (kept for hit testing).
    PointerEvents {
        Auto = "auto",
        None = "none",
    }
}

keyword_enum! {
    /// `user-select` (kept for selection).
    UserSelect {
        Auto = "auto",
        Text = "text",
        None = "none",
        All = "all",
        Contain = "contain",
    }
}

keyword_enum! {
    /// `text-overflow`.
    TextOverflow {
        Clip = "clip",
        Ellipsis = "ellipsis",
    }
}

keyword_enum! {
    /// `image-rendering`: how a scaled picture is filtered.
    ImageRendering {
        Auto = "auto",
        Smooth = "smooth",
        HighQuality = "high-quality",
        Pixelated = "pixelated",
        CrispEdges = "crisp-edges",
    }
}

impl ImageRendering {
    /// Whether the picture is scaled without filtering (each pixel a
    /// sharp-edged block).
    pub fn is_sharp(self) -> bool {
        matches!(self, ImageRendering::Pixelated | ImageRendering::CrispEdges)
    }
}

keyword_enum! {
    /// `object-fit` (kept for images).
    ObjectFit {
        Fill = "fill",
        Contain = "contain",
        Cover = "cover",
        None = "none",
        ScaleDown = "scale-down",
    }
}

keyword_enum! {
    /// `flex-direction`.
    FlexDirection {
        Row = "row",
        RowReverse = "row-reverse",
        Column = "column",
        ColumnReverse = "column-reverse",
    }
}

keyword_enum! {
    /// `flex-wrap`.
    FlexWrap {
        Nowrap = "nowrap",
        Wrap = "wrap",
        WrapReverse = "wrap-reverse",
    }
}

keyword_enum! {
    /// `justify-content` (and `justify-items` / `justify-self`, which reuse
    /// the alignment keywords that apply to them, and add the last five).
    JustifyContent {
        Normal = "normal",
        FlexStart = "flex-start",
        FlexEnd = "flex-end",
        Center = "center",
        SpaceBetween = "space-between",
        SpaceAround = "space-around",
        SpaceEvenly = "space-evenly",
        Stretch = "stretch",
        Start = "start",
        End = "end",
        Left = "left",
        Right = "right",
        /// `justify-self` only: the parent's `justify-items` (`normal`
        /// for an absolutely positioned box).
        Auto = "auto",
        /// `justify-items` and `justify-self` only.
        Baseline = "baseline",
        /// `justify-items` and `justify-self` only.
        LastBaseline = "last baseline",
        /// `justify-items` and `justify-self` only.
        SelfStart = "self-start",
        /// `justify-items` and `justify-self` only.
        SelfEnd = "self-end",
    }
}

impl JustifyContent {
    /// Whether this is one of the values only `justify-items` and
    /// `justify-self` take.
    pub fn is_self_only(self) -> bool {
        matches!(
            self,
            JustifyContent::Auto
                | JustifyContent::Baseline
                | JustifyContent::LastBaseline
                | JustifyContent::SelfStart
                | JustifyContent::SelfEnd
        )
    }
}

keyword_enum! {
    /// `align-items`, and `align-self` (where `Auto` means "the parent's
    /// `align-items`"; `align-items` itself is never `Auto`).
    AlignItems {
        Normal = "normal",
        Stretch = "stretch",
        FlexStart = "flex-start",
        FlexEnd = "flex-end",
        Center = "center",
        Baseline = "baseline",
        LastBaseline = "last baseline",
        Start = "start",
        End = "end",
        SelfStart = "self-start",
        SelfEnd = "self-end",
        Auto = "auto",
    }
}

keyword_enum! {
    /// `align-content`.
    AlignContent {
        Normal = "normal",
        FlexStart = "flex-start",
        FlexEnd = "flex-end",
        Center = "center",
        SpaceBetween = "space-between",
        SpaceAround = "space-around",
        SpaceEvenly = "space-evenly",
        Stretch = "stretch",
        Start = "start",
        End = "end",
        Baseline = "baseline",
    }
}

keyword_enum! {
    /// The generic font families.
    GenericFamily {
        Serif = "serif",
        SansSerif = "sans-serif",
        Monospace = "monospace",
        Cursive = "cursive",
        Fantasy = "fantasy",
        SystemUi = "system-ui",
        UiSerif = "ui-serif",
        UiSansSerif = "ui-sans-serif",
        UiMonospace = "ui-monospace",
        UiRounded = "ui-rounded",
        Math = "math",
        Emoji = "emoji",
        Fangsong = "fangsong",
    }
}

// ----- compound values -----

/// One entry of `font-family`.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum FontFamily {
    /// A family name as written (quotes removed, inner white space
    /// collapsed to single spaces).
    Named(Arc<str>),
    Generic(GenericFamily),
}

impl HashBits for FontFamily {
    fn hash_bits<H: Hasher>(&self, state: &mut H) {
        std::hash::Hash::hash(self, state);
    }
}

/// `line-height`.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum LineHeight {
    /// Chosen by the font.
    Normal,
    /// A multiple of the element's own font size. Children inherit the
    /// number, not the product.
    Number(f32),
    /// CSS pixels (a length, or a percentage of the font size, already
    /// multiplied out).
    Px(f32),
}

impl LineHeight {
    /// The line height in pixels for an element with this font size, or
    /// `None` for `normal`.
    pub fn resolve(self, font_size: f32) -> Option<f32> {
        match self {
            LineHeight::Normal => None,
            LineHeight::Number(number) => Some(number * font_size),
            LineHeight::Px(px) => Some(px),
        }
    }
}

impl HashBits for LineHeight {
    fn hash_bits<H: Hasher>(&self, state: &mut H) {
        match self {
            LineHeight::Normal => state.write_u8(0),
            LineHeight::Number(number) => {
                state.write_u8(1);
                number.hash_bits(state);
            }
            LineHeight::Px(px) => {
                state.write_u8(2);
                px.hash_bits(state);
            }
        }
    }
}

/// `vertical-align`.
#[derive(Clone, PartialEq, Debug)]
pub enum VerticalAlign {
    Baseline,
    Sub,
    Super,
    TextTop,
    TextBottom,
    Middle,
    Top,
    Bottom,
    /// Raise (positive) or lower the box by a length; a percentage refers
    /// to the element's line height.
    Offset(LengthPercentage),
}

impl HashBits for VerticalAlign {
    fn hash_bits<H: Hasher>(&self, state: &mut H) {
        match self {
            VerticalAlign::Baseline => state.write_u8(0),
            VerticalAlign::Sub => state.write_u8(1),
            VerticalAlign::Super => state.write_u8(2),
            VerticalAlign::TextTop => state.write_u8(3),
            VerticalAlign::TextBottom => state.write_u8(4),
            VerticalAlign::Middle => state.write_u8(5),
            VerticalAlign::Top => state.write_u8(6),
            VerticalAlign::Bottom => state.write_u8(7),
            VerticalAlign::Offset(offset) => {
                state.write_u8(8);
                offset.hash_bits(state);
            }
        }
    }
}

/// `z-index`.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum ZIndex {
    Auto,
    Index(i32),
}

impl HashBits for ZIndex {
    fn hash_bits<H: Hasher>(&self, state: &mut H) {
        std::hash::Hash::hash(self, state);
    }
}

/// `aspect-ratio`: `auto`, a ratio, or both (`auto 16 / 9`: the ratio is
/// the fallback for a replaced element without an intrinsic one).
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct AspectRatio {
    /// The `auto` keyword was given (it also is when nothing else is).
    pub auto: bool,
    /// Width divided by height.
    pub ratio: Option<f32>,
}

impl AspectRatio {
    pub const AUTO: AspectRatio = AspectRatio {
        auto: true,
        ratio: None,
    };
}

hash_struct!(AspectRatio { auto, ratio });

/// `row-gap` and `column-gap`.
#[derive(Clone, PartialEq, Debug)]
pub enum Gap {
    /// Zero in flex and grid containers.
    Normal,
    Length(LengthPercentage),
}

impl Gap {
    /// The gap in pixels (`normal` is zero).
    pub fn resolve(&self, basis: f32) -> f32 {
        match self {
            Gap::Normal => 0.0,
            Gap::Length(length) => length.resolve(basis),
        }
    }
}

impl HashBits for Gap {
    fn hash_bits<H: Hasher>(&self, state: &mut H) {
        match self {
            Gap::Normal => state.write_u8(0),
            Gap::Length(length) => {
                state.write_u8(1);
                length.hash_bits(state);
            }
        }
    }
}

/// `flex-basis`.
#[derive(Clone, PartialEq, Debug)]
pub enum FlexBasis {
    /// `content`: size by the content, ignoring `width`/`height`.
    Content,
    /// `auto` (use `width`/`height`) or a size.
    Size(Size),
}

impl HashBits for FlexBasis {
    fn hash_bits<H: Hasher>(&self, state: &mut H) {
        match self {
            FlexBasis::Content => state.write_u8(0),
            FlexBasis::Size(size) => {
                state.write_u8(1);
                size.hash_bits(state);
            }
        }
    }
}

/// One piece of generated content.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum ContentItem {
    /// Literal text; `attr()` has already been replaced by the attribute's
    /// value.
    Text(Arc<str>),
    /// `url(...)`: an image. The address is as written, or absolute when
    /// a base address was given (see [`SheetRef::with_base`](crate::SheetRef::with_base)).
    Image(Arc<str>),
    OpenQuote,
    CloseQuote,
    NoOpenQuote,
    NoCloseQuote,
    /// `counter(name, style)`.
    Counter {
        name: Arc<str>,
        style: ListStyleType,
    },
    /// `counters(name, separator, style)`.
    Counters {
        name: Arc<str>,
        separator: Arc<str>,
        style: ListStyleType,
    },
}

impl HashBits for ContentItem {
    fn hash_bits<H: Hasher>(&self, state: &mut H) {
        std::hash::Hash::hash(self, state);
    }
}

/// `content`.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum Content {
    /// The initial value. On `::before` and `::after` it computes to
    /// `None`, so it is only seen on elements.
    Normal,
    None,
    Items(Arc<[ContentItem]>),
}

impl HashBits for Content {
    fn hash_bits<H: Hasher>(&self, state: &mut H) {
        std::hash::Hash::hash(self, state);
    }
}

/// Direction of a `linear-gradient()`.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum GradientDirection {
    /// CSS bearing angle in degrees: `0deg` = `to top`, `90deg` = `to right`,
    /// `180deg` = `to bottom` (default), `270deg` = `to left`.
    Angle(f32),
    /// Diagonal corner keyword (`to top right`, etc.) whose angle depends on
    /// the box aspect ratio: `x` in `{-1, 1}` (left/right), `y` in `{-1, 1}`
    /// (top/bottom).
    ToCorner { x: i8, y: i8 },
}

impl HashBits for GradientDirection {
    fn hash_bits<H: Hasher>(&self, state: &mut H) {
        match self {
            GradientDirection::Angle(deg) => {
                state.write_u8(0);
                deg.hash_bits(state);
            }
            GradientDirection::ToCorner { x, y } => {
                state.write_u8(1);
                state.write_i8(*x);
                state.write_i8(*y);
            }
        }
    }
}

keyword_enum! {
    /// Ending shape of a `radial-gradient()`.
    RadialShape {
        Circle = "circle",
        Ellipse = "ellipse",
    }
}

keyword_enum! {
    /// Extent sizing keyword of a `radial-gradient()`.
    RadialExtent {
        ClosestSide = "closest-side",
        FarthestSide = "farthest-side",
        ClosestCorner = "closest-corner",
        FarthestCorner = "farthest-corner",
    }
}

/// Ending shape size of a `radial-gradient()`.
#[derive(Clone, PartialEq, Debug)]
pub enum RadialSize {
    Extent(RadialExtent),
    /// Explicit circle radius in CSS pixels (non-negative).
    CircleRadius(f32),
    /// Explicit ellipse semi-axes `(rx, ry)` (non-negative).
    EllipseRadii(LengthPercentage, LengthPercentage),
}

impl HashBits for RadialSize {
    fn hash_bits<H: Hasher>(&self, state: &mut H) {
        match self {
            RadialSize::Extent(extent) => {
                state.write_u8(0);
                extent.hash_bits(state);
            }
            RadialSize::CircleRadius(r) => {
                state.write_u8(1);
                r.hash_bits(state);
            }
            RadialSize::EllipseRadii(rx, ry) => {
                state.write_u8(2);
                rx.hash_bits(state);
                ry.hash_bits(state);
            }
        }
    }
}

/// One colour stop in a linear or radial gradient.
#[derive(Clone, PartialEq, Debug)]
pub struct ColorStop {
    pub color: Color,
    pub position: Option<LengthPercentage>,
}

hash_struct!(ColorStop { color, position });

/// Computed `linear-gradient()` or `repeating-linear-gradient()`.
#[derive(Clone, PartialEq, Debug)]
pub struct LinearGradient {
    pub direction: GradientDirection,
    pub stops: Box<[ColorStop]>,
    pub repeating: bool,
}

hash_struct!(LinearGradient {
    direction,
    stops,
    repeating
});

/// Computed `radial-gradient()` or `repeating-radial-gradient()`.
#[derive(Clone, PartialEq, Debug)]
pub struct RadialGradient {
    pub shape: RadialShape,
    pub size: RadialSize,
    pub position: BackgroundPosition,
    pub stops: Box<[ColorStop]>,
    pub repeating: bool,
}

hash_struct!(RadialGradient {
    shape,
    size,
    position,
    stops,
    repeating
});

/// A CSS gradient image (`linear-gradient` / `radial-gradient` and their
/// repeating counterparts).
#[derive(Clone, PartialEq, Debug)]
pub enum Gradient {
    Linear(LinearGradient),
    Radial(RadialGradient),
}

impl HashBits for Gradient {
    fn hash_bits<H: Hasher>(&self, state: &mut H) {
        match self {
            Gradient::Linear(g) => {
                state.write_u8(0);
                g.hash_bits(state);
            }
            Gradient::Radial(g) => {
                state.write_u8(1);
                g.hash_bits(state);
            }
        }
    }
}

/// `background-image`, first layer only, kept for the painter.
#[derive(Clone, PartialEq, Debug)]
pub enum BackgroundImage {
    None,
    /// `url(...)`. The address is as written, or absolute when a base
    /// address was given (see [`SheetRef::with_base`](crate::SheetRef::with_base)).
    Url(Arc<str>),
    /// A linear or radial gradient.
    Gradient(Arc<Gradient>),
    /// Another image function; not interpreted yet.
    Other,
}

impl HashBits for BackgroundImage {
    fn hash_bits<H: Hasher>(&self, state: &mut H) {
        match self {
            BackgroundImage::None => state.write_u8(0),
            BackgroundImage::Url(url) => {
                state.write_u8(1);
                url.hash_bits(state);
            }
            BackgroundImage::Gradient(grad) => {
                state.write_u8(2);
                grad.hash_bits(state);
            }
            BackgroundImage::Other => state.write_u8(3),
        }
    }
}

keyword_enum! {
    /// `background-origin` and `background-clip` box.
    BackgroundBox {
        BorderBox = "border-box",
        PaddingBox = "padding-box",
        ContentBox = "content-box",
    }
}

/// `background-size` (first layer).
#[derive(Clone, PartialEq, Debug)]
pub enum BackgroundSize {
    Cover,
    Contain,
    /// Explicit `(width, height)`. Initial value is `(auto, auto)`.
    Size(LengthPercentageAuto, LengthPercentageAuto),
}

impl BackgroundSize {
    /// The initial value: `auto auto`.
    pub const AUTO: BackgroundSize =
        BackgroundSize::Size(LengthPercentageAuto::Auto, LengthPercentageAuto::Auto);
}

impl HashBits for BackgroundSize {
    fn hash_bits<H: Hasher>(&self, state: &mut H) {
        match self {
            BackgroundSize::Cover => state.write_u8(0),
            BackgroundSize::Contain => state.write_u8(1),
            BackgroundSize::Size(w, h) => {
                state.write_u8(2);
                w.hash_bits(state);
                h.hash_bits(state);
            }
        }
    }
}

/// One shadow entry in `box-shadow`.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct BoxShadow {
    pub offset_x: f32,
    pub offset_y: f32,
    pub blur: f32,
    pub spread: f32,
    pub color: Color,
    pub inset: bool,
}

hash_struct!(BoxShadow {
    offset_x,
    offset_y,
    blur,
    spread,
    color,
    inset
});

/// `box-shadow`: empty (`None`) for `none`.
#[derive(Clone, PartialEq, Debug, Default)]
pub struct BoxShadowList(Option<Arc<[BoxShadow]>>);

impl BoxShadowList {
    pub const NONE: BoxShadowList = BoxShadowList(None);

    pub fn new(shadows: Vec<BoxShadow>) -> BoxShadowList {
        if shadows.is_empty() {
            BoxShadowList(None)
        } else {
            BoxShadowList(Some(Arc::from(shadows)))
        }
    }

    pub fn as_slice(&self) -> &[BoxShadow] {
        match &self.0 {
            Some(list) => list,
            None => &[],
        }
    }

    pub fn is_empty(&self) -> bool {
        self.as_slice().is_empty()
    }

    pub(crate) fn allocation(&self) -> Option<&Arc<[BoxShadow]>> {
        self.0.as_ref()
    }
}

impl std::ops::Deref for BoxShadowList {
    type Target = [BoxShadow];

    fn deref(&self) -> &[BoxShadow] {
        self.as_slice()
    }
}

impl HashBits for BoxShadowList {
    fn hash_bits<H: Hasher>(&self, state: &mut H) {
        self.as_slice().hash_bits(state);
    }
}

/// One 2D transform function in `transform`.
#[derive(Clone, PartialEq, Debug)]
pub enum TransformOp {
    Translate(LengthPercentage, LengthPercentage),
    Scale(f32, f32),
    /// Clockwise rotation angle in radians.
    Rotate(f32),
    /// Skew angles `(ax, ay)` in radians.
    Skew(f32, f32),
    /// 2D affine matrix `[a, b, c, d, e, f]`.
    Matrix([f32; 6]),
}

impl HashBits for TransformOp {
    fn hash_bits<H: Hasher>(&self, state: &mut H) {
        match self {
            TransformOp::Translate(x, y) => {
                state.write_u8(0);
                x.hash_bits(state);
                y.hash_bits(state);
            }
            TransformOp::Scale(sx, sy) => {
                state.write_u8(1);
                sx.hash_bits(state);
                sy.hash_bits(state);
            }
            TransformOp::Rotate(rad) => {
                state.write_u8(2);
                rad.hash_bits(state);
            }
            TransformOp::Skew(ax, ay) => {
                state.write_u8(3);
                ax.hash_bits(state);
                ay.hash_bits(state);
            }
            TransformOp::Matrix(m) => {
                state.write_u8(4);
                m[..].hash_bits(state);
            }
        }
    }
}

/// `transform`: `None` for `none`.
#[derive(Clone, PartialEq, Debug, Default)]
pub struct TransformList(Option<Arc<[TransformOp]>>);

impl TransformList {
    pub const NONE: TransformList = TransformList(None);

    pub fn new(ops: Vec<TransformOp>) -> TransformList {
        if ops.is_empty() {
            TransformList(None)
        } else {
            TransformList(Some(Arc::from(ops)))
        }
    }

    pub fn is_none(&self) -> bool {
        self.as_slice().is_empty()
    }

    pub fn as_slice(&self) -> &[TransformOp] {
        match &self.0 {
            Some(list) => list,
            None => &[],
        }
    }

    pub(crate) fn allocation(&self) -> Option<&Arc<[TransformOp]>> {
        self.0.as_ref()
    }
}

impl std::ops::Deref for TransformList {
    type Target = [TransformOp];

    fn deref(&self) -> &[TransformOp] {
        self.as_slice()
    }
}

impl HashBits for TransformList {
    fn hash_bits<H: Hasher>(&self, state: &mut H) {
        self.as_slice().hash_bits(state);
    }
}

/// `transform-origin`. Percentages refer to the element's border box width
/// and height; the initial value is `50% 50%`.
#[derive(Clone, PartialEq, Debug)]
pub struct TransformOrigin {
    pub x: LengthPercentage,
    pub y: LengthPercentage,
}

impl TransformOrigin {
    pub const INITIAL: TransformOrigin = TransformOrigin {
        x: LengthPercentage::Percent(50.0),
        y: LengthPercentage::Percent(50.0),
    };
}

hash_struct!(TransformOrigin { x, y });

/// `list-style-image`.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum ListStyleImage {
    None,
    /// `url(...)`. The address is as written, or absolute when a base
    /// address was given (see [`SheetRef::with_base`](crate::SheetRef::with_base)).
    Url(Arc<str>),
}

impl HashBits for ListStyleImage {
    fn hash_bits<H: Hasher>(&self, state: &mut H) {
        std::hash::Hash::hash(self, state);
    }
}

keyword_enum! {
    /// `background-repeat` (first layer). The two-value forms of CSS
    /// Backgrounds 3 compute to these four; `space` and `round` tile as
    /// `repeat`.
    BackgroundRepeat {
        Repeat = "repeat",
        RepeatX = "repeat-x",
        RepeatY = "repeat-y",
        NoRepeat = "no-repeat",
    }
}

impl BackgroundRepeat {
    /// True if the image is tiled horizontally.
    pub fn repeats_x(self) -> bool {
        matches!(self, BackgroundRepeat::Repeat | BackgroundRepeat::RepeatX)
    }

    /// True if the image is tiled vertically.
    pub fn repeats_y(self) -> bool {
        matches!(self, BackgroundRepeat::Repeat | BackgroundRepeat::RepeatY)
    }
}

keyword_enum! {
    /// `background-attachment` (first layer). `Local` is from CSS
    /// Backgrounds 3.
    BackgroundAttachment {
        Scroll = "scroll",
        Fixed = "fixed",
        Local = "local",
    }
}

/// `background-position` (first layer): where the image's own point at
/// the same percentage is placed in the background positioning area.
/// Keywords are percentages (`left` and `top` 0%, `center` 50%, `right`
/// and `bottom` 100%); an offset from the right or bottom edge
/// (`right 10px`) is a `calc()` of 100% minus the offset.
///
/// A percentage refers to the size of the positioning area *minus the
/// size of the image* (CSS 2.1 section 14.2.1): resolve it with
/// [`LengthPercentage::resolve`] against that difference.
#[derive(Clone, PartialEq, Debug)]
pub struct BackgroundPosition {
    /// The horizontal position.
    pub x: LengthPercentage,
    /// The vertical position.
    pub y: LengthPercentage,
}

impl BackgroundPosition {
    /// The initial value, `0% 0%`: the top left corner.
    pub const INITIAL: BackgroundPosition = BackgroundPosition {
        x: LengthPercentage::Percent(0.0),
        y: LengthPercentage::Percent(0.0),
    };
}

hash_struct!(BackgroundPosition { x, y });

impl BackgroundPosition {
    /// `50% 50%`: the initial `object-position`.
    pub const CENTER: BackgroundPosition = BackgroundPosition {
        x: LengthPercentage::Percent(50.0),
        y: LengthPercentage::Percent(50.0),
    };
}

/// The four edges of `clip: rect(top, right, bottom, left)`, in pixels
/// from the top left corner of the element's border box (so `right` and
/// `bottom` are positions, not insets). `None` is `auto`: the border
/// box's own edge.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct ClipRect {
    pub top: Option<f32>,
    pub right: Option<f32>,
    pub bottom: Option<f32>,
    pub left: Option<f32>,
}

hash_struct!(ClipRect {
    top,
    right,
    bottom,
    left
});

/// `clip`. It applies to absolutely positioned elements only (CSS 2.1
/// section 11.1.2); the style keeps the value whatever the position.
#[derive(Clone, PartialEq, Debug)]
pub enum Clip {
    /// No clipping.
    Auto,
    Rect(Box<ClipRect>),
}

impl Clip {
    /// The rectangle, unless the value is `auto`.
    pub fn rect(&self) -> Option<&ClipRect> {
        match self {
            Clip::Auto => None,
            Clip::Rect(rect) => Some(rect),
        }
    }
}

impl HashBits for Clip {
    fn hash_bits<H: Hasher>(&self, state: &mut H) {
        match self {
            Clip::Auto => state.write_u8(0),
            Clip::Rect(rect) => {
                state.write_u8(1);
                rect.hash_bits(state);
            }
        }
    }
}

/// One entry of `counter-reset`, `counter-increment` or `counter-set`: a
/// counter and the integer written after it, or the default when none was
/// (0 for `counter-reset` and `counter-set`, 1 for `counter-increment`).
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct CounterValue {
    /// The counter's name, case-sensitive.
    pub name: Arc<str>,
    pub value: i32,
}

/// The computed value of `counter-reset`, `counter-increment` or
/// `counter-set`: the counters in the order written, empty for `none`.
/// A name can occur more than once; apply the entries in order.
///
/// Reads as a slice: `for entry in style.paint.counter_reset.iter()`.
#[derive(Clone, PartialEq, Eq, Hash, Debug, Default)]
pub struct CounterList(Option<Arc<Box<[CounterValue]>>>);

impl CounterList {
    /// `none`.
    pub const NONE: CounterList = CounterList(None);

    /// A list of these entries.
    pub fn new(entries: Vec<CounterValue>) -> CounterList {
        if entries.is_empty() {
            CounterList(None)
        } else {
            CounterList(Some(Arc::new(entries.into_boxed_slice())))
        }
    }

    /// The entries; empty for `none`.
    pub fn as_slice(&self) -> &[CounterValue] {
        match &self.0 {
            Some(entries) => entries,
            None => &[],
        }
    }

    /// Where the list is in memory, to count a shared list once.
    pub(crate) fn address(&self) -> Option<usize> {
        self.0.as_ref().map(|entries| Arc::as_ptr(entries) as usize)
    }
}

impl std::ops::Deref for CounterList {
    type Target = [CounterValue];

    fn deref(&self) -> &[CounterValue] {
        self.as_slice()
    }
}

impl HashBits for CounterList {
    fn hash_bits<H: Hasher>(&self, state: &mut H) {
        std::hash::Hash::hash(self.as_slice(), state);
    }
}

/// `quotes`: the quotation marks `open-quote` and `close-quote` stand
/// for, outermost level first.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum Quotes {
    /// `none`: the quote items of `content` produce no text (the nesting
    /// depth still changes).
    None,
    /// Pairs of opening and closing marks, never empty. A nesting level
    /// beyond the last pair uses the last pair.
    Pairs(Arc<[(Arc<str>, Arc<str>)]>),
}

impl Quotes {
    /// The marks browsers use for English, which is the initial value and
    /// what `auto` computes to: “ ” outside, ‘ ’ inside.
    pub fn english() -> Quotes {
        Quotes::Pairs(Arc::from([
            (Arc::from("\u{201c}"), Arc::from("\u{201d}")),
            (Arc::from("\u{2018}"), Arc::from("\u{2019}")),
        ]))
    }

    fn pair(&self, depth: usize) -> Option<&(Arc<str>, Arc<str>)> {
        match self {
            Quotes::None => None,
            Quotes::Pairs(pairs) => pairs.get(depth).or(pairs.last()),
        }
    }

    /// The opening mark at nesting `depth` (0 for the outermost quote);
    /// empty for `none`.
    pub fn open(&self, depth: usize) -> &str {
        self.pair(depth).map_or("", |pair| &pair.0)
    }

    /// The closing mark at nesting `depth` (0 for the outermost quote);
    /// empty for `none`.
    pub fn close(&self, depth: usize) -> &str {
        self.pair(depth).map_or("", |pair| &pair.1)
    }
}

impl HashBits for Quotes {
    fn hash_bits<H: Hasher>(&self, state: &mut H) {
        std::hash::Hash::hash(self, state);
    }
}

keyword_enum! {
    /// `page-break-before` and `page-break-after`. Parsed and kept;
    /// nothing paginates yet.
    PageBreak {
        Auto = "auto",
        Always = "always",
        Avoid = "avoid",
        Left = "left",
        Right = "right",
    }
}

// ----- CSS Containment -----

/// `contain` (CSS Containment 2 §2): which containments the element asks
/// for, as bits. `strict` and `content` are kept as the bits they stand for.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub struct Containment(pub u8);

impl Containment {
    /// `none`.
    pub const NONE: Containment = Containment(0);
    /// `size`.
    pub const SIZE: u8 = 1;
    /// `inline-size`.
    pub const INLINE_SIZE: u8 = 2;
    /// `layout`.
    pub const LAYOUT: u8 = 4;
    /// `style`.
    pub const STYLE: u8 = 8;
    /// `paint`.
    pub const PAINT: u8 = 16;

    /// Has every containment of `bits`.
    pub fn has(self, bits: u8) -> bool {
        self.0 & bits == bits
    }

    /// Layout or paint containment: the element establishes an independent
    /// formatting context (§3.2, §3.3), and the body's `writing-mode`,
    /// `direction` and `overflow` do not propagate past it.
    pub fn is_independent(self) -> bool {
        self.0 & (Containment::LAYOUT | Containment::PAINT) != 0
    }
}

hash_bits_via_hash!(Containment);

keyword_enum! {
    /// `container-type` (CSS Containment 3 §6.1). `size` and `inline-size`
    /// apply size (or inline-size), layout and style containment.
    ContainerType {
        Normal = "normal",
        Size = "size",
        InlineSize = "inline-size",
    }
}

keyword_enum! {
    /// `page-break-inside`. Parsed and kept; nothing paginates yet.
    PageBreakInside {
        Auto = "auto",
        Avoid = "avoid",
    }
}

// ----- CSS Grid Level 1 -----

/// Maximum repetition count kept for `repeat(N, ...)` so hostile stylesheets
/// cannot exhaust memory.
pub const MAX_GRID_REPEAT: u32 = 10_000;

/// One sizing bound of a CSS Grid track (`<track-breadth>`).
#[derive(Clone, PartialEq, Debug)]
pub enum TrackBreadth {
    /// `<length-percentage>` (non-negative).
    Length(LengthPercentage),
    /// `<flex>` (`fr` unit, non-negative).
    Fr(f32),
    /// `min-content`.
    MinContent,
    /// `max-content`.
    MaxContent,
    /// `auto`.
    Auto,
}

impl HashBits for TrackBreadth {
    fn hash_bits<H: Hasher>(&self, state: &mut H) {
        match self {
            TrackBreadth::Length(lp) => {
                state.write_u8(0);
                lp.hash_bits(state);
            }
            TrackBreadth::Fr(fr) => {
                state.write_u8(1);
                fr.hash_bits(state);
            }
            TrackBreadth::MinContent => state.write_u8(2),
            TrackBreadth::MaxContent => state.write_u8(3),
            TrackBreadth::Auto => state.write_u8(4),
        }
    }
}

/// The size specification of a single CSS Grid track (`<track-size>`).
#[derive(Clone, PartialEq, Debug)]
pub enum TrackSize {
    Breadth(TrackBreadth),
    /// `minmax(min, max)`. `min` is never `TrackBreadth::Fr`.
    MinMax(TrackBreadth, TrackBreadth),
    /// `fit-content(<length-percentage>)`.
    FitContent(LengthPercentage),
}

impl TrackSize {
    /// The initial track size: `auto`.
    pub const AUTO: TrackSize = TrackSize::Breadth(TrackBreadth::Auto);

    /// True if this track size satisfies CSS Grid `<fixed-size>` (valid inside
    /// `repeat(auto-fill | auto-fit, ...)`).
    pub fn is_fixed(&self) -> bool {
        matches!(
            self,
            TrackSize::Breadth(TrackBreadth::Length(_))
                | TrackSize::MinMax(TrackBreadth::Length(_), _)
                | TrackSize::MinMax(_, TrackBreadth::Length(_))
        )
    }
}

impl HashBits for TrackSize {
    fn hash_bits<H: Hasher>(&self, state: &mut H) {
        match self {
            TrackSize::Breadth(b) => {
                state.write_u8(0);
                b.hash_bits(state);
            }
            TrackSize::MinMax(min, max) => {
                state.write_u8(1);
                min.hash_bits(state);
                max.hash_bits(state);
            }
            TrackSize::FitContent(lp) => {
                state.write_u8(2);
                lp.hash_bits(state);
            }
        }
    }
}

/// Repetition kind in `repeat(...)`.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum RepeatCount {
    /// `repeat(N, ...)` (`1..=MAX_GRID_REPEAT`).
    Count(u32),
    /// `repeat(auto-fill, ...)`.
    AutoFill,
    /// `repeat(auto-fit, ...)`.
    AutoFit,
}

impl HashBits for RepeatCount {
    fn hash_bits<H: Hasher>(&self, state: &mut H) {
        std::hash::Hash::hash(self, state);
    }
}

/// A `repeat(...)` track list segment.
#[derive(Clone, PartialEq, Debug)]
pub struct TrackRepeat {
    pub count: RepeatCount,
    pub tracks: Box<[TrackSize]>,
    /// Line names: length is `tracks.len() + 1` (before each track and after
    /// the last track in one repetition).
    pub line_names: Box<[Box<[Arc<str>]>]>,
}

hash_struct!(TrackRepeat {
    count,
    tracks,
    line_names
});

/// One entry in a grid track list: either a single track or a `repeat(...)`.
#[derive(Clone, PartialEq, Debug)]
pub enum TrackListItem {
    Track(TrackSize),
    Repeat(TrackRepeat),
}

impl HashBits for TrackListItem {
    fn hash_bits<H: Hasher>(&self, state: &mut H) {
        match self {
            TrackListItem::Track(size) => {
                state.write_u8(0);
                size.hash_bits(state);
            }
            TrackListItem::Repeat(rep) => {
                state.write_u8(1);
                rep.hash_bits(state);
            }
        }
    }
}

/// Explicit track list (`grid-template-columns` or `grid-template-rows`).
#[derive(Clone, PartialEq, Debug)]
pub struct GridTrackTemplate {
    pub items: Box<[TrackListItem]>,
    /// Line names between items: length is `items.len() + 1`.
    /// `line_names[i]` precedes `items[i]`; `line_names[items.len()]` trails
    /// the last item.
    pub line_names: Box<[Box<[Arc<str>]>]>,
}

hash_struct!(GridTrackTemplate { items, line_names });

/// Lists of line names, one per line.
pub type LineNameLists = Box<[Box<[Arc<str>]>]>;

/// `subgrid <line-name-list>?` (CSS Grid Level 2 §9): the line names a
/// subgrid gives its lines, in order, `repeat(N, ...)` expanded.
#[derive(Clone, PartialEq, Debug, Default)]
pub struct SubgridNames {
    /// One list of names per line, from the first line on.
    pub names: LineNameLists,
    /// `repeat(auto-fill, ...)`: the index in `names` it stands at and the
    /// lists it repeats (as often as whole repetitions fit the lines left).
    pub fill: Option<(u32, LineNameLists)>,
}

impl SubgridNames {
    /// The names of each of the `lines` lines of a subgrid (CSS Grid 2 §9:
    /// names past the last line are ignored; `auto-fill` repeats its lists
    /// in whole repetitions over the lines the other lists leave).
    pub fn expand(&self, lines: usize) -> Vec<Vec<Arc<str>>> {
        let mut out: Vec<Vec<Arc<str>>> = Vec::with_capacity(lines);
        let mut push = |names: &[Arc<str>]| {
            if out.len() < lines {
                out.push(names.to_vec());
            }
        };
        match &self.fill {
            Some((at, unit)) if !unit.is_empty() => {
                let at = (*at as usize).min(self.names.len());
                let reps = lines.saturating_sub(self.names.len()) / unit.len();
                for names in &self.names[..at] {
                    push(names);
                }
                for _ in 0..reps {
                    for names in unit.iter() {
                        push(names);
                    }
                }
                for names in &self.names[at..] {
                    push(names);
                }
            }
            _ => {
                for names in self.names.iter() {
                    push(names);
                }
            }
        }
        out.resize(lines, Vec::new());
        out
    }
}

impl HashBits for SubgridNames {
    fn hash_bits<H: Hasher>(&self, state: &mut H) {
        self.names.hash_bits(state);
        match &self.fill {
            None => state.write_u8(0),
            Some((at, unit)) => {
                state.write_u8(1);
                state.write_u32(*at);
                unit.hash_bits(state);
            }
        }
    }
}

/// `grid-template-columns` and `grid-template-rows`.
#[derive(Clone, PartialEq, Debug, Default)]
pub enum GridTrackList {
    #[default]
    None,
    Tracks(Arc<GridTrackTemplate>),
    /// `subgrid` (CSS Grid Level 2 §9), with the names it gives its lines.
    Subgrid(Arc<SubgridNames>),
}

impl GridTrackList {
    pub fn is_none(&self) -> bool {
        matches!(self, GridTrackList::None)
    }

    pub fn template(&self) -> Option<&GridTrackTemplate> {
        match self {
            GridTrackList::None | GridTrackList::Subgrid(_) => None,
            GridTrackList::Tracks(t) => Some(t),
        }
    }

    /// The line names of a `subgrid` value.
    pub fn subgrid(&self) -> Option<&SubgridNames> {
        match self {
            GridTrackList::Subgrid(names) => Some(names),
            _ => None,
        }
    }
}

impl HashBits for GridTrackList {
    fn hash_bits<H: Hasher>(&self, state: &mut H) {
        match self {
            GridTrackList::None => state.write_u8(0),
            GridTrackList::Tracks(t) => {
                state.write_u8(1);
                t.hash_bits(state);
            }
            GridTrackList::Subgrid(names) => {
                state.write_u8(2);
                names.hash_bits(state);
            }
        }
    }
}

/// `grid-auto-columns` and `grid-auto-rows`: cycling track sizes for implicit
/// tracks. `None` stands for the initial single `auto` track.
#[derive(Clone, PartialEq, Debug, Default)]
pub struct GridAutoTracks(Option<Arc<[TrackSize]>>);

impl GridAutoTracks {
    /// Initial value: a single `auto` track.
    pub const AUTO: GridAutoTracks = GridAutoTracks(None);

    pub fn new(tracks: Vec<TrackSize>) -> GridAutoTracks {
        if tracks.is_empty() || tracks.as_slice() == [TrackSize::AUTO] {
            GridAutoTracks(None)
        } else {
            GridAutoTracks(Some(Arc::from(tracks)))
        }
    }

    pub fn as_slice(&self) -> &[TrackSize] {
        static SINGLE_AUTO: [TrackSize; 1] = [TrackSize::AUTO];
        match &self.0 {
            Some(list) => list,
            None => &SINGLE_AUTO,
        }
    }

    pub(crate) fn allocation(&self) -> Option<&Arc<[TrackSize]>> {
        self.0.as_ref()
    }
}

impl HashBits for GridAutoTracks {
    fn hash_bits<H: Hasher>(&self, state: &mut H) {
        self.as_slice().hash_bits(state);
    }
}

/// One named rectangular area from `grid-template-areas` (0-based track
/// indices, half-open `start..end`).
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct GridArea {
    pub name: Arc<str>,
    pub row_start: u32,
    pub row_end: u32,
    pub col_start: u32,
    pub col_end: u32,
}

impl HashBits for GridArea {
    fn hash_bits<H: Hasher>(&self, state: &mut H) {
        std::hash::Hash::hash(self, state);
    }
}

/// Validated `grid-template-areas` grid dimensions and named areas.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct GridAreasData {
    pub rows: u32,
    pub cols: u32,
    pub areas: Box<[GridArea]>,
}

impl HashBits for GridAreasData {
    fn hash_bits<H: Hasher>(&self, state: &mut H) {
        std::hash::Hash::hash(self, state);
    }
}

/// `grid-template-areas`.
#[derive(Clone, PartialEq, Eq, Hash, Debug, Default)]
pub enum GridTemplateAreas {
    #[default]
    None,
    Areas(Arc<GridAreasData>),
}

impl GridTemplateAreas {
    pub fn data(&self) -> Option<&GridAreasData> {
        match self {
            GridTemplateAreas::None => None,
            GridTemplateAreas::Areas(a) => Some(a),
        }
    }
}

impl HashBits for GridTemplateAreas {
    fn hash_bits<H: Hasher>(&self, state: &mut H) {
        std::hash::Hash::hash(self, state);
    }
}

/// `grid-auto-flow`.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
#[repr(u8)]
pub enum GridAutoFlow {
    #[default]
    Row = 0,
    Column = 1,
    RowDense = 2,
    ColumnDense = 3,
}

impl GridAutoFlow {
    pub fn is_column(self) -> bool {
        matches!(self, GridAutoFlow::Column | GridAutoFlow::ColumnDense)
    }

    pub fn is_dense(self) -> bool {
        matches!(self, GridAutoFlow::RowDense | GridAutoFlow::ColumnDense)
    }

    pub(crate) fn from_index(index: u8) -> GridAutoFlow {
        match index {
            1 => GridAutoFlow::Column,
            2 => GridAutoFlow::RowDense,
            3 => GridAutoFlow::ColumnDense,
            _ => GridAutoFlow::Row,
        }
    }
}

impl HashBits for GridAutoFlow {
    fn hash_bits<H: Hasher>(&self, state: &mut H) {
        state.write_u8(*self as u8);
    }
}

/// A grid line placement value (`grid-column-start`, `grid-column-end`,
/// `grid-row-start`, `grid-row-end`).
#[derive(Clone, PartialEq, Eq, Hash, Debug, Default)]
pub enum GridLine {
    #[default]
    Auto,
    /// Bare `<custom-ident>` (checks `<name>-start`/`<name>-end` first, else
    /// 1st line named `<name>`).
    Area(Arc<str>),
    /// Non-zero `<integer>` with optional `<custom-ident>`.
    Line {
        index: i32,
        name: Option<Arc<str>>,
    },
    /// `span <positive-integer>` (`count >= 1`) with optional `<custom-ident>`.
    Span {
        count: u32,
        name: Option<Arc<str>>,
    },
}

impl GridLine {
    pub fn is_auto(&self) -> bool {
        matches!(self, GridLine::Auto)
    }
}

impl HashBits for GridLine {
    fn hash_bits<H: Hasher>(&self, state: &mut H) {
        std::hash::Hash::hash(self, state);
    }
}

/// One filter function of CSS `filter` (CSS Filter Effects 1).
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum FilterFunction {
    /// `blur(<length>)`: Gaussian blur radius in CSS pixels (`>= 0`).
    Blur(f32),
    /// `brightness(<number-percentage>)`: multiplier (`>= 0`; `1.0` unchanged).
    Brightness(f32),
    /// `contrast(<number-percentage>)`: multiplier (`>= 0`; `1.0` unchanged).
    Contrast(f32),
    /// `grayscale(<number-percentage>)`: amount in `[0.0, 1.0]`.
    Grayscale(f32),
    /// `hue-rotate(<angle>)`: rotation in degrees.
    HueRotate(f32),
    /// `invert(<number-percentage>)`: amount in `[0.0, 1.0]`.
    Invert(f32),
    /// `opacity(<number-percentage>)`: amount in `[0.0, 1.0]`.
    Opacity(f32),
    /// `saturate(<number-percentage>)`: multiplier (`>= 0`; `1.0` unchanged).
    Saturate(f32),
    /// `sepia(<number-percentage>)`: amount in `[0.0, 1.0]`.
    Sepia(f32),
    /// `drop-shadow(<offset-x> <offset-y> <blur-radius>? <color>?)`.
    DropShadow {
        dx: f32,
        dy: f32,
        blur: f32,
        color: Color,
    },
}

impl HashBits for FilterFunction {
    fn hash_bits<H: Hasher>(&self, state: &mut H) {
        match self {
            FilterFunction::Blur(r) => {
                state.write_u8(0);
                r.hash_bits(state);
            }
            FilterFunction::Brightness(v) => {
                state.write_u8(1);
                v.hash_bits(state);
            }
            FilterFunction::Contrast(v) => {
                state.write_u8(2);
                v.hash_bits(state);
            }
            FilterFunction::Grayscale(v) => {
                state.write_u8(3);
                v.hash_bits(state);
            }
            FilterFunction::HueRotate(deg) => {
                state.write_u8(4);
                deg.hash_bits(state);
            }
            FilterFunction::Invert(v) => {
                state.write_u8(5);
                v.hash_bits(state);
            }
            FilterFunction::Opacity(v) => {
                state.write_u8(6);
                v.hash_bits(state);
            }
            FilterFunction::Saturate(v) => {
                state.write_u8(7);
                v.hash_bits(state);
            }
            FilterFunction::Sepia(v) => {
                state.write_u8(8);
                v.hash_bits(state);
            }
            FilterFunction::DropShadow {
                dx,
                dy,
                blur,
                color,
            } => {
                state.write_u8(9);
                dx.hash_bits(state);
                dy.hash_bits(state);
                blur.hash_bits(state);
                color.hash_bits(state);
            }
        }
    }
}

/// `filter`: `none` (empty) or an ordered list of [`FilterFunction`]s.
#[derive(Clone, PartialEq, Debug, Default)]
pub struct FilterList(Option<Arc<[FilterFunction]>>);

impl FilterList {
    pub const NONE: FilterList = FilterList(None);

    pub fn new(ops: Vec<FilterFunction>) -> FilterList {
        if ops.is_empty() {
            FilterList(None)
        } else {
            FilterList(Some(Arc::from(ops)))
        }
    }

    pub fn is_none(&self) -> bool {
        self.0.is_none()
    }

    pub fn as_slice(&self) -> &[FilterFunction] {
        match &self.0 {
            Some(list) => list,
            None => &[],
        }
    }

    pub(crate) fn allocation(&self) -> Option<&Arc<[FilterFunction]>> {
        self.0.as_ref()
    }
}

impl std::ops::Deref for FilterList {
    type Target = [FilterFunction];

    fn deref(&self) -> &[FilterFunction] {
        self.as_slice()
    }
}

impl HashBits for FilterList {
    fn hash_bits<H: Hasher>(&self, state: &mut H) {
        self.as_slice().hash_bits(state);
    }
}

/// Fill rule of `clip-path: polygon(...)`.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
#[repr(u8)]
pub enum ClipFillRule {
    #[default]
    NonZero = 0,
    EvenOdd = 1,
}

impl HashBits for ClipFillRule {
    fn hash_bits<H: Hasher>(&self, state: &mut H) {
        state.write_u8(*self as u8);
    }
}

/// Shape radius for `circle()` and `ellipse()` in `clip-path`.
#[derive(Clone, PartialEq, Debug, Default)]
pub enum ClipRadius {
    #[default]
    ClosestSide,
    FarthestSide,
    Length(LengthPercentage),
}

impl HashBits for ClipRadius {
    fn hash_bits<H: Hasher>(&self, state: &mut H) {
        match self {
            ClipRadius::ClosestSide => state.write_u8(0),
            ClipRadius::FarthestSide => state.write_u8(1),
            ClipRadius::Length(lp) => {
                state.write_u8(2);
                lp.hash_bits(state);
            }
        }
    }
}

/// A `<basic-shape>` for `clip-path` (CSS Shapes 1 / CSS Masking 1).
#[derive(Clone, PartialEq, Debug)]
pub enum BasicShape {
    Inset {
        top: LengthPercentage,
        right: LengthPercentage,
        bottom: LengthPercentage,
        left: LengthPercentage,
        round: Option<[crate::computed::CornerRadius; 4]>,
    },
    Circle {
        radius: ClipRadius,
        cx: LengthPercentage,
        cy: LengthPercentage,
    },
    Ellipse {
        rx: ClipRadius,
        ry: ClipRadius,
        cx: LengthPercentage,
        cy: LengthPercentage,
    },
    Polygon {
        fill_rule: ClipFillRule,
        points: Box<[(LengthPercentage, LengthPercentage)]>,
    },
}

impl HashBits for BasicShape {
    fn hash_bits<H: Hasher>(&self, state: &mut H) {
        match self {
            BasicShape::Inset {
                top,
                right,
                bottom,
                left,
                round,
            } => {
                state.write_u8(0);
                top.hash_bits(state);
                right.hash_bits(state);
                bottom.hash_bits(state);
                left.hash_bits(state);
                match round {
                    None => state.write_u8(0),
                    Some(corners) => {
                        state.write_u8(1);
                        for corner in corners {
                            corner.hash_bits(state);
                        }
                    }
                }
            }
            BasicShape::Circle { radius, cx, cy } => {
                state.write_u8(1);
                radius.hash_bits(state);
                cx.hash_bits(state);
                cy.hash_bits(state);
            }
            BasicShape::Ellipse { rx, ry, cx, cy } => {
                state.write_u8(2);
                rx.hash_bits(state);
                ry.hash_bits(state);
                cx.hash_bits(state);
                cy.hash_bits(state);
            }
            BasicShape::Polygon { fill_rule, points } => {
                state.write_u8(3);
                fill_rule.hash_bits(state);
                state.write_usize(points.len());
                for (x, y) in points.iter() {
                    x.hash_bits(state);
                    y.hash_bits(state);
                }
            }
        }
    }
}

/// `clip-path`: `none` or a [`BasicShape`].
#[derive(Clone, PartialEq, Debug, Default)]
pub enum ClipPath {
    #[default]
    None,
    Shape(Box<BasicShape>),
}

impl ClipPath {
    pub fn is_none(&self) -> bool {
        matches!(self, ClipPath::None)
    }

    pub fn shape(&self) -> Option<&BasicShape> {
        match self {
            ClipPath::None => None,
            ClipPath::Shape(shape) => Some(shape),
        }
    }
}

impl HashBits for ClipPath {
    fn hash_bits<H: Hasher>(&self, state: &mut H) {
        match self {
            ClipPath::None => state.write_u8(0),
            ClipPath::Shape(shape) => {
                state.write_u8(1);
                shape.hash_bits(state);
            }
        }
    }
}

/// Makes a float safe to store: finite, and never negative zero.
pub(crate) fn clean(value: f32) -> f32 {
    if value.is_finite() {
        // Adding positive zero turns -0.0 into +0.0.
        value.clamp(-MAX_LENGTH, MAX_LENGTH) + 0.0
    } else if value == f32::INFINITY {
        MAX_LENGTH
    } else if value == f32::NEG_INFINITY {
        -MAX_LENGTH
    } else {
        0.0
    }
}

/// Lengths are clamped to this many pixels, as browsers do, so that layout
/// arithmetic cannot overflow.
pub(crate) const MAX_LENGTH: f32 = 33_554_428.0;
