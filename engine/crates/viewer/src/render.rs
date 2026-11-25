//! Drawing a loaded page: computed styles, layout, paint.

use std::time::{Duration, Instant};

use feather_gfx::{FaceOverride, Font, FontDesc, FontLibrary, FontStyle, Surface};
use feather_layout::Input;
use feather_net::Client;
use feather_style::{FontFamily, Options, SheetRef, Styles, Viewport};

use crate::{Page, PageImages, Slant};

/// The window a page is drawn for.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RenderOptions {
    /// Width of the content area in CSS pixels.
    pub width: u32,
    /// Height of the content area in CSS pixels.
    pub height: u32,
    /// Device pixels per CSS pixel: 1 for a plain screen, 2 for a
    /// high-density one. The picture is `width * scale` by
    /// `height * scale` pixels.
    pub scale: f32,
}

impl Default for RenderOptions {
    fn default() -> RenderOptions {
        RenderOptions {
            width: 1024,
            height: 768,
            scale: 1.0,
        }
    }
}

/// How long each step took.
#[derive(Debug, Clone, Copy, Default)]
pub struct RenderTiming {
    pub style: Duration,
    /// Handing the page's font files to the drawing layer.
    pub fonts: Duration,
    /// Fetching and decoding the page's pictures.
    pub images: Duration,
    pub layout: Duration,
    pub paint: Duration,
}

/// A page drawn once, with what was computed on the way.
pub struct Rendered {
    /// The picture: the top of the page, as large as the window.
    pub surface: Surface,
    pub styles: Styles,
    pub layout: feather_layout::Page,
    /// Font files of the page that turned out not to be usable fonts:
    /// address and reason.
    pub rejected_fonts: Vec<(String, String)>,
    /// The page's pictures, and those that could not be loaded.
    pub images: PageImages,
    pub timing: RenderTiming,
    // Kept so that fonts made from it stay backed by their files.
    _fonts: FontLibrary,
}

/// The page's fonts, measured for the style system: the `ex` and `ch`
/// units are the height of an x and the width of a 0 in the element's font.
struct Measured<'a> {
    fonts: &'a FontLibrary,
}

impl feather_style::FontMetrics for Measured<'_> {
    fn metrics(
        &self,
        families: &[FontFamily],
        size: f32,
        weight: u16,
        style: feather_style::FontStyle,
    ) -> Option<(f32, f32)> {
        if !size.is_finite() {
            return None;
        }
        let names: Vec<&str> = families
            .iter()
            .map(|family| match family {
                FontFamily::Named(name) => &**name,
                FontFamily::Generic(generic) => generic.as_css(),
            })
            .collect();
        let desc = FontDesc::new(&names, size.clamp(0.0, 10_000.0))
            .weight(weight.clamp(1, 999))
            .italic(style != feather_style::FontStyle::Normal);
        let font = Font::with_library(&desc, self.fonts).ok()?;
        Some((font.metrics().x_height, font.width("0").ok()?))
    }
}

/// Styles, lays out and paints `page`, fetching its pictures with `client`
/// on the way (which pictures a page shows is known only once its styles
/// are). Fails only if the drawing layer does (no memory for the picture,
/// for example), never because of what the page contains.
pub fn render(
    page: &Page,
    client: &Client,
    options: &RenderOptions,
) -> feather_gfx::Result<Rendered> {
    let mut timing = RenderTiming::default();
    let viewport = (options.width as f32, options.height as f32);

    // The fonts first: lengths in `ex` and `ch` are measured in them.
    let started = Instant::now();
    let mut fonts = FontLibrary::new()?;
    let mut rejected_fonts = Vec::new();
    for font in &page.fonts {
        let face = FaceOverride::new(font.family.as_str())
            .weight(font.weight)
            .style(match font.slant {
                Slant::Normal => FontStyle::Normal,
                Slant::Italic => FontStyle::Italic,
                Slant::Oblique => FontStyle::Oblique,
            });
        if let Err(error) = fonts.add_bytes_as(&font.bytes, &face) {
            rejected_fonts.push((font.url.clone(), error.to_string()));
        }
    }
    timing.fonts = started.elapsed();

    let started = Instant::now();
    let window = Viewport::new(viewport.0, viewport.1);
    let sheets: Vec<SheetRef<'_>> = page
        .sheets
        .iter()
        .filter_map(|sheet| sheet.style_ref(&window))
        .collect();
    let measured = Measured { fonts: &fonts };
    let style_options = Options::new()
        .with_font_metrics(&measured)
        .with_document_base(page.base.href());
    let styles = feather_style::compute_with(&page.document, &sheets, &window, &style_options);
    timing.style = started.elapsed();

    let started = Instant::now();
    let images = PageImages::load(client, &page.document, &styles, &page.base);
    timing.images = started.elapsed();

    let started = Instant::now();
    let layout = feather_layout::layout(&Input {
        document: &page.document,
        styles: &styles,
        viewport,
        fonts: &fonts,
        images: &images,
    });
    timing.layout = started.elapsed();

    let started = Instant::now();
    let mut surface = Surface::new(options.width, options.height, options.scale)?;
    layout.paint(&mut surface, (0.0, 0.0))?;
    timing.paint = started.elapsed();

    Ok(Rendered {
        surface,
        styles,
        layout,
        rejected_fonts,
        images,
        timing,
        _fonts: fonts,
    })
}
