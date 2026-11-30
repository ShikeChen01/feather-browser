//! Canvas text (HTML §4.12.5.1.10, "drawing text to the bitmap"): the text
//! preparation algorithm, `measureText`'s `TextMetrics`, and the glyph
//! outlines `fillText` and `strokeText` fill and stroke like any path.
//!
//! Shaping, fallback and outlines come from DirectWrite through
//! `feather-gfx` ([`feather_gfx::Font::outline`]); everything is then drawn by
//! this crate's own rasteriser, so text is transformed, clipped, shadowed,
//! filtered and composited exactly as paths are.

use std::cell::RefCell;
use std::rc::Rc;

use feather_gfx::{Font, FontDesc, FontFeature, FontLibrary, PathCommand, RunOptions, ShapedRun};

use crate::font::FontStyle;
use crate::path::Path2D;
use crate::state::{
    Direction, DrawingState, FontKerning, FontStretch, FontVariantCaps, TextAlign, TextBaseline,
    TextRendering,
};

/// Longest text drawn or measured, in characters; the rest is ignored.
pub const MAX_TEXT_CHARS: usize = 32_768;

/// What `measureText` returns (HTML `TextMetrics`), in CSS pixels relative to
/// the alignment point `textAlign` and `textBaseline` give.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TextMetrics {
    /// The advance width of the text, spacing included.
    pub width: f64,
    /// From the alignment point to the left edge of the ink; positive leftwards.
    pub actual_bounding_box_left: f64,
    /// From the alignment point to the right edge of the ink; positive rightwards.
    pub actual_bounding_box_right: f64,
    /// From the `textBaseline` line up to the top of the font's ascent.
    pub font_bounding_box_ascent: f64,
    /// From the `textBaseline` line down to the bottom of the font's descent.
    pub font_bounding_box_descent: f64,
    /// From the `textBaseline` line up to the top of the ink.
    pub actual_bounding_box_ascent: f64,
    /// From the `textBaseline` line down to the bottom of the ink.
    pub actual_bounding_box_descent: f64,
    /// From the `textBaseline` line up to the top of the em box.
    pub em_height_ascent: f64,
    /// From the `textBaseline` line down to the bottom of the em box.
    pub em_height_descent: f64,
    /// Where the hanging baseline is, above the `textBaseline` line.
    pub hanging_baseline: f64,
    /// Where the alphabetic baseline is, above the `textBaseline` line.
    pub alphabetic_baseline: f64,
    /// Where the ideographic-under baseline is, above the `textBaseline` line.
    pub ideographic_baseline: f64,
}

/// The fonts a canvas draws with: an optional library of loaded fonts (a
/// document's `@font-face` fonts, or Ahem in tests) and the last font made.
#[derive(Default)]
pub(crate) struct TextEngine {
    pub library: Option<Rc<FontLibrary>>,
    cache: RefCell<Option<(FontDesc, Font)>>,
}

impl TextEngine {
    pub fn set_library(&mut self, library: Option<Rc<FontLibrary>>) {
        self.library = library;
        self.cache.replace(None);
    }

    fn font(&self, desc: &FontDesc) -> Option<Font> {
        if let Some((cached, font)) = self.cache.borrow().as_ref()
            && cached == desc
        {
            return Some(font.clone());
        }
        let font = match &self.library {
            Some(lib) => Font::with_library(desc, lib),
            None => Font::new(desc),
        }
        .ok()?;
        self.cache.replace(Some((desc.clone(), font.clone())));
        Some(font)
    }
}

/// A run ready to measure or draw: shaped, and placed by the alignment.
pub(crate) struct PreparedText {
    pub run: ShapedRun,
    /// The alignment point, from the run's left edge.
    pub anchor_x: f64,
    /// How far the alphabetic baseline is below the `textBaseline` line.
    pub baseline_shift: f64,
    /// Horizontal squeeze to honour `maxWidth` (1 when it fits).
    pub h_scale: f64,
    ascent: f64,
    descent: f64,
    em_ascent: f64,
    em_descent: f64,
}

/// Runs the text preparation algorithm on `text` with the drawing state.
/// `None` when nothing is to be drawn (a `maxWidth` that is NaN or not
/// positive) or no font could be made.
pub(crate) fn prepare(
    engine: &TextEngine,
    state: &DrawingState,
    element_rtl: bool,
    text: &str,
    max_width: Option<f64>,
    want_outline: bool,
) -> Option<PreparedText> {
    if let Some(m) = max_width
        && (m.is_nan() || m <= 0.0)
    {
        return None;
    }
    // Replace ASCII whitespace with U+0020 SPACE.
    let text: String = text
        .chars()
        .take(MAX_TEXT_CHARS)
        .map(|c| match c {
            '\t' | '\n' | '\u{c}' | '\r' => ' ',
            other => other,
        })
        .collect();

    let font_state = &state.font;
    let desc = FontDesc {
        families: font_state.families.clone(),
        size: font_state.size as f32,
        weight: font_state.weight.round().clamp(1.0, 999.0) as u16,
        italic: font_state.style != FontStyle::Normal,
    };
    let font = engine.font(&desc)?;
    let size = font_state.size;

    let rtl = match state.direction {
        Direction::Ltr => false,
        Direction::Rtl => true,
        Direction::Inherit => element_rtl,
    };
    let letter_spacing = state
        .letter_spacing
        .unit
        .to_px(state.letter_spacing.value, size);
    let word_spacing = state
        .word_spacing
        .unit
        .to_px(state.word_spacing.value, size);
    let options = RunOptions {
        letter_spacing: clamp_spacing(letter_spacing),
        word_spacing: clamp_spacing(word_spacing),
        right_to_left: rtl,
        stretch: gfx_stretch(state.font_stretch),
        features: features(state, letter_spacing != 0.0),
    };
    let run = if want_outline {
        font.outline(&text, &options)
    } else {
        font.shape(&text, &options)
    }
    .ok()?;

    let m = font.metrics();
    let ascent = f64::from(m.ascent);
    let descent = f64::from(m.descent);
    // The em box, split as the font splits its ascent and descent.
    let total = ascent + descent;
    let em_ascent = if total > 0.0 {
        size * ascent / total
    } else {
        size * 0.8
    };
    let em_descent = size - em_ascent;

    let width = f64::from(run.width);
    let align = match (state.text_align, rtl) {
        (TextAlign::Start, false) | (TextAlign::End, true) | (TextAlign::Left, _) => {
            TextAlign::Left
        }
        (TextAlign::Start, true) | (TextAlign::End, false) | (TextAlign::Right, _) => {
            TextAlign::Right
        }
        (TextAlign::Center, _) => TextAlign::Center,
    };
    let anchor_x = match align {
        TextAlign::Right => width,
        TextAlign::Center => width / 2.0,
        _ => 0.0,
    };
    let baseline_shift = match state.text_baseline {
        TextBaseline::Top => em_ascent,
        TextBaseline::Hanging => ascent * 0.8,
        TextBaseline::Middle => (em_ascent - em_descent) / 2.0,
        TextBaseline::Alphabetic => 0.0,
        TextBaseline::Ideographic => -descent,
        TextBaseline::Bottom => -em_descent,
    };
    let h_scale = match max_width {
        Some(m) if m.is_finite() && width > m && width > 0.0 => m / width,
        _ => 1.0,
    };
    Some(PreparedText {
        run,
        anchor_x,
        baseline_shift,
        h_scale,
        ascent,
        descent,
        em_ascent,
        em_descent,
    })
}

fn clamp_spacing(px: f64) -> f32 {
    if px.is_finite() {
        px.clamp(-1e6, 1e6) as f32
    } else {
        0.0
    }
}

fn gfx_stretch(s: FontStretch) -> feather_gfx::FontStretch {
    use feather_gfx::FontStretch as G;
    match s {
        FontStretch::UltraCondensed => G::UltraCondensed,
        FontStretch::ExtraCondensed => G::ExtraCondensed,
        FontStretch::Condensed => G::Condensed,
        FontStretch::SemiCondensed => G::SemiCondensed,
        FontStretch::Normal => G::Normal,
        FontStretch::SemiExpanded => G::SemiExpanded,
        FontStretch::Expanded => G::Expanded,
        FontStretch::ExtraExpanded => G::ExtraExpanded,
        FontStretch::UltraExpanded => G::UltraExpanded,
    }
}

/// OpenType features for `fontKerning`, `fontVariantCaps`, `textRendering`,
/// and no optional ligatures when letters are spaced (CSS Text 3 §8.2).
fn features(state: &DrawingState, spaced: bool) -> Vec<FontFeature> {
    let mut out = Vec::new();
    let speed = state.text_rendering == TextRendering::OptimizeSpeed;
    match state.font_kerning {
        FontKerning::None => out.push(FontFeature::new(*b"kern", 0)),
        FontKerning::Normal => out.push(FontFeature::new(*b"kern", 1)),
        FontKerning::Auto if speed => out.push(FontFeature::new(*b"kern", 0)),
        FontKerning::Auto => {}
    }
    if spaced || speed {
        out.push(FontFeature::new(*b"liga", 0));
        out.push(FontFeature::new(*b"clig", 0));
    }
    let caps: &[[u8; 4]] = match state.font_variant_caps {
        FontVariantCaps::Normal => &[],
        FontVariantCaps::SmallCaps => &[*b"smcp"],
        FontVariantCaps::AllSmallCaps => &[*b"smcp", *b"c2sc"],
        FontVariantCaps::PetiteCaps => &[*b"pcap"],
        FontVariantCaps::AllPetiteCaps => &[*b"pcap", *b"c2pc"],
        FontVariantCaps::Unicase => &[*b"unic"],
        FontVariantCaps::TitlingCaps => &[*b"titl"],
    };
    out.extend(caps.iter().map(|&tag| FontFeature::new(tag, 1)));
    out
}

impl PreparedText {
    /// `measureText`'s numbers.
    pub fn metrics(&self) -> TextMetrics {
        let b = self.baseline_shift;
        let ax = self.anchor_x;
        let (left, top, right, bottom) = match self.run.ink {
            Some(ink) => (
                f64::from(ink.left),
                f64::from(ink.top),
                f64::from(ink.right),
                f64::from(ink.bottom),
            ),
            None => (0.0, 0.0, 0.0, 0.0),
        };
        TextMetrics {
            width: f64::from(self.run.width),
            actual_bounding_box_left: ax - left,
            actual_bounding_box_right: right - ax,
            font_bounding_box_ascent: self.ascent - b,
            font_bounding_box_descent: self.descent + b,
            actual_bounding_box_ascent: -top - b,
            actual_bounding_box_descent: bottom + b,
            em_height_ascent: self.em_ascent - b,
            em_height_descent: self.em_descent + b,
            hanging_baseline: self.ascent * 0.8 - b,
            alphabetic_baseline: -b,
            ideographic_baseline: -self.descent - b,
        }
    }

    /// The glyph outlines placed with the alignment point at `(x, y)`, in
    /// user space (the current transform is applied when they are drawn).
    pub fn path(&self, x: f64, y: f64) -> Path2D {
        let ax = self.anchor_x;
        let k = self.h_scale;
        let by = y + self.baseline_shift;
        let px = |cx: f32| x + (f64::from(cx) - ax) * k;
        let py = |cy: f32| by + f64::from(cy);
        let mut path = Path2D::new();
        for cmd in &self.run.outline {
            match *cmd {
                PathCommand::MoveTo(cx, cy) => path.move_to(px(cx), py(cy)),
                PathCommand::LineTo(cx, cy) => path.line_to(px(cx), py(cy)),
                PathCommand::CubicTo(x1, y1, x2, y2, x3, y3) => {
                    path.bezier_curve_to(px(x1), py(y1), px(x2), py(y2), px(x3), py(y3));
                }
                PathCommand::Close => path.close_path(),
            }
        }
        path
    }
}
