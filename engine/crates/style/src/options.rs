//! What [`compute_with`](crate::compute_with) takes besides the document
//! and its sheets: font metrics for `ex` and `ch`, the document's base
//! address, and the size of `medium` in a monospace font.

use std::sync::Arc;

use crate::computed::{DEFAULT_MONOSPACE_FONT_SIZE, Font};
use crate::styles::FxMap;
use crate::values::{FontFamily, FontStyle};

/// Where the style system gets the two measures of a font that CSS units
/// refer to: the x-height (`ex`) and the advance of the digit zero (`ch`).
///
/// The style crate does not know fonts; whoever draws the text does, and
/// implements this for [`Options::font_metrics`].
pub trait FontMetrics {
    /// The x-height and the advance width of "0" (U+0030), both in CSS
    /// pixels, of the font that text with these properties is set in:
    /// the first family of `families` that is available, at `size` CSS
    /// pixels, with this `font-weight` (1 to 1000) and `font-style`.
    ///
    /// `None` when the font or its metrics cannot be had; both units are
    /// then half an em, as CSS Values 4 section 6.1.1 prescribes. Either
    /// measure that comes back not finite or negative is replaced by half
    /// an em too.
    ///
    /// Called at most once for each distinct combination of arguments in
    /// one [`compute_with`](crate::compute_with), and only for elements
    /// whose declarations use `ex` or `ch`.
    fn metrics(
        &self,
        families: &[FontFamily],
        size: f32,
        weight: u16,
        style: FontStyle,
    ) -> Option<(f32, f32)>;

    /// The advance height of "0" set upright in vertical text, in CSS
    /// pixels, for `ch` in elements with a vertical `writing-mode` and
    /// `text-orientation: upright` (CSS Values 4 §6.1.1). The arguments are
    /// those of [`FontMetrics::metrics`].
    ///
    /// The default answers `None`: 1ch is then one em there, the height
    /// CSS Values 4 gives the "0" when it cannot be measured.
    fn upright_zero_advance(
        &self,
        families: &[FontFamily],
        size: f32,
        weight: u16,
        style: FontStyle,
    ) -> Option<f32> {
        let _ = (families, size, weight, style);
        None
    }
}

/// The options of [`compute_with`](crate::compute_with).
///
/// ```
/// use feather_style::{FontFamily, FontMetrics, FontStyle, Options};
///
/// struct Ahem;
///
/// impl FontMetrics for Ahem {
///     fn metrics(&self, _: &[FontFamily], size: f32, _: u16, _: FontStyle) -> Option<(f32, f32)> {
///         // Ahem: the x-height is 0.8 em, every glyph is 1 em wide.
///         Some((0.8 * size, size))
///     }
/// }
///
/// let options = Options::new()
///     .with_font_metrics(&Ahem)
///     .with_document_base("https://example.org/dir/page.html");
/// assert_eq!(options.monospace_font_size, 13.0);
/// ```
#[derive(Clone, Copy)]
pub struct Options<'a> {
    /// The fonts' x-heights and zero advances, for `ex` and `ch`. Without
    /// a provider both units are half an em.
    pub font_metrics: Option<&'a dyn FontMetrics>,
    /// The document's base address (its own address, or what its `<base
    /// href>` says): an absolute URL. The `url()` values of `style`
    /// attributes, of presentational attributes (`background`) and of
    /// sheets without a base of their own ([`SheetRef::base`], which is
    /// right for `<style>` elements) are resolved against it. `None`, or
    /// an address that is not an absolute URL: such `url()` values stay as
    /// written.
    ///
    /// [`SheetRef::base`]: crate::SheetRef::base
    pub document_base: Option<&'a str>,
    /// What `font-size: medium` computes to, in CSS pixels, when
    /// `font-family` is `monospace` alone: 13 by default, as in every
    /// browser. A size that still is a multiple of `medium` (a keyword,
    /// or `em`, percentages, `larger` and `smaller` of an inherited size
    /// that is one) follows when the family changes to or from
    /// `monospace`: `<pre>` and `<code>` come out at 13px in a 16px page,
    /// and `code { font-size: 2em }` at 26px. A size set in another unit
    /// stays what it is, and `font-family: monospace, monospace` or
    /// `Courier, monospace` is not "monospace alone".
    /// [`DEFAULT_FONT_SIZE`](crate::DEFAULT_FONT_SIZE) (16) turns the rule
    /// off, which is what [`compute`](crate::compute) does.
    pub monospace_font_size: f32,
}

impl<'a> Options<'a> {
    /// No font metrics, no base address, `medium` 13px in monospace.
    pub fn new() -> Options<'a> {
        Options {
            font_metrics: None,
            document_base: None,
            monospace_font_size: DEFAULT_MONOSPACE_FONT_SIZE,
        }
    }

    /// The same options with this font metrics provider.
    pub fn with_font_metrics(self, font_metrics: &'a dyn FontMetrics) -> Options<'a> {
        Options {
            font_metrics: Some(font_metrics),
            ..self
        }
    }

    /// The same options with this document base address.
    pub fn with_document_base(self, address: &'a str) -> Options<'a> {
        Options {
            document_base: Some(address),
            ..self
        }
    }

    /// The same options with this size for `medium` in a monospace font.
    pub fn with_monospace_font_size(self, size: f32) -> Options<'a> {
        Options {
            monospace_font_size: size,
            ..self
        }
    }
}

impl Default for Options<'_> {
    fn default() -> Self {
        Options::new()
    }
}

impl std::fmt::Debug for Options<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Options")
            .field("font_metrics", &self.font_metrics.is_some())
            .field("document_base", &self.document_base)
            .field("monospace_font_size", &self.monospace_font_size)
            .finish()
    }
}

/// The answers of a [`FontMetrics`] provider, asked once per font.
pub(crate) struct MetricsCache<'a> {
    provider: Option<&'a dyn FontMetrics>,
    /// By size, weight and style: the family lists asked about, each
    /// with the size of 1ex and of 1ch.
    known: FxMap<(u32, u16, FontStyle), Vec<Measured>>,
}

/// A family list and what 1ex and 1ch are in it.
struct Measured {
    family: Arc<[FontFamily]>,
    units: (f32, f32),
    /// 1ch in vertical upright text, once asked for.
    upright: Option<f32>,
}

impl<'a> MetricsCache<'a> {
    pub(crate) fn new(provider: Option<&'a dyn FontMetrics>) -> MetricsCache<'a> {
        MetricsCache {
            provider,
            known: FxMap::default(),
        }
    }

    /// True if there is a provider: otherwise `ex` and `ch` are half an
    /// em and nothing needs to be asked.
    pub(crate) fn is_active(&self) -> bool {
        self.provider.is_some()
    }

    /// The size in pixels of 1ex and of 1ch in `font`; `upright`: 1ch of
    /// vertical upright text, the advance height of its "0".
    pub(crate) fn units(&mut self, font: &Font, upright: bool) -> (f32, f32) {
        let fallback = font.size * 0.5;
        let Some(provider) = self.provider else {
            return (fallback, fallback);
        };
        let (ex, ch) = self.horizontal_units(font, provider);
        if !upright {
            return (ex, ch);
        }
        let fonts = self
            .known
            .entry((font.size.to_bits(), font.weight, font.style))
            .or_default();
        let Some(measured) = fonts
            .iter_mut()
            .find(|m| Arc::ptr_eq(&m.family, &font.family) || *m.family == *font.family)
        else {
            return (ex, ch);
        };
        let advance = *measured.upright.get_or_insert_with(|| {
            match provider.upright_zero_advance(&font.family, font.size, font.weight, font.style) {
                Some(advance) if advance.is_finite() && advance >= 0.0 => advance,
                _ => font.size,
            }
        });
        (ex, advance)
    }

    fn horizontal_units(&mut self, font: &Font, provider: &'a dyn FontMetrics) -> (f32, f32) {
        let fallback = font.size * 0.5;
        let fonts = self
            .known
            .entry((font.size.to_bits(), font.weight, font.style))
            .or_default();
        for measured in fonts.iter() {
            if Arc::ptr_eq(&measured.family, &font.family) || *measured.family == *font.family {
                return measured.units;
            }
        }
        let usable = |measure: f32| {
            if measure.is_finite() && measure >= 0.0 {
                measure
            } else {
                fallback
            }
        };
        let units = match provider.metrics(&font.family, font.size, font.weight, font.style) {
            Some((x_height, zero_advance)) => (usable(x_height), usable(zero_advance)),
            None => (fallback, fallback),
        };
        fonts.push(Measured {
            family: font.family.clone(),
            units,
            upright: None,
        });
        units
    }
}
