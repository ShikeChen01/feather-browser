//! The one place that reads style values which `feather-style` is still
//! growing (counters, quotes, background placement, `clip`). Everything
//! else in the crate asks here, so that a value arriving in the style
//! crate is wired up in one spot.

use feather_style::ComputedStyle;

/// `counter-reset` of a style: names and values.
pub(crate) fn counter_resets(_style: &ComputedStyle) -> &[(std::sync::Arc<str>, i32)] {
    &[]
}

/// `counter-increment` of a style: names and amounts.
pub(crate) fn counter_increments(_style: &ComputedStyle) -> &[(std::sync::Arc<str>, i32)] {
    &[]
}

/// The quotation marks of a style for a nesting depth (0 is the
/// outermost): opening and closing.
pub(crate) fn quotes(_style: &ComputedStyle, depth: usize) -> (&'static str, &'static str) {
    if depth == 0 {
        ("\u{201C}", "\u{201D}")
    } else {
        ("\u{2018}", "\u{2019}")
    }
}

/// How a background picture is laid over its box.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct BackgroundPlacement {
    pub repeat_x: bool,
    pub repeat_y: bool,
    /// Horizontal position: a fraction of the free space (0 to 1) plus
    /// pixels.
    pub x: (f32, f32),
    pub y: (f32, f32),
    /// `background-attachment: fixed`.
    pub fixed: bool,
}

/// `background-repeat`, `background-position` and `background-attachment`
/// of a style.
pub(crate) fn background_placement(_style: &ComputedStyle) -> BackgroundPlacement {
    BackgroundPlacement {
        repeat_x: true,
        repeat_y: true,
        x: (0.0, 0.0),
        y: (0.0, 0.0),
        fixed: false,
    }
}

/// `clip: rect(top, right, bottom, left)` of a style, each edge `None`
/// for `auto`; `None` when the property is `auto`.
pub(crate) fn clip_rect(_style: &ComputedStyle) -> Option<[Option<f32>; 4]> {
    None
}
