//! Shaped runs and glyph outlines, for callers that rasterise text
//! themselves (the canvas).

use std::ptr::{self, NonNull};

use crate::error::{Error, ErrorKind, Result, check};
use crate::ffi;
use crate::text::Font;

/// Most OpenType features one run may set.
pub const MAX_RUN_FEATURES: usize = ffi::FG_MAX_RUN_FEATURES;

/// Most path commands one run's outline holds; the rest is dropped and
/// [`ShapedRun::truncated`] is set.
pub const MAX_OUTLINE_COMMANDS: usize = 1 << 20;

/// CSS `font-stretch` (`font-width`) keywords, as DirectWrite numbers them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum FontStretch {
    /// 50%
    UltraCondensed = 1,
    /// 62.5%
    ExtraCondensed = 2,
    /// 75%
    Condensed = 3,
    /// 87.5%
    SemiCondensed = 4,
    /// 100%
    #[default]
    Normal = 5,
    /// 112.5%
    SemiExpanded = 6,
    /// 125%
    Expanded = 7,
    /// 150%
    ExtraExpanded = 8,
    /// 200%
    UltraExpanded = 9,
}

/// One OpenType feature setting, as CSS `font-feature-settings` writes it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct FontFeature {
    /// The four-letter tag, such as `*b"kern"`.
    pub tag: [u8; 4],
    /// 0 turns the feature off, 1 turns it on; larger numbers pick an
    /// alternate.
    pub value: u32,
}

impl FontFeature {
    /// A feature with a value.
    pub const fn new(tag: [u8; 4], value: u32) -> Self {
        Self { tag, value }
    }
}

/// How to shape a run beyond what its font says.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RunOptions {
    /// CSS px added after every character (CSS `letter-spacing`); may be
    /// negative.
    pub letter_spacing: f32,
    /// CSS px added after every word separator, U+0020, U+00A0 and U+1361
    /// (CSS `word-spacing`); may be negative.
    pub word_spacing: f32,
    /// Base direction right to left. The run is still laid out from x = 0 at
    /// its left edge.
    pub right_to_left: bool,
    /// Face width to pick within the font's family. Families without
    /// condensed or expanded faces are not stretched.
    pub stretch: FontStretch,
    /// OpenType features, at most [`MAX_RUN_FEATURES`]: `kern` 0 turns
    /// kerning off, `liga` 0 common ligatures, `smcp` 1 small capitals.
    pub features: Vec<FontFeature>,
}

/// One command of a glyph outline. Coordinates are CSS px from the run's
/// left edge and its baseline, y downwards.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PathCommand {
    /// Starts a figure.
    MoveTo(f32, f32),
    /// A straight line from the current point.
    LineTo(f32, f32),
    /// A cubic Bezier curve: two control points, then the end point.
    CubicTo(f32, f32, f32, f32, f32, f32),
    /// Closes the figure.
    Close,
}

/// The bounds of a run's ink, CSS px from its left edge and its baseline,
/// y downwards: `top` is negative above the baseline.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct InkBounds {
    /// Leftmost x of any outline.
    pub left: f32,
    /// Topmost y.
    pub top: f32,
    /// Rightmost x.
    pub right: f32,
    /// Bottommost y.
    pub bottom: f32,
}

/// A run shaped on one line, laid out from x = 0 to x = `width`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ShapedRun {
    /// Advance of the whole run, trailing whitespace and spacing included.
    pub width: f32,
    /// Exact bounds of the glyph outlines; `None` for a run without any
    /// (only spaces, or glyphs that have no outline).
    pub ink: Option<InkBounds>,
    /// The outlines, filled with the non-zero rule. Empty unless asked for
    /// ([`Font::outline`]). Glyphs of bitmap-only fonts are missing; colour
    /// glyphs (emoji) give their single-colour base outline.
    pub outline: Vec<PathCommand>,
    /// More than [`MAX_OUTLINE_COMMANDS`] commands: the outline is cut short.
    pub truncated: bool,
}

struct RunHandle(NonNull<ffi::FgTextRun>);

impl Drop for RunHandle {
    fn drop(&mut self) {
        // SAFETY: the pointer came from `fg_font_shape_run` and is destroyed once, here.
        unsafe { ffi::fg_text_run_destroy(self.0.as_ptr()) };
    }
}

impl Font {
    /// Shapes a run as [`Font::measure`] does, with `options` on top, and
    /// reports its width and the exact bounds of its ink, without keeping
    /// the outline.
    pub fn shape(&self, text: &str, options: &RunOptions) -> Result<ShapedRun> {
        self.shape_run(text, options, false)
    }

    /// Like [`Font::shape`], and also returns the glyph outlines of the run
    /// as path commands, to fill or stroke with a rasteriser of one's own.
    pub fn outline(&self, text: &str, options: &RunOptions) -> Result<ShapedRun> {
        self.shape_run(text, options, true)
    }

    fn shape_run(&self, text: &str, options: &RunOptions, want_outline: bool) -> Result<ShapedRun> {
        if options.features.len() > MAX_RUN_FEATURES
            || !options.letter_spacing.is_finite()
            || !options.word_spacing.is_finite()
        {
            return Err(Error::new(ErrorKind::InvalidArgument));
        }
        let features: Vec<ffi::FgFeature> = options
            .features
            .iter()
            .map(|f| ffi::FgFeature {
                tag: u32::from_le_bytes(f.tag),
                value: f.value,
            })
            .collect();
        let raw_options = ffi::FgRunOptions {
            letter_spacing: options.letter_spacing,
            word_spacing: options.word_spacing,
            features: if features.is_empty() {
                ptr::null()
            } else {
                features.as_ptr()
            },
            feature_count: features.len(),
            right_to_left: u8::from(options.right_to_left),
            stretch: options.stretch as u8,
        };
        let mut raw = ptr::null_mut();
        // SAFETY: `text` is readable for its length; `raw_options` points into `features`,
        // which outlives the call; `raw` is a live out-pointer.
        check(unsafe {
            ffi::fg_font_shape_run(
                self.raw(),
                text.as_ptr(),
                text.len(),
                &raw_options,
                u8::from(want_outline),
                &mut raw,
            )
        })?;
        let handle = RunHandle(NonNull::new(raw).ok_or(Error::new(ErrorKind::Internal))?);

        let mut info = ffi::FgTextRunInfo {
            width: 0.0,
            has_ink: 0,
            truncated: 0,
            ink_left: 0.0,
            ink_top: 0.0,
            ink_right: 0.0,
            ink_bottom: 0.0,
            verbs: ptr::null(),
            verb_count: 0,
            coords: ptr::null(),
            coord_count: 0,
        };
        // SAFETY: `handle` is a live run and `info` a live out-pointer.
        check(unsafe { ffi::fg_text_run_info(handle.0.as_ptr(), &mut info) })?;

        let verbs: &[u8] = if info.verbs.is_null() || info.verb_count == 0 {
            &[]
        } else {
            // SAFETY: the run owns `verb_count` verbs at `verbs` until it is destroyed, which
            // happens when `handle` drops at the end of this function.
            unsafe { std::slice::from_raw_parts(info.verbs, info.verb_count) }
        };
        let coords: &[f32] = if info.coords.is_null() || info.coord_count == 0 {
            &[]
        } else {
            // SAFETY: as above, for `coord_count` floats at `coords`.
            unsafe { std::slice::from_raw_parts(info.coords, info.coord_count) }
        };

        let mut outline = Vec::new();
        outline
            .try_reserve_exact(verbs.len())
            .map_err(|_| Error::new(ErrorKind::OutOfMemory))?;
        let mut at = 0usize;
        for &verb in verbs {
            let take = match verb {
                ffi::FG_PATH_MOVE | ffi::FG_PATH_LINE => 2,
                ffi::FG_PATH_CUBIC => 6,
                ffi::FG_PATH_CLOSE => 0,
                _ => continue,
            };
            let Some(c) = coords.get(at..at + take) else {
                break;
            };
            at += take;
            outline.push(match verb {
                ffi::FG_PATH_MOVE => PathCommand::MoveTo(c[0], c[1]),
                ffi::FG_PATH_LINE => PathCommand::LineTo(c[0], c[1]),
                ffi::FG_PATH_CUBIC => PathCommand::CubicTo(c[0], c[1], c[2], c[3], c[4], c[5]),
                _ => PathCommand::Close,
            });
        }

        Ok(ShapedRun {
            width: info.width,
            ink: (info.has_ink != 0).then_some(InkBounds {
                left: info.ink_left,
                top: info.ink_top,
                right: info.ink_right,
                bottom: info.ink_bottom,
            }),
            outline,
            truncated: info.truncated != 0,
        })
    }
}
