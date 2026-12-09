//! Fonts and text measurement.

use std::fmt;
use std::hash::{Hash, Hasher};
use std::ptr::{self, NonNull};
use std::rc::Rc;

use crate::context::{self, ContextInner};
use crate::error::{Error, ErrorKind, Result, check};
use crate::ffi;
use crate::library::FontLibrary;

/// Which font to use: CSS `font-family`, `font-size`, `font-weight` and
/// `font-style` after the cascade.
///
/// Two descriptions compare equal exactly when all four fields are the same
/// (sizes are compared bit for bit), so a description can key a font cache.
#[derive(Clone, Debug)]
pub struct FontDesc {
    /// Family names in order of preference; the first one installed is used.
    ///
    /// The generic names `serif`, `sans-serif`, `monospace`, `cursive`,
    /// `fantasy`, `system-ui`, `ui-serif`, `ui-sans-serif`, `ui-monospace`,
    /// `emoji`, `math` and `fangsong` stand for Windows fonts (Times New
    /// Roman, Arial, Consolas, ...). Names are matched without regard to
    /// case. If nothing in the list is installed, or the list is empty, the
    /// default serif font is used.
    pub families: Vec<String>,
    /// Font size in CSS pixels. Zero is allowed: such a font measures every
    /// text as zero wide and draws nothing.
    pub size: f32,
    /// Weight from 1 to 999 as in CSS: 400 is regular, 700 is bold. Values
    /// outside the range are clamped. Bold is synthesised when the family has
    /// no bold face.
    pub weight: u16,
    /// Italic, synthesised by slanting when the family has no italic face.
    pub italic: bool,
}

impl FontDesc {
    /// A regular-weight, upright description.
    pub fn new<S: AsRef<str>>(families: &[S], size: f32) -> Self {
        Self {
            families: families
                .iter()
                .map(|name| name.as_ref().to_owned())
                .collect(),
            size,
            weight: 400,
            italic: false,
        }
    }

    /// The same description with another weight.
    pub fn weight(mut self, weight: u16) -> Self {
        self.weight = weight;
        self
    }

    /// The same description, italic or upright.
    pub fn italic(mut self, italic: bool) -> Self {
        self.italic = italic;
        self
    }
}

impl PartialEq for FontDesc {
    fn eq(&self, other: &Self) -> bool {
        self.size.to_bits() == other.size.to_bits()
            && self.weight == other.weight
            && self.italic == other.italic
            && self.families == other.families
    }
}

impl Eq for FontDesc {}

impl Hash for FontDesc {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.families.hash(state);
        self.size.to_bits().hash(state);
        self.weight.hash(state);
        self.italic.hash(state);
    }
}

/// Vertical metrics of a font at its size, in CSS pixels.
///
/// These describe the family named in the description. Text that needs a
/// fallback font (another script, emoji) may be drawn with glyphs that reach
/// further above or below the baseline.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct FontMetrics {
    /// Distance from the baseline up to the top of the font's line box.
    pub ascent: f32,
    /// Distance from the baseline down to the bottom of the font's line box.
    pub descent: f32,
    /// Extra space the font recommends between lines. The CSS `normal` line
    /// height is `ascent + descent + line_gap`.
    pub line_gap: f32,
    /// Height of a lowercase x, for the CSS `ex` unit. Half the font size if
    /// the font does not say.
    pub x_height: f32,
    /// Height of capital letters.
    pub cap_height: f32,
    /// Top edge of an underline, as an offset from the baseline. Positive is
    /// downwards, as y is everywhere in this crate.
    pub underline_offset: f32,
    /// Thickness of an underline.
    pub underline_thickness: f32,
    /// Top edge of a strikethrough line, as an offset from the baseline. It is
    /// above the baseline, so negative.
    pub strikethrough_offset: f32,
    /// Thickness of a strikethrough line.
    pub strikethrough_thickness: f32,
}

/// The measurement of one run of text.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TextMetrics {
    /// Advance width of the whole run in CSS pixels, including leading and
    /// trailing whitespace.
    pub width: f32,
    /// The advance at every character boundary: `advances[i]` is the distance
    /// from the start of the run to the boundary before the `i`-th `char`.
    ///
    /// There are `text.chars().count() + 1` entries. The first is 0, the last
    /// equals `width`, and they never decrease, so the width of the chars
    /// `i..j` is `advances[j] - advances[i]` and a line can be broken at any
    /// boundary without measuring again. Boundaries are in logical (reading)
    /// order, also for right-to-left text. Chars that shape into one cluster,
    /// such as a letter with combining marks or a ligature, share the
    /// cluster's advance equally.
    pub advances: Vec<f32>,
}

/// A font at a size, ready to measure and draw text.
///
/// Cloning is cheap and gives another handle to the same font. A `Font`
/// belongs to the thread that created it.
#[derive(Clone)]
pub struct Font {
    inner: Rc<FontInner>,
}

struct FontInner {
    raw: NonNull<ffi::FgFont>,
    desc: FontDesc,
    family: String,
    metrics: FontMetrics,
    // Declared last so that it outlives `raw` while this value is dropped.
    _ctx: Rc<ContextInner>,
}

impl Drop for FontInner {
    fn drop(&mut self) {
        // SAFETY: `raw` came from `fg_font_create` and is destroyed exactly once, here.
        unsafe { ffi::fg_font_destroy(self.raw.as_ptr()) };
    }
}

impl Font {
    /// Finds the first installed family in the description and creates the
    /// font. An unknown family is not an error; see [`FontDesc::families`].
    pub fn new(desc: &FontDesc) -> Result<Font> {
        Font::create(desc, ptr::null_mut())
    }

    /// Like [`Font::new`], looking every family up among the fonts loaded
    /// into `library` before the installed ones.
    ///
    /// Families are tried in list order and the first one that either has
    /// wins, so with Ahem loaded both `["Ahem", "sans-serif"]` and
    /// `["No Such Font", "Ahem"]` give Ahem. A family that is both loaded
    /// and installed is the loaded one. Generic names such as `sans-serif`
    /// always stand for installed fonts. Characters the chosen font lacks
    /// still come from the system's fallback fonts.
    ///
    /// The font takes what it needs from the library and does not borrow it:
    /// it stays usable when its file is removed or the library is dropped.
    pub fn with_library(desc: &FontDesc, library: &FontLibrary) -> Result<Font> {
        Font::create(desc, library.raw())
    }

    fn create(desc: &FontDesc, library: *mut ffi::FgFontLibrary) -> Result<Font> {
        let ctx = context::current()?;
        let families: Vec<ffi::FgStr> = desc
            .families
            .iter()
            .map(|name| ffi::FgStr {
                ptr: name.as_ptr(),
                len: name.len(),
            })
            .collect();
        let raw_desc = ffi::FgFontDesc {
            families: families.as_ptr(),
            family_count: families.len(),
            size: desc.size,
            weight: desc.weight,
            italic: u8::from(desc.italic),
        };
        let mut raw = ptr::null_mut();
        // SAFETY: `raw_desc` points into `families` and that into `desc`; all outlive the call.
        // `library` is null or a live library of this thread, borrowed by the caller.
        check(unsafe { ffi::fg_font_create(ctx.raw(), library, &raw_desc, &mut raw) })?;
        let raw = NonNull::new(raw).ok_or(Error::new(ErrorKind::Internal))?;

        // Owned from here on, so the font is released if a query below fails.
        let mut inner = FontInner {
            raw,
            desc: desc.clone(),
            family: String::new(),
            metrics: FontMetrics::default(),
            _ctx: ctx,
        };
        // SAFETY: `raw` is a live font and the out-pointer is a live field.
        check(unsafe { ffi::fg_font_metrics(raw.as_ptr(), &mut inner.metrics) })?;

        let mut len = 0;
        // SAFETY: a null buffer with capacity 0 asks only for the length.
        check(unsafe { ffi::fg_font_family(raw.as_ptr(), ptr::null_mut(), 0, &mut len) })?;
        let mut name = vec![0u8; len];
        // SAFETY: `name` is writable for the `name.len()` bytes passed as capacity.
        check(unsafe {
            ffi::fg_font_family(raw.as_ptr(), name.as_mut_ptr(), name.len(), &mut len)
        })?;
        inner.family = String::from_utf8_lossy(&name).into_owned();

        Ok(Font {
            inner: Rc::new(inner),
        })
    }

    /// The description this font was created from.
    pub fn desc(&self) -> &FontDesc {
        &self.inner.desc
    }

    /// The family that was chosen: the first loaded or installed one from
    /// the description, with generic names resolved (`"sans-serif"` gives
    /// `"Arial"`).
    pub fn family(&self) -> &str {
        &self.inner.family
    }

    /// Font size in CSS pixels.
    pub fn size(&self) -> f32 {
        self.inner.desc.size
    }

    /// Ascent, descent, line gap, x-height and decoration metrics.
    pub fn metrics(&self) -> FontMetrics {
        self.inner.metrics
    }

    /// Measures a run of text on one line: its width and the advance at every
    /// character boundary.
    ///
    /// The text is shaped as it will be drawn, with kerning, ligatures,
    /// bidirectional reordering and system font fallback. Whitespace is
    /// measured as given, nothing is collapsed or trimmed. Tabs and line
    /// breaks are each measured as one space: breaking lines is the caller's
    /// job.
    pub fn measure(&self, text: &str) -> Result<TextMetrics> {
        let boundaries = text.chars().count() + 1;
        let mut advances = vec![0.0f32; boundaries];
        let (mut count, mut width) = (0usize, 0.0f32);
        // SAFETY: `text` is readable for its length, `advances` writable for `boundaries` floats.
        check(unsafe {
            ffi::fg_font_measure(
                self.raw(),
                text.as_ptr(),
                text.len(),
                advances.as_mut_ptr(),
                boundaries,
                &mut count,
                &mut width,
            )
        })?;
        debug_assert_eq!(count, boundaries);
        Ok(TextMetrics { width, advances })
    }

    /// The advance of each character of `text` set upright in vertical
    /// writing (CSS Writing Modes 3 §5.1): the advance height of its glyph
    /// from the face's `vmtx` table, or synthesized from the ascent and
    /// descent when it has none, of its vertical form when the face has
    /// one; 0 for the characters after the first of a cluster. One entry
    /// per `char`; fallback fonts are used as [`Font::measure`] uses them.
    pub fn upright_advances(&self, text: &str) -> Result<Vec<f32>> {
        let count = text.chars().count();
        let mut advances = vec![0.0f32; count];
        let mut written = 0usize;
        // SAFETY: `text` is readable for its length, `advances` writable for `count` floats.
        check(unsafe {
            ffi::fg_font_upright_advances(
                self.raw(),
                text.as_ptr(),
                text.len(),
                advances.as_mut_ptr(),
                count,
                &mut written,
            )
        })?;
        debug_assert_eq!(written, count);
        Ok(advances)
    }

    /// The width of a run of text, as [`Font::measure`] reports it, without
    /// the per-character advances.
    pub fn width(&self, text: &str) -> Result<f32> {
        let (mut count, mut width) = (0usize, 0.0f32);
        // SAFETY: `text` is readable for its length; a null buffer of capacity 0 is allowed.
        check(unsafe {
            ffi::fg_font_measure(
                self.raw(),
                text.as_ptr(),
                text.len(),
                ptr::null_mut(),
                0,
                &mut count,
                &mut width,
            )
        })?;
        Ok(width)
    }

    pub(crate) fn raw(&self) -> *const ffi::FgFont {
        self.inner.raw.as_ptr()
    }
}

impl fmt::Debug for Font {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Font")
            .field("family", &self.inner.family)
            .field("size", &self.inner.desc.size)
            .field("weight", &self.inner.desc.weight)
            .field("italic", &self.inner.desc.italic)
            .finish()
    }
}

#[cfg(test)]
mod tests {
    //! The parts of the measuring ABI that `&str` cannot reach: bytes that
    //! are not UTF-8, and an advance buffer smaller than the text needs.

    use super::*;

    /// Calls `fg_font_measure` with raw bytes and room for `cap` advances.
    fn measure_bytes(font: &Font, bytes: &[u8], cap: usize) -> (Vec<f32>, usize, f32) {
        let mut advances = vec![-1.0f32; cap];
        let (mut count, mut width) = (0usize, 0.0f32);
        // SAFETY: `bytes` is readable for its length and `advances` writable for `cap` floats.
        let status = unsafe {
            ffi::fg_font_measure(
                font.raw(),
                bytes.as_ptr(),
                bytes.len(),
                advances.as_mut_ptr(),
                cap,
                &mut count,
                &mut width,
            )
        };
        assert_eq!(status, ffi::FG_OK);
        (advances, count, width)
    }

    #[test]
    fn invalid_utf8_is_measured_as_replacement_characters() {
        let font = Font::new(&FontDesc::new(&["sans-serif"], 16.0)).unwrap();
        let replacement = font.width("\u{FFFD}").unwrap();
        assert!(replacement > 0.0);

        // Each case: the bytes, and the text they must measure the same as.
        let cases: [(&[u8], &str); 8] = [
            (b"a\xFFb", "a\u{FFFD}b"),
            (b"\x80", "\u{FFFD}"),
            // A three-byte sequence cut short: one replacement per byte.
            (b"x\xE4\xBD", "x\u{FFFD}\u{FFFD}"),
            // An overlong encoding of NUL.
            (b"\xC0\x80", "\u{FFFD}\u{FFFD}"),
            // A surrogate, which UTF-8 may not encode.
            (b"\xED\xA0\x80", "\u{FFFD}\u{FFFD}\u{FFFD}"),
            // Beyond U+10FFFF.
            (b"\xF4\x90\x80\x80", "\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}"),
            (
                b"\xF8\x88\x80\x80\x80z",
                "\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}z",
            ),
            // Valid text around an invalid byte keeps its meaning.
            ("\u{4F60}\u{1F600}".as_bytes(), "\u{4F60}\u{1F600}"),
        ];
        for (bytes, same_as) in cases {
            let expected = font.measure(same_as).unwrap();
            let (advances, count, width) = measure_bytes(&font, bytes, 16);
            assert_eq!(count, expected.advances.len(), "{bytes:x?}");
            assert_eq!(width, expected.width, "{bytes:x?}");
            assert_eq!(&advances[..count], &expected.advances[..], "{bytes:x?}");
        }
    }

    #[test]
    fn a_short_advance_buffer_is_filled_but_never_overrun() {
        let font = Font::new(&FontDesc::new(&["sans-serif"], 16.0)).unwrap();
        let text = "twelve chars";
        let whole = font.measure(text).unwrap();
        let (advances, count, width) = measure_bytes(&font, text.as_bytes(), 5);
        assert_eq!(
            count, 13,
            "the count is what the text needs, not what was written"
        );
        assert_eq!(width, whole.width);
        assert_eq!(&advances[..], &whole.advances[..5]);
        let (none, count, _) = measure_bytes(&font, text.as_bytes(), 0);
        assert!(none.is_empty());
        assert_eq!(count, 13);
    }
}
