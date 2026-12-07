//! Feather's platform graphics layer: text measurement and drawing on Windows.
//!
//! Shaping, rasterisation, fonts and image codecs all come from Windows:
//! DirectWrite for text, Direct2D for drawing, the Windows Imaging Component
//! for decoding and encoding images. The calls live in C++ under `native/`
//! behind a small C ABI (`native/feather_gfx.h`); this crate is the safe
//! wrapper over it.
//!
//! # Units
//!
//! Lengths and positions are CSS pixels as `f32`, with y growing downwards.
//! A [`Surface`] has a size in device pixels and a scale factor: one CSS pixel
//! covers `scale` device pixels. Text measurement does not depend on the
//! scale. Colours are 8-bit sRGB with straight alpha.
//!
//! # Fonts
//!
//! [`Font::new`] uses the fonts installed in Windows. Fonts that come as
//! files or bytes (the Ahem test font, a page's `@font-face` fonts) are
//! loaded into a [`FontLibrary`], and [`Font::with_library`] looks there
//! first:
//!
//! ```no_run
//! use feather_gfx::{FaceOverride, Font, FontDesc, FontLibrary};
//!
//! # fn main() -> feather_gfx::Result<()> {
//! let mut library = FontLibrary::new()?;
//! // Under the font's own name:
//! library.add_file("conformance/wpt-css2/fonts/Ahem.ttf")?;
//! // @font-face { font-family: Heading; font-weight: 700; src: url(...) }
//! # let downloaded: Vec<u8> = Vec::new();
//! library.add_bytes_as(&downloaded, &FaceOverride::new("Heading").weight(700))?;
//!
//! let ahem = Font::with_library(&FontDesc::new(&["Ahem", "sans-serif"], 20.0), &library)?;
//! assert_eq!(ahem.width("XXXX")?, 80.0);
//! # Ok(())
//! # }
//! ```
//!
//! # Threads
//!
//! [`Font`], [`FontLibrary`], [`Surface`] and [`Image`] are
//! neither `Send` nor `Sync`: each belongs to the thread that created it. The
//! first one made on a thread initialises COM there and creates the thread's
//! Direct2D and WIC factories; they are released when the last one on that
//! thread is dropped (see [`Context`]). Several threads may each use the
//! crate independently. They share one font cache for the process (the
//! DirectWrite factory, installed fonts, loaded files, matched faces and
//! sizes), which is guarded by a lock; see [`font_cache_stats`].
//!
//! Do not park these objects in a `thread_local!`: they would be dropped
//! while the thread is exiting, when Windows holds its loader lock and COM
//! must not be shut down. Drop them before the thread ends.
//!
//! # Example
//!
//! ```
//! use feather_gfx::{Color, DisplayItem, Font, FontDesc, Rect, Surface};
//!
//! # fn main() -> feather_gfx::Result<()> {
//! let font = Font::new(&FontDesc::new(&["Segoe UI", "sans-serif"], 16.0))?;
//! let text = "Hello, world";
//! let measured = font.measure(text)?;
//! // The width of "Hello" without measuring again:
//! let hello = measured.advances[5] - measured.advances[0];
//! assert!(hello > 0.0 && hello < measured.width);
//!
//! let mut surface = Surface::new(200, 60, 1.0)?;
//! surface.draw(&[
//!     DisplayItem::Clear(Color::WHITE),
//!     DisplayItem::FillRect {
//!         rect: Rect::new(8.0, 8.0, measured.width + 8.0, 32.0),
//!         color: Color::rgb(230, 240, 255),
//!     },
//!     DisplayItem::Text {
//!         font: &font,
//!         text,
//!         x: 12.0,
//!         baseline: 12.0 + font.metrics().ascent,
//!         color: Color::BLACK,
//!     },
//! ])?;
//! let rgba = surface.read_pixels()?;
//! assert_eq!(rgba.len(), 200 * 60 * 4);
//! # Ok(())
//! # }
//! ```

mod cache;
mod context;
mod error;
mod ffi;
mod filter;
mod image;
mod library;
mod outline;
mod surface;
mod text;

pub use cache::{
    DEFAULT_GLYPH_BUDGET, FontCacheStats, GlyphCacheStats, font_cache_stats,
    set_default_glyph_budget, set_font_cache_budget, trim_font_cache,
};
pub use context::Context;
pub use error::{Error, ErrorKind, Result};
pub use filter::{
    FilterOp, MAX_FILTER_OPS, MAX_FILTER_PIXELS, MAX_FILTER_SIGMA, apply_filters_rgba,
};
pub use image::{Image, MAX_ENCODE_SIDE, encode_rgba_jpeg, encode_rgba_png};
pub use library::{FaceOverride, FontLibrary, FontSourceId, FontStyle, LoadedFace};
pub use outline::{
    FontFeature, FontStretch, InkBounds, MAX_OUTLINE_COMMANDS, MAX_RUN_FEATURES, PathCommand,
    RunOptions, ShapedRun,
};
pub use surface::{
    Color, DisplayItem, FillRule, GradientStop, ImageInterpolation, LayerStats, MAX_CLIP_CMDS,
    PathCmd, Rect, Sampling, Sides, Surface,
};
pub use text::{Font, FontDesc, FontMetrics, TextMetrics};

/// Private bytes committed by this process, for memory measurements.
pub fn process_private_bytes() -> u64 {
    ffi::fg_process_private_bytes()
}
