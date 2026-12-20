//! Drawing a loaded page: computed styles, layout, paint.

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use feather_gfx::{FaceOverride, Font, FontDesc, FontLibrary, FontStyle, Image, Surface};
use feather_layout::Input;
use feather_net::Client;
use feather_style::{EmulatedMedia, FontFamily, Options, SheetRef, Styles, Viewport};

use crate::images::{ProbedFile, SvgHost};
use crate::interact::{FormElements, Interaction};
use crate::resource::ResourceFetcher;
use crate::{LoadedFont, Page, PageImages, Slant};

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
    /// Emulated CSS media type (`screen` / `print`) and media features.
    pub media: EmulatedMedia,
}

impl Default for RenderOptions {
    fn default() -> RenderOptions {
        RenderOptions {
            width: 1024,
            height: 768,
            scale: 1.0,
            media: EmulatedMedia::DEFAULT,
        }
    }
}

/// How long each step took.
#[derive(Debug, Clone, Copy, Default)]
pub struct RenderTiming {
    pub style: Duration,
    /// Handing the page's font files to the drawing layer.
    pub fonts: Duration,
    /// Fetching and probing the page's pictures.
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
    _fonts: Rc<FontLibrary>,
}

impl Rendered {
    /// Shared font library (including `@font-face` web fonts) used to lay out
    /// this rendered page.
    pub(crate) fn fonts(&self) -> Rc<FontLibrary> {
        Rc::clone(&self._fonts)
    }
}

type FontSourceKey = (String, u16, Slant, Arc<[u8]>);
type FontsReady = (Rc<FontLibrary>, Vec<(String, String)>);

struct CachedFonts {
    sources: Vec<FontSourceKey>,
    library: Rc<FontLibrary>,
    rejected: Vec<(String, String)>,
}

impl CachedFonts {
    fn matches(&self, fonts: &[LoadedFont]) -> bool {
        self.sources.len() == fonts.len()
            && self
                .sources
                .iter()
                .zip(fonts)
                .all(|((family, weight, slant, bytes), font)| {
                    family == &font.family
                        && *weight == font.weight
                        && *slant == font.slant
                        && Arc::ptr_eq(bytes, &font.bytes)
                })
    }
}

/// Reusable assets kept across re-renders of a [`Page`] (for example when a
/// window is resized or its DPI scale changes): the built [`FontLibrary`],
/// fetched & header-probed picture bytes keyed by canonical URL, and the
/// decoded bitmaps from the most recent render.
///
/// Belongs to the thread that created it.
#[derive(Default)]
pub struct RenderCache {
    fonts: Option<CachedFonts>,
    images: HashMap<String, ProbedFile>,
    decoded: HashMap<(String, u32, u32), Image>,
    /// The page's CSS animations and transitions (empty for a static page).
    pub(crate) animations: feather_style::Animations,
    /// When the animation timeline's time was 0; `None` keeps it at 0 (a
    /// still picture: the first frame, as the reftests take it).
    animation_clock: Option<Instant>,
}

impl RenderCache {
    /// An empty cache.
    pub fn new() -> RenderCache {
        RenderCache::default()
    }

    /// Drops cached font libraries, probed image files, and decoded bitmaps to
    /// reclaim memory while keeping the animation timeline intact.
    pub(crate) fn clear_cached_resources(&mut self) {
        self.fonts = None;
        self.images.clear();
        self.images.shrink_to_fit();
        self.decoded.clear();
        self.decoded.shrink_to_fit();
    }

    /// Makes the page's animations run on the wall clock from now.
    pub(crate) fn start_animation_clock(&mut self) {
        self.animation_clock.get_or_insert_with(Instant::now);
    }

    /// Moves the animation timeline to the wall clock's time; true if some
    /// element's animated style changed.
    pub(crate) fn tick_animations(&mut self) -> bool {
        match self.animation_clock {
            Some(clock) => {
                let now = clock.elapsed().as_secs_f64() * 1000.0;
                !self.animations.tick(now).changed.is_empty()
            }
            None => false,
        }
    }

    /// How long until the animations change something, if they will.
    pub(crate) fn animation_wakeup(&self) -> Option<Duration> {
        let next = self.animations.next_change()?;
        let now = self.animation_clock?.elapsed().as_secs_f64() * 1000.0;
        // At most about 60 frames a second.
        let wait = (next - now).clamp(16.0, 86_400_000.0);
        wait.is_finite().then(|| Duration::from_secs_f64(wait / 1000.0))
    }

    /// What the cache holds: picture files (count, bytes) and decoded
    /// bitmaps (count, pixel bytes), for the memory report.
    pub(crate) fn held(&self) -> ((usize, usize), (usize, usize)) {
        let files = self
            .images
            .values()
            .map(|file| match file {
                ProbedFile::Ok { bytes, .. } => bytes.len(),
                ProbedFile::Err(_) => 0,
            })
            .sum();
        let pixels = self
            .decoded
            .values()
            .map(|image| image.width() as usize * image.height() as usize * 4)
            .sum();
        ((self.images.len(), files), (self.decoded.len(), pixels))
    }

    /// The page's font library: its web fonts, shared through the
    /// process's font cache only with pages of the same `origin`.
    fn fonts_for(
        &mut self,
        page_fonts: &[LoadedFont],
        origin: &str,
    ) -> feather_gfx::Result<FontsReady> {
        if let Some(cached) = &self.fonts
            && cached.matches(page_fonts)
        {
            return Ok((Rc::clone(&cached.library), cached.rejected.clone()));
        }
        let mut library = FontLibrary::new()?;
        if !page_fonts.is_empty() {
            // At most 256 bytes; a longer origin shares the default partition
            // with nothing worse than an unshared cache key.
            let _ = library.set_partition(origin);
        }
        let mut rejected = Vec::new();
        for font in page_fonts {
            let face = FaceOverride::new(font.family.as_str())
                .weight(font.weight)
                .style(match font.slant {
                    Slant::Normal => FontStyle::Normal,
                    Slant::Italic => FontStyle::Italic,
                    Slant::Oblique => FontStyle::Oblique,
                });
            if let Err(error) = library.add_bytes_as(&font.bytes, &face) {
                rejected.push((font.url.clone(), error.to_string()));
            }
        }
        let library = Rc::new(library);
        let sources = page_fonts
            .iter()
            .map(|font| {
                (
                    font.family.clone(),
                    font.weight,
                    font.slant,
                    Arc::clone(&font.bytes),
                )
            })
            .collect();
        self.fonts = Some(CachedFonts {
            sources,
            library: Rc::clone(&library),
            rejected: rejected.clone(),
        });
        Ok((library, rejected))
    }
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

    /// Upright in vertical text, a "0" advances by the font's em box as
    /// layout sets it: the rounded ascent plus the rounded descent.
    fn upright_zero_advance(
        &self,
        families: &[FontFamily],
        size: f32,
        weight: u16,
        style: feather_style::FontStyle,
    ) -> Option<f32> {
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
        let metrics = Font::with_library(&desc, self.fonts).ok()?.metrics();
        let clean = |value: f32| {
            if value.is_finite() {
                value.max(0.0).round()
            } else {
                0.0
            }
        };
        Some(clean(metrics.ascent) + clean(metrics.descent))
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
    let mut cache = RenderCache::new();
    render_with_cache(page, client, options, &mut cache)
}

/// Like [`render`], reusing the page's [`FontLibrary`], fetched picture bytes,
/// and unchanged decoded bitmaps kept in `cache` so resizing or rescaling does
/// not re-fetch images or rebuild fonts.
pub fn render_with_cache(
    page: &Page,
    client: &Client,
    options: &RenderOptions,
    cache: &mut RenderCache,
) -> feather_gfx::Result<Rendered> {
    let mut transport = client;
    render_with_fetcher(page, &mut transport, options, cache)
}

pub(crate) fn render_with_fetcher(
    page: &Page,
    fetcher: &mut dyn ResourceFetcher,
    options: &RenderOptions,
    cache: &mut RenderCache,
) -> feather_gfx::Result<Rendered> {
    render_state(page, fetcher, options, cache, None, None)
}

/// The computed styles of `page` for a window of `options`, with what the
/// user is doing when `state` is given.
fn compute_styles(
    page: &Page,
    fonts: &FontLibrary,
    options: &RenderOptions,
    state: Option<&Interaction>,
    animations: &mut feather_style::Animations,
) -> Styles {
    let window = Viewport::new(options.width as f32, options.height as f32)
        .with_scripting(page.scripting_enabled)
        .with_emulated_media(options.media);
    let sheets: Vec<SheetRef<'_>> = page
        .sheets
        .iter()
        .filter_map(|sheet| sheet.style_ref(&window))
        .collect();
    let measured = Measured { fonts };
    let style_options = Options::new()
        .with_font_metrics(&measured)
        .with_document_base(page.base.href());
    match state {
        Some(state) => {
            let elements = FormElements {
                document: &page.document,
                forms: &state.forms,
            };
            feather_style::compute_animated(
                &page.document,
                &sheets,
                &window,
                &style_options,
                Some(&state.style_state(&elements)),
                animations,
            )
        }
        None => feather_style::compute_animated(
            &page.document,
            &sheets,
            &window,
            &style_options,
            None,
            animations,
        ),
    }
}

/// Only the styles of `page` with `state`: to tell whether hovering or
/// pressing something changes how the page looks before laying it out.
pub(crate) fn restyle(
    page: &Page,
    options: &RenderOptions,
    cache: &mut RenderCache,
    state: &Interaction,
) -> feather_gfx::Result<Styles> {
    let (fonts, _) = cache.fonts_for(&page.fonts, &page.url.origin())?;
    cache.tick_animations();
    Ok(compute_styles(page, &fonts, options, Some(state), &mut cache.animations))
}

/// Styles (unless `styles` already are), lays out and paints `page`, with
/// the user's hover, focus and form state when `state` is given.
pub(crate) fn render_state(
    page: &Page,
    fetcher: &mut dyn ResourceFetcher,
    options: &RenderOptions,
    cache: &mut RenderCache,
    state: Option<&Interaction>,
    styles: Option<Styles>,
) -> feather_gfx::Result<Rendered> {
    let mut timing = RenderTiming::default();
    let viewport = (options.width as f32, options.height as f32);

    // The fonts first: lengths in `ex` and `ch` are measured in them.
    let started = Instant::now();
    let (fonts, rejected_fonts) = cache.fonts_for(&page.fonts, &page.url.origin())?;
    timing.fonts = started.elapsed();

    let started = Instant::now();
    let styles = match styles {
        Some(styles) => styles,
        None => {
            cache.tick_animations();
            compute_styles(page, &fonts, options, state, &mut cache.animations)
        }
    };
    timing.style = started.elapsed();

    let started = Instant::now();
    let previous_decoded = std::mem::take(&mut cache.decoded);
    let mut images = PageImages::load_with_fetcher(
        fetcher,
        &page.document,
        &styles,
        &page.url,
        &page.base,
        &page.security,
        &SvgHost {
            sheets: &page.sheets,
            viewport: Viewport::new(options.width as f32, options.height as f32)
                .with_scripting(page.scripting_enabled)
                .with_emulated_media(options.media),
            fonts: Some(Rc::clone(&fonts)),
            scale: options.scale,
        },
        &mut cache.images,
        previous_decoded,
    );
    if let Some(script) = page.script.as_ref() {
        images.set_bitmaps(script.bitmaps());
    }
    timing.images = started.elapsed();

    let started = Instant::now();
    let layout = feather_layout::layout_scaled(
        &Input {
            document: &page.document,
            styles: &styles,
            viewport,
            fonts: &fonts,
            images: &images,
            forms: state.map(|state| &state.forms),
            focus: state.and_then(Interaction::focused),
            keep_text: false,
        },
        options.scale,
    );
    cache.decoded = images.finish_render();
    timing.layout = started.elapsed();

    let started = Instant::now();
    let mut surface = Surface::new(options.width, options.height, options.scale)?;
    layout.paint_document(&page.document, &mut surface, (0.0, 0.0))?;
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
