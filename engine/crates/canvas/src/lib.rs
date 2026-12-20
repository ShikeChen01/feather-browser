//! # `feather-canvas`
//!
//! Memory-efficient, clean-room HTML5 `<canvas>` 2D Rendering Context
//! (`CanvasRenderingContext2D`) in pure safe Rust.
//!
//! - Zero third-party dependencies (only `feather-css`, `feather-gfx` for text
//!   shaping and glyph outlines, and `std`).
//! - `#![forbid(unsafe_code)]`, panic-free on hostile inputs, strictly bounded
//!   backing allocations (`MAX_DIM`, `MAX_PIXELS`, `try_reserve_exact`), bounded
//!   state stack (`MAX_STATE_STACK`), and non-recursive iterative Bezier flattening.
//! - Internal premultiplied RGBA8 framebuffer with straight-alpha export
//!   ([`Canvas2D::to_straight_rgba`]) directly consumable by `feather_gfx::Image::from_rgba`.

#![forbid(unsafe_code)]
#![warn(missing_docs)]

mod filter;
pub mod font;
pub mod paint;
pub mod png;
pub mod path;
mod raster;
pub mod scan;
pub mod state;
pub mod svgpath;
pub mod text;

use std::fmt;
use std::rc::Rc;
use std::sync::Arc;

pub use feather_gfx::FontLibrary;
pub use filter::{MAX_FILTER_BLUR, MAX_FILTER_FUNCTIONS};
pub use font::{CanvasFont, DEFAULT_FONT_SIZE, FontStyle, LengthUnit};
pub use paint::{
    CanvasPattern, ConicGradient, GradientStop, LinearGradient, MAX_GRADIENT_STOPS, PaintStyle,
    RadialGradient, Repetition, Rgba, parse_css_color,
};
pub use path::{MAX_PATH_COMMANDS, Path2D, Point, Subpath};
pub use state::{
    CompositeOperation, Direction, FillRule, FontKerning, FontStretch, FontVariantCaps,
    ImageSmoothingQuality, LineCap, LineJoin, MAX_LINE_DASH_LEN, MAX_SHADOW_BLUR, MAX_STATE_STACK,
    TextAlign, TextBaseline, TextRendering, Transform2D,
};
pub use text::{MAX_TEXT_CHARS, TextMetrics};
pub use png::{encode_png, zlib_compress};
pub use svgpath::parse_svg_path;

use filter::FilterChain;
use paint::PaintSampler;
use state::{ClipMask, CssLength, DrawingState};
use text::TextEngine;

/// `PredefinedColorSpace` of a canvas's settings.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum ColorSpace {
    /// `srgb` (the default).
    #[default]
    Srgb,
    /// `display-p3`: accepted and reported; pixels are still sRGB here.
    DisplayP3,
}

impl ColorSpace {
    /// The IDL keyword.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Srgb => "srgb",
            Self::DisplayP3 => "display-p3",
        }
    }
}

/// `CanvasRenderingContext2DSettings`: what `getContext("2d", ...)` was
/// given, as `getContextAttributes()` returns it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ContextAttributes {
    /// `alpha`: `false` makes the canvas opaque (black where nothing is drawn).
    pub alpha: bool,
    /// `desynchronized`: reported only.
    pub desynchronized: bool,
    /// `colorSpace`.
    pub color_space: ColorSpace,
    /// `willReadFrequently`: reported only (pixels are always in memory here).
    pub will_read_frequently: bool,
}

impl Default for ContextAttributes {
    fn default() -> Self {
        Self {
            alpha: true,
            desynchronized: false,
            color_space: ColorSpace::Srgb,
            will_read_frequently: false,
        }
    }
}

/// Maximum permitted width or height (in pixels) for a [`Canvas2D`] or [`ImageData`].
pub const MAX_DIM: u32 = 16_384;

/// Maximum permitted total pixel count (`64M` pixels = `256 MiB` RGBA8) for a [`Canvas2D`]
/// or [`ImageData`].
pub const MAX_PIXELS: usize = 64 * 1024 * 1024;

/// Errors returned by [`Canvas2D`], [`ImageData`], path, and gradient APIs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CanvasError {
    /// Requested dimensions or counts exceed safety limits ([`MAX_DIM`], [`MAX_PIXELS`], etc.).
    TooLarge,
    /// Backing memory allocation failed (`try_reserve_exact`).
    OutOfMemory,
    /// Argument violated HTML Canvas `IndexSizeError` bounds (e.g. negative radius,
    /// zero `ImageData` dimension, or gradient stop outside `0.0..=1.0`).
    IndexSize,
    /// A required numeric argument was non-finite (`NaN` or `Infinity`).
    InvalidArgument,
    /// A CSS color string could not be parsed.
    InvalidColor,
    /// Provided RGBA byte buffer length did not equal `width * height * 4`.
    InvalidDataLength,
}

impl fmt::Display for CanvasError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooLarge => f.write_str("canvas dimensions or element count exceed limits"),
            Self::OutOfMemory => f.write_str("failed to allocate canvas backing memory"),
            Self::IndexSize => f.write_str("canvas argument out of valid range (IndexSizeError)"),
            Self::InvalidArgument => f.write_str("non-finite or invalid canvas argument"),
            Self::InvalidColor => f.write_str("invalid CSS color string"),
            Self::InvalidDataLength => {
                f.write_str("RGBA buffer length does not match width * height * 4")
            }
        }
    }
}

impl std::error::Error for CanvasError {}

/// Straight-alpha RGBA8 pixel buffer matching HTML5 Canvas `ImageData`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImageData {
    width: u32,
    height: u32,
    data: Vec<u8>,
}

impl ImageData {
    /// Allocates a new transparent-black `ImageData` of size `width x height`.
    ///
    /// Returns [`CanvasError::IndexSize`] if `width == 0 || height == 0`,
    /// [`CanvasError::TooLarge`] if limits are exceeded, or [`CanvasError::OutOfMemory`].
    pub fn new(width: u32, height: u32) -> Result<Self, CanvasError> {
        if width == 0 || height == 0 {
            return Err(CanvasError::IndexSize);
        }
        let byte_len = validated_rgba_byte_len(width, height)?;
        let mut data = Vec::new();
        data.try_reserve_exact(byte_len)
            .map_err(|_| CanvasError::OutOfMemory)?;
        data.resize(byte_len, 0);
        Ok(Self {
            width,
            height,
            data,
        })
    }

    /// Wraps an existing straight-alpha RGBA8 byte buffer as [`ImageData`].
    pub fn from_rgba(width: u32, height: u32, data: Vec<u8>) -> Result<Self, CanvasError> {
        if width == 0 || height == 0 {
            return Err(CanvasError::IndexSize);
        }
        let expected = validated_rgba_byte_len(width, height)?;
        if data.len() != expected {
            return Err(CanvasError::InvalidDataLength);
        }
        Ok(Self {
            width,
            height,
            data,
        })
    }

    /// Width in pixels.
    #[inline]
    pub const fn width(&self) -> u32 {
        self.width
    }

    /// Height in pixels.
    #[inline]
    pub const fn height(&self) -> u32 {
        self.height
    }

    /// Straight-alpha RGBA8 pixels (`width * height * 4` bytes).
    #[inline]
    pub fn data(&self) -> &[u8] {
        &self.data
    }

    /// Mutable straight-alpha RGBA8 pixels (`width * height * 4` bytes).
    #[inline]
    pub fn data_mut(&mut self) -> &mut [u8] {
        &mut self.data
    }

    /// Consumes this `ImageData` and returns the underlying straight-alpha RGBA8 buffer.
    #[inline]
    pub fn into_rgba(self) -> Vec<u8> {
        self.data
    }

    /// Reads the straight-alpha pixel at `(x, y)`, or `None` if out of bounds.
    #[inline]
    pub fn pixel(&self, x: u32, y: u32) -> Option<Rgba> {
        if x >= self.width || y >= self.height {
            return None;
        }
        let off = ((y as usize) * (self.width as usize) + (x as usize)) * 4;
        Some(Rgba::new(
            self.data[off],
            self.data[off + 1],
            self.data[off + 2],
            self.data[off + 3],
        ))
    }

    /// Sets the straight-alpha pixel at `(x, y)`. Out-of-bounds writes are ignored.
    #[inline]
    pub fn set_pixel(&mut self, x: u32, y: u32, color: Rgba) {
        if x >= self.width || y >= self.height {
            return;
        }
        let off = ((y as usize) * (self.width as usize) + (x as usize)) * 4;
        self.data[off] = color.r;
        self.data[off + 1] = color.g;
        self.data[off + 2] = color.b;
        self.data[off + 3] = color.a;
    }
}

fn validated_rgba_byte_len(width: u32, height: u32) -> Result<usize, CanvasError> {
    if width > MAX_DIM || height > MAX_DIM {
        return Err(CanvasError::TooLarge);
    }
    let pixels = u64::from(width) * u64::from(height);
    if pixels > MAX_PIXELS as u64 {
        return Err(CanvasError::TooLarge);
    }
    let px_usize = usize::try_from(pixels).map_err(|_| CanvasError::TooLarge)?;
    px_usize.checked_mul(4).ok_or(CanvasError::TooLarge)
}

/// HTML5 `<canvas>` 2D Rendering Context (`CanvasRenderingContext2D`).
///
/// Maintains a bounded premultiplied RGBA8 backing bitmap, drawing state stack,
/// clipping region stack, and current vector path.
pub struct Canvas2D {
    width: u32,
    height: u32,
    /// Premultiplied RGBA8 framebuffer (`width * height * 4` bytes).
    pixels: Vec<u8>,
    /// Reusable per-scanline coverage buffer (`width` entries).
    row_cov: Vec<f32>,
    /// Active drawing state.
    state: DrawingState,
    /// Saved drawing states (capped at [`MAX_STATE_STACK`]).
    state_stack: Vec<DrawingState>,
    /// Current path stored in device/canvas coordinates per HTML5 Canvas 2D spec.
    current_path: Path2D,
    /// Fonts for text, and the last one made.
    text: TextEngine,
    /// The canvas element's direction, for `direction = "inherit"`.
    element_rtl: bool,
    /// The settings the context was created with.
    attributes: ContextAttributes,
    /// Made by [`Self::new_lazy`]: `pixels` is empty until the first
    /// operation that writes a pixel, and given back by `reset` and
    /// `resize`.
    lazy: bool,
}

impl fmt::Debug for Canvas2D {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Canvas2D")
            .field("width", &self.width)
            .field("height", &self.height)
            .field("save_depth", &self.state_stack.len())
            .finish()
    }
}

impl Canvas2D {
    /// Creates a new transparent-black [`Canvas2D`] with dimensions `width x height`.
    ///
    /// Returns [`CanvasError::TooLarge`] if `width > MAX_DIM`, `height > MAX_DIM`, or
    /// `width * height > MAX_PIXELS`, and [`CanvasError::OutOfMemory`] if allocation fails.
    pub fn new(width: u32, height: u32) -> Result<Self, CanvasError> {
        Self::with_attributes(width, height, ContextAttributes::default())
    }

    /// Like [`Self::new`], with `getContext("2d", settings)`'s settings. A
    /// canvas with `alpha: false` starts opaque black and stays opaque.
    pub fn with_attributes(
        width: u32,
        height: u32,
        attributes: ContextAttributes,
    ) -> Result<Self, CanvasError> {
        let (pixels, row_cov) = alloc_backing(width, height)?;
        let mut canvas = Self {
            width,
            height,
            pixels,
            row_cov,
            state: DrawingState::default(),
            state_stack: Vec::new(),
            current_path: Path2D::new(),
            text: TextEngine::default(),
            element_rtl: false,
            attributes,
            lazy: false,
        };
        canvas.make_opaque();
        Ok(canvas)
    }

    /// Like [`Self::with_attributes`], but the bitmap (four bytes a pixel)
    /// is allocated only when something is first drawn: a canvas that is
    /// only measured, or never drawn on, holds no pixels. The size is
    /// checked against [`MAX_DIM`] and [`MAX_PIXELS`] here; a failed
    /// allocation later makes that drawing do nothing
    /// ([`Self::is_allocated`] stays false).
    pub fn new_lazy(
        width: u32,
        height: u32,
        attributes: ContextAttributes,
    ) -> Result<Self, CanvasError> {
        validated_rgba_byte_len(width, height)?;
        let mut row_cov = Vec::new();
        row_cov
            .try_reserve_exact(width as usize)
            .map_err(|_| CanvasError::OutOfMemory)?;
        row_cov.resize(width as usize, 0.0f32);
        Ok(Self {
            width,
            height,
            pixels: Vec::new(),
            row_cov,
            state: DrawingState::default(),
            state_stack: Vec::new(),
            current_path: Path2D::new(),
            text: TextEngine::default(),
            element_rtl: false,
            attributes,
            lazy: true,
        })
    }

    /// Whether the bitmap is in memory (always, but for a [`Self::new_lazy`]
    /// canvas nothing has been drawn on since it was made, reset or resized).
    #[inline]
    pub fn is_allocated(&self) -> bool {
        !self.pixels.is_empty() || self.width == 0 || self.height == 0
    }

    /// The bitmap's size in bytes while it is in memory.
    #[inline]
    pub fn backing_bytes(&self) -> usize {
        self.pixels.capacity()
    }

    /// Makes sure the bitmap is in memory before a pixel is written;
    /// false if it cannot be (out of memory), and the drawing is skipped.
    fn ensure_backing(&mut self) -> bool {
        if self.width == 0 || self.height == 0 {
            return false;
        }
        if !self.pixels.is_empty() {
            return true;
        }
        let Ok(len) = validated_rgba_byte_len(self.width, self.height) else {
            return false;
        };
        let mut pixels = Vec::new();
        if pixels.try_reserve_exact(len).is_err() {
            return false;
        }
        pixels.resize(len, 0);
        self.pixels = pixels;
        self.make_opaque();
        true
    }

    /// Resizes the canvas to `width x height`, clearing pixels and resetting all drawing
    /// state, saved stack frames, clipping masks, and current path (per HTML Canvas spec).
    ///
    /// If validation or allocation fails, the existing canvas remains unmodified.
    pub fn resize(&mut self, width: u32, height: u32) -> Result<(), CanvasError> {
        if self.lazy {
            validated_rgba_byte_len(width, height)?;
            let mut row_cov = Vec::new();
            row_cov
                .try_reserve_exact(width as usize)
                .map_err(|_| CanvasError::OutOfMemory)?;
            row_cov.resize(width as usize, 0.0f32);
            self.width = width;
            self.height = height;
            self.pixels = Vec::new();
            self.row_cov = row_cov;
            self.state = DrawingState::default();
            self.state_stack.clear();
            self.current_path.clear();
            return Ok(());
        }
        let (pixels, row_cov) = alloc_backing(width, height)?;
        self.width = width;
        self.height = height;
        self.pixels = pixels;
        self.row_cov = row_cov;
        self.state = DrawingState::default();
        self.state_stack.clear();
        self.current_path.clear();
        self.make_opaque();
        Ok(())
    }

    /// `reset()`: clears the bitmap to transparent black (opaque black for
    /// an `alpha: false` canvas), empties the current path and the state
    /// stack, and puts every drawing state attribute back to its initial
    /// value. The size, settings and font library stay.
    pub fn reset(&mut self) {
        if self.lazy {
            self.pixels = Vec::new();
        }
        self.pixels.fill(0);
        self.state = DrawingState::default();
        self.state_stack.clear();
        self.current_path.clear();
        self.make_opaque();
    }

    /// `getContextAttributes()`.
    #[inline]
    pub fn get_context_attributes(&self) -> ContextAttributes {
        self.attributes
    }

    /// Fonts loaded for this canvas's document (`@font-face`, or Ahem in
    /// tests). Families are looked up there before the installed fonts.
    pub fn set_font_library(&mut self, library: Option<Rc<FontLibrary>>) {
        self.text.set_library(library);
    }

    /// The canvas element's direction, which `direction = "inherit"` uses
    /// (left to right when not set).
    pub fn set_element_direction_rtl(&mut self, rtl: bool) {
        self.element_rtl = rtl;
    }

    /// An `alpha: false` canvas has every pixel opaque: what was drawn is
    /// composited onto black.
    fn make_opaque(&mut self) {
        if self.attributes.alpha {
            return;
        }
        for px in self.pixels.chunks_exact_mut(4) {
            px[3] = 255;
        }
    }

    /// Called after every operation that writes pixels.
    #[inline]
    fn after_draw(&mut self) {
        if !self.attributes.alpha {
            self.make_opaque();
        }
    }

    /// Canvas width in pixels.
    #[inline]
    pub const fn width(&self) -> u32 {
        self.width
    }

    /// Canvas height in pixels.
    #[inline]
    pub const fn height(&self) -> u32 {
        self.height
    }

    /// Returns the internal premultiplied RGBA8 backing slice (`width * height * 4` bytes).
    #[inline]
    pub fn premultiplied_rgba(&self) -> &[u8] {
        &self.pixels
    }

    /// Converts the internal premultiplied framebuffer into straight-alpha RGBA8 bytes,
    /// directly consumable by `feather_gfx::Image::from_rgba`.
    ///
    /// Fallible variant: [`Self::try_to_straight_rgba`].
    pub fn to_straight_rgba(&self) -> Vec<u8> {
        self.try_to_straight_rgba().unwrap_or_default()
    }

    /// Fallibly converts the internal premultiplied framebuffer into straight-alpha RGBA8 bytes.
    pub fn try_to_straight_rgba(&self) -> Result<Vec<u8>, CanvasError> {
        let mut out = Vec::new();
        if self.pixels.is_empty() {
            // Not drawn on yet: transparent (or, opaque, black) pixels.
            let len = validated_rgba_byte_len(self.width, self.height)?;
            out.try_reserve_exact(len)
                .map_err(|_| CanvasError::OutOfMemory)?;
            out.resize(len, 0);
            if !self.attributes.alpha {
                for px in out.chunks_exact_mut(4) {
                    px[3] = 255;
                }
            }
            return Ok(out);
        }
        out.try_reserve_exact(self.pixels.len())
            .map_err(|_| CanvasError::OutOfMemory)?;
        for px in self.pixels.chunks_exact(4) {
            let c = Rgba::from_premul_u8([px[0], px[1], px[2], px[3]]);
            out.push(c.r);
            out.push(c.g);
            out.push(c.b);
            out.push(c.a);
        }
        Ok(out)
    }

    /// Reads the straight-alpha pixel at canvas coordinate `(x, y)`, or `None` if out of bounds.
    #[inline]
    pub fn pixel(&self, x: u32, y: u32) -> Option<Rgba> {
        if x >= self.width || y >= self.height {
            return None;
        }
        if self.pixels.is_empty() {
            return Some(Rgba::new(0, 0, 0, if self.attributes.alpha { 0 } else { 255 }));
        }
        let off = ((y as usize) * (self.width as usize) + (x as usize)) * 4;
        Some(Rgba::from_premul_u8([
            self.pixels[off],
            self.pixels[off + 1],
            self.pixels[off + 2],
            self.pixels[off + 3],
        ]))
    }

    /// Allocates a new transparent-black [`ImageData`] of size `width x height`.
    pub fn create_image_data(&self, width: u32, height: u32) -> Result<ImageData, CanvasError> {
        ImageData::new(width, height)
    }

    /// Copies a rectangular region `(sx, sy, sw, sh)` of the canvas into straight-alpha
    /// [`ImageData`], filling out-of-bounds pixels with transparent black (per HTML Canvas spec).
    ///
    /// Negative `sw` or `sh` flip the origin cleanly per spec; zero `sw` or `sh` returns
    /// [`CanvasError::IndexSize`].
    pub fn get_image_data(
        &self,
        sx: i32,
        sy: i32,
        sw: i32,
        sh: i32,
    ) -> Result<ImageData, CanvasError> {
        if sw == 0 || sh == 0 {
            return Err(CanvasError::IndexSize);
        }
        let (x0, w64) = if sw < 0 {
            (i64::from(sx) + i64::from(sw), -i64::from(sw))
        } else {
            (i64::from(sx), i64::from(sw))
        };
        let (y0, h64) = if sh < 0 {
            (i64::from(sy) + i64::from(sh), -i64::from(sh))
        } else {
            (i64::from(sy), i64::from(sh))
        };

        let w = u32::try_from(w64).map_err(|_| CanvasError::TooLarge)?;
        let h = u32::try_from(h64).map_err(|_| CanvasError::TooLarge)?;
        let mut img = ImageData::new(w, h)?;
        if self.pixels.is_empty() {
            if !self.attributes.alpha {
                let (cw, ch) = (i64::from(self.width), i64::from(self.height));
                for dy in 0..h {
                    let cy = y0 + i64::from(dy);
                    for dx in 0..w {
                        let cx = x0 + i64::from(dx);
                        if (0..cw).contains(&cx) && (0..ch).contains(&cy) {
                            img.set_pixel(dx, dy, Rgba::new(0, 0, 0, 255));
                        }
                    }
                }
            }
            return Ok(img);
        }

        let cw = i64::from(self.width);
        let ch = i64::from(self.height);
        for dy in 0..h {
            let cy = y0 + i64::from(dy);
            if cy < 0 || cy >= ch {
                continue;
            }
            let src_row = (cy as usize) * (self.width as usize);
            let dst_row = (dy as usize) * (w as usize);
            for dx in 0..w {
                let cx = x0 + i64::from(dx);
                if cx < 0 || cx >= cw {
                    continue;
                }
                let src_off = (src_row + cx as usize) * 4;
                let dst_off = (dst_row + dx as usize) * 4;
                let c = Rgba::from_premul_u8([
                    self.pixels[src_off],
                    self.pixels[src_off + 1],
                    self.pixels[src_off + 2],
                    self.pixels[src_off + 3],
                ]);
                img.data[dst_off] = c.r;
                img.data[dst_off + 1] = c.g;
                img.data[dst_off + 2] = c.b;
                img.data[dst_off + 3] = c.a;
            }
        }
        Ok(img)
    }

    /// Writes `image` pixels directly to the canvas at `(dx, dy)`, ignoring CTM, clip,
    /// `global_alpha`, shadows, and compositing (per HTML Canvas spec).
    pub fn put_image_data(&mut self, image: &ImageData, dx: i32, dy: i32) {
        let w = i32::try_from(image.width).unwrap_or(i32::MAX);
        let h = i32::try_from(image.height).unwrap_or(i32::MAX);
        self.put_image_data_dirty(image, dx, dy, 0, 0, w, h);
    }

    /// Writes the dirty rectangle `(dirty_x, dirty_y, dirty_w, dirty_h)` of `image` directly
    /// to the canvas offset by `(dx, dy)` (exact HTML Canvas spec `putImageData` 7-arg form).
    #[allow(clippy::too_many_arguments)]
    pub fn put_image_data_dirty(
        &mut self,
        image: &ImageData,
        dx: i32,
        dy: i32,
        dirty_x: i32,
        dirty_y: i32,
        dirty_w: i32,
        dirty_h: i32,
    ) {
        if self.width == 0 || self.height == 0 || image.width == 0 || image.height == 0 {
            return;
        }
        if !self.ensure_backing() {
            return;
        }
        let (rx0, rw) = if dirty_w < 0 {
            (i64::from(dirty_x) + i64::from(dirty_w), -i64::from(dirty_w))
        } else {
            (i64::from(dirty_x), i64::from(dirty_w))
        };
        let (ry0, rh) = if dirty_h < 0 {
            (i64::from(dirty_y) + i64::from(dirty_h), -i64::from(dirty_h))
        } else {
            (i64::from(dirty_y), i64::from(dirty_h))
        };

        let sx0 = rx0.max(0);
        let sy0 = ry0.max(0);
        let sx1 = (rx0 + rw).min(i64::from(image.width));
        let sy1 = (ry0 + rh).min(i64::from(image.height));
        if sx0 >= sx1 || sy0 >= sy1 {
            return;
        }

        let dx64 = i64::from(dx);
        let dy64 = i64::from(dy);
        let cw = i64::from(self.width);
        let ch = i64::from(self.height);
        let iw = image.width as usize;

        for sy in sy0..sy1 {
            let ty = dy64 + sy;
            if ty < 0 || ty >= ch {
                continue;
            }
            let dst_row = (ty as usize) * (self.width as usize);
            let src_row = (sy as usize) * iw;
            for sx in sx0..sx1 {
                let tx = dx64 + sx;
                if tx < 0 || tx >= cw {
                    continue;
                }
                let src_off = (src_row + sx as usize) * 4;
                let dst_off = (dst_row + tx as usize) * 4;
                let c = Rgba::new(
                    image.data[src_off],
                    image.data[src_off + 1],
                    image.data[src_off + 2],
                    image.data[src_off + 3],
                );
                let pm = c.to_premul_u8();
                self.pixels[dst_off] = pm[0];
                self.pixels[dst_off + 1] = pm[1];
                self.pixels[dst_off + 2] = pm[2];
                self.pixels[dst_off + 3] = pm[3];
            }
        }
        self.after_draw();
    }

    // ========================================================================
    // State Stack
    // ========================================================================

    /// Pushes a copy of the current drawing state onto the state stack.
    ///
    /// Capped at [`MAX_STATE_STACK`] frames to guarantee bounded memory; further `save()`
    /// calls beyond the cap are silently ignored without panicking.
    pub fn save(&mut self) {
        if self.state_stack.len() < MAX_STATE_STACK {
            self.state_stack.push(self.state.clone());
        }
    }

    /// Pops the most recently saved drawing state and restores it.
    ///
    /// If the stack is empty, this is a no-op (per HTML Canvas spec).
    pub fn restore(&mut self) {
        if let Some(prev) = self.state_stack.pop() {
            self.state = prev;
        }
    }

    /// Returns the number of frames currently stored on the state stack.
    #[inline]
    pub fn save_depth(&self) -> usize {
        self.state_stack.len()
    }

    // ========================================================================
    // 2D Affine Transform
    // ========================================================================

    /// Post-multiplies the current transformation matrix by `[a, b, c, d, e, f]`.
    /// Non-finite arguments are ignored per HTML Canvas spec.
    pub fn transform(&mut self, a: f64, b: f64, c: f64, d: f64, e: f64, f: f64) {
        let m = Transform2D::new(a, b, c, d, e, f);
        if !m.is_finite() {
            return;
        }
        let next = self.state.transform.multiply(m);
        if next.is_finite() {
            self.state.transform = next;
        }
    }

    /// Replaces the current transformation matrix with `[a, b, c, d, e, f]`.
    /// Non-finite arguments are ignored per HTML Canvas spec.
    pub fn set_transform(&mut self, a: f64, b: f64, c: f64, d: f64, e: f64, f: f64) {
        let m = Transform2D::new(a, b, c, d, e, f);
        if m.is_finite() {
            self.state.transform = m;
        }
    }

    /// Resets the current transformation matrix to the identity matrix.
    #[inline]
    pub fn reset_transform(&mut self) {
        self.state.transform = Transform2D::IDENTITY;
    }

    /// Translates the current coordinate system by `(x, y)`. Non-finite values are ignored.
    pub fn translate(&mut self, x: f64, y: f64) {
        if !x.is_finite() || !y.is_finite() {
            return;
        }
        let next = self
            .state
            .transform
            .multiply(Transform2D::translation(x, y));
        if next.is_finite() {
            self.state.transform = next;
        }
    }

    /// Scales the current coordinate system by `(x, y)`. Non-finite values are ignored.
    pub fn scale(&mut self, x: f64, y: f64) {
        if !x.is_finite() || !y.is_finite() {
            return;
        }
        let next = self.state.transform.multiply(Transform2D::scaling(x, y));
        if next.is_finite() {
            self.state.transform = next;
        }
    }

    /// Rotates the current coordinate system clockwise by `radians`. Non-finite values are ignored.
    pub fn rotate(&mut self, radians: f64) {
        if !radians.is_finite() {
            return;
        }
        let next = self
            .state
            .transform
            .multiply(Transform2D::rotation(radians));
        if next.is_finite() {
            self.state.transform = next;
        }
    }

    /// Returns the current transformation matrix as `[a, b, c, d, e, f]`.
    #[inline]
    pub fn get_transform(&self) -> [f64; 6] {
        self.state.transform.to_array()
    }

    // ========================================================================
    // Paint, Alpha, Compositing, Line Styling, and Shadows
    // ========================================================================

    /// Returns the active fill paint style.
    #[inline]
    pub fn fill_style(&self) -> &PaintStyle {
        &self.state.fill_style
    }

    /// Sets the active fill paint style (color, linear gradient, or radial gradient).
    #[inline]
    pub fn set_fill_style(&mut self, style: impl Into<PaintStyle>) {
        self.state.fill_style = style.into();
    }

    /// Parses a CSS color string using `feather-css` and sets it as the fill style.
    ///
    /// Invalid color strings are ignored per HTML Canvas spec and return `false`.
    pub fn set_fill_style_css(&mut self, css: &str) -> bool {
        if let Some(color) = parse_css_color(css) {
            self.state.fill_style = PaintStyle::Color(color);
            true
        } else {
            false
        }
    }

    /// Returns the active stroke paint style.
    #[inline]
    pub fn stroke_style(&self) -> &PaintStyle {
        &self.state.stroke_style
    }

    /// Sets the active stroke paint style (color, linear gradient, or radial gradient).
    #[inline]
    pub fn set_stroke_style(&mut self, style: impl Into<PaintStyle>) {
        self.state.stroke_style = style.into();
    }

    /// Parses a CSS color string using `feather-css` and sets it as the stroke style.
    ///
    /// Invalid color strings are ignored per HTML Canvas spec and return `false`.
    pub fn set_stroke_style_css(&mut self, css: &str) -> bool {
        if let Some(color) = parse_css_color(css) {
            self.state.stroke_style = PaintStyle::Color(color);
            true
        } else {
            false
        }
    }

    /// Creates a [`LinearGradient`] between `(x0, y0)` and `(x1, y1)`.
    pub fn create_linear_gradient(
        &self,
        x0: f64,
        y0: f64,
        x1: f64,
        y1: f64,
    ) -> Result<LinearGradient, CanvasError> {
        LinearGradient::new(x0, y0, x1, y1)
    }

    /// Creates a [`RadialGradient`] from circle `(x0, y0, r0)` to circle `(x1, y1, r1)`.
    pub fn create_radial_gradient(
        &self,
        x0: f64,
        y0: f64,
        r0: f64,
        x1: f64,
        y1: f64,
        r1: f64,
    ) -> Result<RadialGradient, CanvasError> {
        RadialGradient::new(x0, y0, r0, x1, y1, r1)
    }

    /// Returns the current global alpha (`0.0..=1.0`).
    #[inline]
    pub fn global_alpha(&self) -> f64 {
        self.state.global_alpha
    }

    /// Sets global alpha (`0.0..=1.0`). Out-of-range or non-finite values are ignored per spec.
    #[inline]
    pub fn set_global_alpha(&mut self, alpha: f64) {
        if alpha.is_finite() && (0.0..=1.0).contains(&alpha) {
            self.state.global_alpha = alpha;
        }
    }

    /// Returns the current Porter-Duff compositing operator.
    #[inline]
    pub fn global_composite_operation(&self) -> CompositeOperation {
        self.state.global_composite_operation
    }

    /// Sets the Porter-Duff compositing operator.
    #[inline]
    pub fn set_global_composite_operation(&mut self, op: CompositeOperation) {
        self.state.global_composite_operation = op;
    }

    /// Parses a Canvas 2D compositing keyword (e.g. `"source-over"`, `"xor"`) and sets it.
    /// Unknown keywords are ignored and return `false`.
    pub fn set_global_composite_operation_str(&mut self, op: &str) -> bool {
        if let Some(parsed) = CompositeOperation::from_css_str(op) {
            self.state.global_composite_operation = parsed;
            true
        } else {
            false
        }
    }

    /// Returns the active stroke line width.
    #[inline]
    pub fn line_width(&self) -> f64 {
        self.state.line_width
    }

    /// Sets the stroke line width. Non-finite or `<= 0.0` values are ignored per spec.
    #[inline]
    pub fn set_line_width(&mut self, width: f64) {
        if width.is_finite() && width > 0.0 {
            self.state.line_width = width;
        }
    }

    /// Returns the active stroke line cap style.
    #[inline]
    pub fn line_cap(&self) -> LineCap {
        self.state.line_cap
    }

    /// Sets the stroke line cap style.
    #[inline]
    pub fn set_line_cap(&mut self, cap: LineCap) {
        self.state.line_cap = cap;
    }

    /// Returns the active stroke line join style.
    #[inline]
    pub fn line_join(&self) -> LineJoin {
        self.state.line_join
    }

    /// Sets the stroke line join style.
    #[inline]
    pub fn set_line_join(&mut self, join: LineJoin) {
        self.state.line_join = join;
    }

    /// Returns the active miter limit ratio.
    #[inline]
    pub fn miter_limit(&self) -> f64 {
        self.state.miter_limit
    }

    /// Sets the miter limit ratio. Non-finite or `<= 0.0` values are ignored per spec.
    #[inline]
    pub fn set_miter_limit(&mut self, limit: f64) {
        if limit.is_finite() && limit > 0.0 {
            self.state.miter_limit = limit;
        }
    }

    /// Returns the current line dash pattern (always empty or even-length per spec).
    #[inline]
    pub fn get_line_dash(&self) -> &[f64] {
        &self.state.line_dash
    }

    /// Sets the line dash pattern.
    ///
    /// Per HTML Canvas spec:
    /// - If any entry is non-finite or `< 0.0`, the call is ignored without mutating state.
    /// - Odd-length arrays are duplicated to form an even-length repeating pattern.
    /// - Lists longer than [`MAX_LINE_DASH_LEN`] are safely ignored to bound memory.
    pub fn set_line_dash(&mut self, segments: &[f64]) {
        if segments.len() > MAX_LINE_DASH_LEN {
            return;
        }
        if !segments.iter().all(|&v| v.is_finite() && v >= 0.0) {
            return;
        }
        if segments.is_empty() {
            self.state.line_dash.clear();
            return;
        }
        let cap = if segments.len().is_multiple_of(2) {
            segments.len()
        } else {
            segments.len() * 2
        };
        let mut out = Vec::with_capacity(cap);
        out.extend_from_slice(segments);
        if !segments.len().is_multiple_of(2) {
            out.extend_from_slice(segments);
        }
        self.state.line_dash = out;
    }

    /// Returns the active line dash offset.
    #[inline]
    pub fn line_dash_offset(&self) -> f64 {
        self.state.line_dash_offset
    }

    /// Sets the line dash offset. Non-finite values are ignored per spec.
    #[inline]
    pub fn set_line_dash_offset(&mut self, offset: f64) {
        if offset.is_finite() {
            self.state.line_dash_offset = offset;
        }
    }

    /// Returns the active drop shadow color.
    #[inline]
    pub fn shadow_color(&self) -> Rgba {
        self.state.shadow_color
    }

    /// Sets the drop shadow color.
    #[inline]
    pub fn set_shadow_color(&mut self, color: Rgba) {
        self.state.shadow_color = color;
    }

    /// Parses a CSS color string via `feather-css` and sets it as the shadow color.
    pub fn set_shadow_color_css(&mut self, css: &str) -> bool {
        if let Some(color) = parse_css_color(css) {
            self.state.shadow_color = color;
            true
        } else {
            false
        }
    }

    /// Returns the active drop shadow blur level.
    #[inline]
    pub fn shadow_blur(&self) -> f64 {
        self.state.shadow_blur
    }

    /// Sets the drop shadow blur level. Non-finite or `< 0.0` values are ignored per spec.
    #[inline]
    pub fn set_shadow_blur(&mut self, blur: f64) {
        if blur.is_finite() && blur >= 0.0 {
            self.state.shadow_blur = blur;
        }
    }

    /// Returns the horizontal shadow offset in device pixels.
    #[inline]
    pub fn shadow_offset_x(&self) -> f64 {
        self.state.shadow_offset_x
    }

    /// Sets the horizontal shadow offset in device pixels. Non-finite values are ignored.
    #[inline]
    pub fn set_shadow_offset_x(&mut self, offset_x: f64) {
        if offset_x.is_finite() {
            self.state.shadow_offset_x = offset_x;
        }
    }

    /// Returns the vertical shadow offset in device pixels.
    #[inline]
    pub fn shadow_offset_y(&self) -> f64 {
        self.state.shadow_offset_y
    }

    /// Sets the vertical shadow offset in device pixels. Non-finite values are ignored.
    #[inline]
    pub fn set_shadow_offset_y(&mut self, offset_y: f64) {
        if offset_y.is_finite() {
            self.state.shadow_offset_y = offset_y;
        }
    }

    // ========================================================================
    // Patterns, Conic Gradients, Filters, Image Smoothing
    // ========================================================================

    /// `createConicGradient(startAngle, x, y)`.
    pub fn create_conic_gradient(
        &self,
        start_angle: f64,
        x: f64,
        y: f64,
    ) -> Result<ConicGradient, CanvasError> {
        ConicGradient::new(start_angle, x, y)
    }

    /// `createPattern(image, repetition)`: a pattern of a snapshot of
    /// `image`. An unknown `repetition` is the spec's `SyntaxError`
    /// ([`CanvasError::InvalidArgument`]).
    pub fn create_pattern(
        &self,
        image: &ImageData,
        repetition: &str,
    ) -> Result<CanvasPattern, CanvasError> {
        let rep = Repetition::from_css_str(repetition).ok_or(CanvasError::InvalidArgument)?;
        Ok(CanvasPattern::new(image.clone(), rep))
    }

    /// `createPattern(canvas, repetition)`: a pattern of this canvas's pixels
    /// as they are now.
    pub fn create_pattern_from_canvas(
        &self,
        repetition: &str,
    ) -> Result<CanvasPattern, CanvasError> {
        let rep = Repetition::from_css_str(repetition).ok_or(CanvasError::InvalidArgument)?;
        let w = i32::try_from(self.width).map_err(|_| CanvasError::TooLarge)?;
        let h = i32::try_from(self.height).map_err(|_| CanvasError::TooLarge)?;
        Ok(CanvasPattern::new(self.get_image_data(0, 0, w, h)?, rep))
    }

    /// The `filter` attribute: the last value set successfully (`"none"` at first).
    #[inline]
    pub fn filter(&self) -> &str {
        self.state.filter.source()
    }

    /// Sets `filter` from a CSS filter value list. Values that do not parse,
    /// and `url()` references, are ignored and return `false`.
    pub fn set_filter(&mut self, value: &str) -> bool {
        match FilterChain::parse(value, self.state.font.size) {
            Some(chain) => {
                self.state.filter = Arc::new(chain);
                true
            }
            None => false,
        }
    }

    /// `imageSmoothingEnabled` (initially `true`).
    #[inline]
    pub fn image_smoothing_enabled(&self) -> bool {
        self.state.image_smoothing_enabled
    }

    /// Sets `imageSmoothingEnabled`: `false` samples images and patterns
    /// nearest-neighbour.
    #[inline]
    pub fn set_image_smoothing_enabled(&mut self, enabled: bool) {
        self.state.image_smoothing_enabled = enabled;
    }

    /// `imageSmoothingQuality` (initially `low`).
    #[inline]
    pub fn image_smoothing_quality(&self) -> ImageSmoothingQuality {
        self.state.image_smoothing_quality
    }

    /// Sets `imageSmoothingQuality`.
    #[inline]
    pub fn set_image_smoothing_quality(&mut self, quality: ImageSmoothingQuality) {
        self.state.image_smoothing_quality = quality;
    }

    // ========================================================================
    // Text Drawing Styles
    // ========================================================================

    /// The `font` attribute, serialised (`"10px sans-serif"` at first).
    #[inline]
    pub fn font(&self) -> &str {
        self.state.font.css()
    }

    /// The parsed current font.
    #[inline]
    pub fn font_value(&self) -> &CanvasFont {
        &self.state.font
    }

    /// Sets `font` from a CSS `font` shorthand. Relative sizes resolve
    /// against 10px. Invalid values (and CSS-wide keywords) are ignored and
    /// return `false`. The shorthand also sets `fontStretch` and, for
    /// `small-caps`, `fontVariantCaps`.
    pub fn set_font(&mut self, value: &str) -> bool {
        match CanvasFont::parse(value, DEFAULT_FONT_SIZE) {
            Some(font) => {
                self.state.font_stretch = font.stretch;
                self.state.font_variant_caps = if font.small_caps {
                    FontVariantCaps::SmallCaps
                } else {
                    FontVariantCaps::Normal
                };
                self.state.font = Arc::new(font);
                true
            }
            None => false,
        }
    }

    /// `textAlign`.
    #[inline]
    pub fn text_align(&self) -> TextAlign {
        self.state.text_align
    }

    /// Sets `textAlign`.
    #[inline]
    pub fn set_text_align(&mut self, align: TextAlign) {
        self.state.text_align = align;
    }

    /// `textBaseline`.
    #[inline]
    pub fn text_baseline(&self) -> TextBaseline {
        self.state.text_baseline
    }

    /// Sets `textBaseline`.
    #[inline]
    pub fn set_text_baseline(&mut self, baseline: TextBaseline) {
        self.state.text_baseline = baseline;
    }

    /// `direction`.
    #[inline]
    pub fn direction(&self) -> Direction {
        self.state.direction
    }

    /// Sets `direction`.
    #[inline]
    pub fn set_direction(&mut self, direction: Direction) {
        self.state.direction = direction;
    }

    /// `letterSpacing`, serialised (`"0px"` at first).
    pub fn letter_spacing(&self) -> String {
        css_length_string(self.state.letter_spacing)
    }

    /// Sets `letterSpacing` from a CSS `<length>`; anything else is ignored
    /// and returns `false`.
    pub fn set_letter_spacing(&mut self, value: &str) -> bool {
        match font::parse_length(value) {
            Some((value, unit)) => {
                self.state.letter_spacing = CssLength { value, unit };
                true
            }
            None => false,
        }
    }

    /// `wordSpacing`, serialised (`"0px"` at first).
    pub fn word_spacing(&self) -> String {
        css_length_string(self.state.word_spacing)
    }

    /// Sets `wordSpacing` from a CSS `<length>`; anything else is ignored
    /// and returns `false`.
    pub fn set_word_spacing(&mut self, value: &str) -> bool {
        match font::parse_length(value) {
            Some((value, unit)) => {
                self.state.word_spacing = CssLength { value, unit };
                true
            }
            None => false,
        }
    }

    /// `fontKerning`.
    #[inline]
    pub fn font_kerning(&self) -> FontKerning {
        self.state.font_kerning
    }

    /// Sets `fontKerning`.
    #[inline]
    pub fn set_font_kerning(&mut self, kerning: FontKerning) {
        self.state.font_kerning = kerning;
    }

    /// `fontStretch`.
    #[inline]
    pub fn font_stretch(&self) -> FontStretch {
        self.state.font_stretch
    }

    /// Sets `fontStretch`.
    #[inline]
    pub fn set_font_stretch(&mut self, stretch: FontStretch) {
        self.state.font_stretch = stretch;
    }

    /// `fontVariantCaps`.
    #[inline]
    pub fn font_variant_caps(&self) -> FontVariantCaps {
        self.state.font_variant_caps
    }

    /// Sets `fontVariantCaps`.
    #[inline]
    pub fn set_font_variant_caps(&mut self, caps: FontVariantCaps) {
        self.state.font_variant_caps = caps;
    }

    /// `textRendering`.
    #[inline]
    pub fn text_rendering(&self) -> TextRendering {
        self.state.text_rendering
    }

    /// Sets `textRendering`.
    #[inline]
    pub fn set_text_rendering(&mut self, rendering: TextRendering) {
        self.state.text_rendering = rendering;
    }

    // ========================================================================
    // Current Path Construction (transformed by CTM at call time per spec)
    // ========================================================================

    /// Resets the current path to empty.
    #[inline]
    pub fn begin_path(&mut self) {
        self.current_path.clear();
    }

    /// Closes the current subpath.
    #[inline]
    pub fn close_path(&mut self) {
        self.current_path.close_path();
    }

    /// Starts a new subpath at `(x, y)` transformed by the active CTM.
    #[inline]
    pub fn move_to(&mut self, x: f64, y: f64) {
        self.current_path
            .move_to_transformed(self.state.transform, x, y);
    }

    /// Connects the current subpath point to `(x, y)` transformed by the active CTM.
    #[inline]
    pub fn line_to(&mut self, x: f64, y: f64) {
        self.current_path
            .line_to_transformed(self.state.transform, x, y);
    }

    /// Appends a quadratic Bezier curve to the current path, transformed by the active CTM.
    #[inline]
    pub fn quadratic_curve_to(&mut self, cpx: f64, cpy: f64, x: f64, y: f64) {
        self.current_path
            .quadratic_curve_to_transformed(self.state.transform, cpx, cpy, x, y);
    }

    /// Appends a cubic Bezier curve to the current path, transformed by the active CTM.
    #[inline]
    pub fn bezier_curve_to(&mut self, cp1x: f64, cp1y: f64, cp2x: f64, cp2y: f64, x: f64, y: f64) {
        self.current_path.bezier_curve_to_transformed(
            self.state.transform,
            cp1x,
            cp1y,
            cp2x,
            cp2y,
            x,
            y,
        );
    }

    /// Appends a circular arc to the current path, transformed by the active CTM.
    pub fn arc(
        &mut self,
        x: f64,
        y: f64,
        radius: f64,
        start_angle: f64,
        end_angle: f64,
        counterclockwise: bool,
    ) -> Result<(), CanvasError> {
        self.current_path.ellipse_transformed(
            self.state.transform,
            x,
            y,
            radius,
            radius,
            0.0,
            start_angle,
            end_angle,
            counterclockwise,
        )
    }

    /// Appends a tangent circular arc to the current path, transformed by the active CTM.
    pub fn arc_to(
        &mut self,
        x1: f64,
        y1: f64,
        x2: f64,
        y2: f64,
        radius: f64,
    ) -> Result<(), CanvasError> {
        self.current_path
            .arc_to_transformed(self.state.transform, x1, y1, x2, y2, radius)
    }

    /// Appends an elliptical arc to the current path, transformed by the active CTM.
    #[allow(clippy::too_many_arguments)]
    pub fn ellipse(
        &mut self,
        x: f64,
        y: f64,
        rx: f64,
        ry: f64,
        rotation: f64,
        start_angle: f64,
        end_angle: f64,
        counterclockwise: bool,
    ) -> Result<(), CanvasError> {
        self.current_path.ellipse_transformed(
            self.state.transform,
            x,
            y,
            rx,
            ry,
            rotation,
            start_angle,
            end_angle,
            counterclockwise,
        )
    }

    /// Appends a closed rectangle `(x, y, w, h)` to the current path, transformed by the active CTM.
    #[inline]
    pub fn rect(&mut self, x: f64, y: f64, w: f64, h: f64) {
        self.current_path
            .rect_transformed(self.state.transform, x, y, w, h);
    }

    /// Appends a rounded rectangle `(x, y, w, h)` with CSS-ordered corner radii
    /// `[top_left, top_right, bottom_right, bottom_left]` to the current path.
    pub fn round_rect(
        &mut self,
        x: f64,
        y: f64,
        w: f64,
        h: f64,
        radii: [f64; 4],
    ) -> Result<(), CanvasError> {
        self.current_path
            .round_rect_transformed(self.state.transform, x, y, w, h, radii)
    }

    // ========================================================================
    // Hit Testing & Clipping
    // ========================================================================

    /// Tests whether device/canvas coordinate `(x, y)` lies inside the current path using `rule`
    /// (unaffected by transforms applied after path construction, per HTML Canvas spec).
    pub fn is_point_in_path(&self, x: f64, y: f64, rule: FillRule) -> bool {
        self.current_path.is_point_in_path(x, y, rule)
    }

    /// Tests whether device/canvas coordinate `(x, y)` lies inside `path` transformed by
    /// the current transformation matrix using `rule`.
    pub fn is_point_in_path_2d(&self, path: &Path2D, x: f64, y: f64, rule: FillRule) -> bool {
        path.is_point_in_path_transformed(self.state.transform, x, y, rule)
    }

    /// `isPointInStroke(x, y)`: whether canvas coordinate `(x, y)` is in the
    /// area `stroke()` would paint for the current path with the current
    /// line styles and transform (the boundary counts as inside).
    pub fn is_point_in_stroke(&self, x: f64, y: f64) -> bool {
        let ctm = self.state.transform;
        let Some(inv) = ctm.invert() else {
            return false;
        };
        let scale = ctm.max_scale();
        let tol = (0.15 / scale).clamp(1e-4, 10.0);
        let user = self.current_path.flatten(inv, tol);
        self.point_in_user_stroke(&user, inv, scale, x, y)
    }

    /// `isPointInStroke(path, x, y)`: the same for `path` in the current
    /// user space.
    pub fn is_point_in_stroke_2d(&self, path: &Path2D, x: f64, y: f64) -> bool {
        let ctm = self.state.transform;
        let Some(inv) = ctm.invert() else {
            return false;
        };
        let scale = ctm.max_scale();
        let tol = (0.15 / scale).clamp(1e-4, 10.0);
        let user = path.flatten(Transform2D::IDENTITY, tol);
        self.point_in_user_stroke(&user, inv, scale, x, y)
    }

    fn point_in_user_stroke(
        &self,
        user: &[Subpath],
        inv: Transform2D,
        scale: f64,
        x: f64,
        y: f64,
    ) -> bool {
        if !x.is_finite() || !y.is_finite() || !scale.is_finite() || scale < 1e-9 {
            return false;
        }
        let rings = raster::expand_stroke(
            user,
            self.state.line_width,
            self.state.line_cap,
            self.state.line_join,
            self.state.miter_limit,
            &self.state.line_dash,
            self.state.line_dash_offset,
            scale,
        );
        let (ux, uy) = inv.apply(x, y);
        path::point_in_subpaths(&rings, ux, uy, FillRule::NonZero)
    }

    /// Intersects the current clipping region with the current path using `rule`.
    /// Restored by [`Self::restore`].
    pub fn clip(&mut self, rule: FillRule) {
        if self.width == 0 || self.height == 0 {
            return;
        }
        let subpaths = self.current_path.flatten(Transform2D::IDENTITY, 0.15);
        self.apply_clip_subpaths(&subpaths, Transform2D::IDENTITY, rule);
    }

    /// Intersects the current clipping region with `path` (transformed by CTM) using `rule`.
    /// Restored by [`Self::restore`].
    pub fn clip_path(&mut self, path: &Path2D, rule: FillRule) {
        if self.width == 0 || self.height == 0 {
            return;
        }
        let subpaths = path.flatten(self.state.transform, 0.15);
        self.apply_clip_subpaths(&subpaths, Transform2D::IDENTITY, rule);
    }

    fn apply_clip_subpaths(&mut self, subpaths: &[Subpath], ctm: Transform2D, rule: FillRule) {
        let Some(new_mask) = raster::rasterize_clip_mask(
            subpaths,
            ctm,
            rule,
            self.width,
            self.height,
            &mut self.row_cov,
        ) else {
            return;
        };

        let merged = match self.state.clip_mask.as_deref() {
            Some(existing) => match existing.intersect(&new_mask) {
                Some(m) => m,
                None => return,
            },
            None => new_mask,
        };
        self.state.clip_mask = Some(Arc::new(merged));
    }

    // ========================================================================
    // Drawing Operations
    // ========================================================================

    /// Fills the current path using `fill_style`, `rule`, `global_alpha`, `clip`,
    /// drop shadow, and `global_composite_operation`.
    pub fn fill(&mut self, rule: FillRule) {
        if !self.ensure_backing() {
            return;
        }
        let subpaths = self.current_path.flatten(Transform2D::IDENTITY, 0.15);
        let sampler = PaintSampler::resolve(
            &self.state.fill_style,
            self.state.transform,
            self.state.global_alpha,
            self.state.smoothing(),
        );
        raster::paint_subpaths(
            &mut self.pixels,
            self.width,
            self.height,
            &mut self.row_cov,
            &subpaths,
            Transform2D::IDENTITY,
            rule,
            &sampler,
            &self.state,
        );
        self.after_draw();
    }

    /// Fills a reusable [`Path2D`] transformed by the current transformation matrix.
    pub fn fill_path(&mut self, path: &Path2D, rule: FillRule) {
        if !self.ensure_backing() {
            return;
        }
        let subpaths = path.flatten(self.state.transform, 0.15);
        let sampler = PaintSampler::resolve(
            &self.state.fill_style,
            self.state.transform,
            self.state.global_alpha,
            self.state.smoothing(),
        );
        raster::paint_subpaths(
            &mut self.pixels,
            self.width,
            self.height,
            &mut self.row_cov,
            &subpaths,
            Transform2D::IDENTITY,
            rule,
            &sampler,
            &self.state,
        );
        self.after_draw();
    }

    /// Strokes the current path using `stroke_style`, line styling, dashing, `global_alpha`,
    /// `clip`, drop shadow, and `global_composite_operation`.
    pub fn stroke(&mut self) {
        if self.width == 0 || self.height == 0 {
            return;
        }
        let ctm = self.state.transform;
        let Some(inv_ctm) = ctm.invert() else {
            return;
        };
        let scale = ctm.max_scale();
        if !scale.is_finite() || scale < 1e-9 {
            return;
        }
        let tol = (0.15 / scale).clamp(1e-4, 10.0);
        // Map device-space current path back to current user space so lineWidth,
        // lineDash, caps, and joins respect the CTM active at stroke() time.
        let user_subpaths = self.current_path.flatten(inv_ctm, tol);
        self.stroke_user_subpaths(&user_subpaths, ctm, scale);
    }

    /// Strokes a reusable [`Path2D`] in current user space, transformed by the active CTM.
    pub fn stroke_path(&mut self, path: &Path2D) {
        if self.width == 0 || self.height == 0 {
            return;
        }
        let ctm = self.state.transform;
        if ctm.invert().is_none() {
            return;
        }
        let scale = ctm.max_scale();
        if !scale.is_finite() || scale < 1e-9 {
            return;
        }
        let tol = (0.15 / scale).clamp(1e-4, 10.0);
        let user_subpaths = path.flatten(Transform2D::IDENTITY, tol);
        self.stroke_user_subpaths(&user_subpaths, ctm, scale);
    }

    fn stroke_user_subpaths(&mut self, user_subpaths: &[Subpath], ctm: Transform2D, scale: f64) {
        if !self.ensure_backing() {
            return;
        }
        let rings = raster::expand_stroke(
            user_subpaths,
            self.state.line_width,
            self.state.line_cap,
            self.state.line_join,
            self.state.miter_limit,
            &self.state.line_dash,
            self.state.line_dash_offset,
            scale,
        );
        let sampler = PaintSampler::resolve(
            &self.state.stroke_style,
            ctm,
            self.state.global_alpha,
            self.state.smoothing(),
        );
        raster::paint_subpaths(
            &mut self.pixels,
            self.width,
            self.height,
            &mut self.row_cov,
            &rings,
            ctm,
            FillRule::NonZero,
            &sampler,
            &self.state,
        );
        self.after_draw();
    }

    /// Fills the rectangle `(x, y, w, h)` using the current transform, clip, fill style,
    /// `global_alpha`, shadow, and compositing mode without modifying the current path.
    pub fn fill_rect(&mut self, x: f64, y: f64, w: f64, h: f64) {
        if self.width == 0
            || self.height == 0
            || !x.is_finite()
            || !y.is_finite()
            || !w.is_finite()
            || !h.is_finite()
            || w == 0.0
            || h == 0.0
        {
            return;
        }
        if !self.ensure_backing() {
            return;
        }
        let rect_subpaths = [Subpath {
            points: vec![
                Point::new(x, y),
                Point::new(x + w, y),
                Point::new(x + w, y + h),
                Point::new(x, y + h),
            ],
            closed: true,
        }];
        let sampler = PaintSampler::resolve(
            &self.state.fill_style,
            self.state.transform,
            self.state.global_alpha,
            self.state.smoothing(),
        );
        raster::paint_subpaths(
            &mut self.pixels,
            self.width,
            self.height,
            &mut self.row_cov,
            &rect_subpaths,
            self.state.transform,
            FillRule::NonZero,
            &sampler,
            &self.state,
        );
        self.after_draw();
    }

    /// Strokes the rectangle `(x, y, w, h)` using the current transform, clip, stroke style,
    /// line styling, dashing, `global_alpha`, shadow, and compositing mode without modifying
    /// the current path.
    pub fn stroke_rect(&mut self, x: f64, y: f64, w: f64, h: f64) {
        if self.width == 0
            || self.height == 0
            || !x.is_finite()
            || !y.is_finite()
            || !w.is_finite()
            || !h.is_finite()
            || (w == 0.0 && h == 0.0)
        {
            return;
        }
        let ctm = self.state.transform;
        if ctm.invert().is_none() {
            return;
        }
        let scale = ctm.max_scale();
        if !scale.is_finite() || scale < 1e-9 {
            return;
        }
        let rect_subpaths = if w == 0.0 {
            vec![Subpath {
                points: vec![Point::new(x, y), Point::new(x, y + h)],
                closed: false,
            }]
        } else if h == 0.0 {
            vec![Subpath {
                points: vec![Point::new(x, y), Point::new(x + w, y)],
                closed: false,
            }]
        } else {
            vec![Subpath {
                points: vec![
                    Point::new(x, y),
                    Point::new(x + w, y),
                    Point::new(x + w, y + h),
                    Point::new(x, y + h),
                ],
                closed: true,
            }]
        };
        self.stroke_user_subpaths(&rect_subpaths, ctm, scale);
    }

    /// Clears the rectangle `(x, y, w, h)` to transparent black, honoring the current
    /// transformation matrix (including rotation/scaling) and active clipping mask without
    /// modifying the current path.
    pub fn clear_rect(&mut self, x: f64, y: f64, w: f64, h: f64) {
        if self.width == 0
            || self.height == 0
            || !x.is_finite()
            || !y.is_finite()
            || !w.is_finite()
            || !h.is_finite()
            || w == 0.0
            || h == 0.0
            || self.pixels.is_empty()
        {
            return;
        }

        // Fast path for unclipped integer axis-aligned clear_rect.
        let ctm = self.state.transform;
        if self.state.clip_mask.is_none() && ctm.is_axis_aligned() {
            let (p0x, p0y) = ctm.apply(x, y);
            let (p1x, p1y) = ctm.apply(x + w, y + h);
            if p0x.is_finite() && p0y.is_finite() && p1x.is_finite() && p1y.is_finite() {
                let min_x = p0x.min(p1x);
                let max_x = p0x.max(p1x);
                let min_y = p0y.min(p1y);
                let max_y = p0y.max(p1y);
                if (min_x - min_x.round()).abs() <= 1e-6
                    && (max_x - max_x.round()).abs() <= 1e-6
                    && (min_y - min_y.round()).abs() <= 1e-6
                    && (max_y - max_y.round()).abs() <= 1e-6
                {
                    let ix0 = (min_x.round().max(0.0) as u32).min(self.width);
                    let ix1 = (max_x.round().max(0.0) as u32).min(self.width);
                    let iy0 = (min_y.round().max(0.0) as u32).min(self.height);
                    let iy1 = (max_y.round().max(0.0) as u32).min(self.height);
                    for py in iy0..iy1 {
                        let row_off = (py as usize) * (self.width as usize);
                        let start = (row_off + ix0 as usize) * 4;
                        let end = (row_off + ix1 as usize) * 4;
                        if let Some(slice) = self.pixels.get_mut(start..end) {
                            slice.fill(0);
                        }
                    }
                    self.after_draw();
                    return;
                }
            }
        }

        let rect_subpaths = [Subpath {
            points: vec![
                Point::new(x, y),
                Point::new(x + w, y),
                Point::new(x + w, y + h),
                Point::new(x, y + h),
            ],
            closed: true,
        }];
        let clip: Option<&ClipMask> = self.state.clip_mask.as_deref();
        raster::clear_subpaths(
            &mut self.pixels,
            self.width,
            self.height,
            &mut self.row_cov,
            &rect_subpaths,
            ctm,
            clip,
        );
        self.after_draw();
    }

    /// Draws the source sub-rectangle `(sx, sy, sw, sh)` of `image` into destination
    /// rectangle `(dx, dy, dw, dh)` with bilinear interpolation, honoring the current
    /// transform, clip mask, `global_alpha`, drop shadow, and compositing operator.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_image(
        &mut self,
        image: &ImageData,
        sx: f64,
        sy: f64,
        sw: f64,
        sh: f64,
        dx: f64,
        dy: f64,
        dw: f64,
        dh: f64,
    ) {
        if !self.ensure_backing() {
            return;
        }
        raster::draw_image_raster(
            &mut self.pixels,
            self.width,
            self.height,
            &mut self.row_cov,
            image,
            sx,
            sy,
            sw,
            sh,
            dx,
            dy,
            dw,
            dh,
            &self.state,
        );
        self.after_draw();
    }

    /// Draws the full `image` at `(dx, dy)` at its intrinsic dimensions (3-arg `drawImage`).
    pub fn draw_image_at(&mut self, image: &ImageData, dx: f64, dy: f64) {
        let w = f64::from(image.width);
        let h = f64::from(image.height);
        self.draw_image(image, 0.0, 0.0, w, h, dx, dy, w, h);
    }

    /// Draws the full `image` scaled into `(dx, dy, dw, dh)` (5-arg `drawImage`).
    pub fn draw_image_scaled(&mut self, image: &ImageData, dx: f64, dy: f64, dw: f64, dh: f64) {
        let w = f64::from(image.width);
        let h = f64::from(image.height);
        self.draw_image(image, 0.0, 0.0, w, h, dx, dy, dw, dh);
    }

    // ========================================================================
    // Text
    // ========================================================================

    /// `fillText(text, x, y, maxWidth?)`: fills the glyph outlines of `text`
    /// with the alignment point at `(x, y)`, through the current transform,
    /// fill style, clip, filter, shadow and compositing, as a path is filled.
    /// Text wider than a finite `maxWidth` is squeezed horizontally to fit; a
    /// `maxWidth` that is NaN or not positive draws nothing.
    pub fn fill_text(&mut self, text: &str, x: f64, y: f64, max_width: Option<f64>) {
        let Some(path) = self.text_path(text, x, y, max_width) else {
            return;
        };
        self.fill_path(&path, FillRule::NonZero);
    }

    /// `strokeText(text, x, y, maxWidth?)`: strokes the glyph outlines with
    /// the current line styles, as [`Self::stroke_path`] strokes a path.
    pub fn stroke_text(&mut self, text: &str, x: f64, y: f64, max_width: Option<f64>) {
        let Some(path) = self.text_path(text, x, y, max_width) else {
            return;
        };
        self.stroke_path(&path);
    }

    /// `measureText(text)`. All zero if no font could be made.
    pub fn measure_text(&self, text: &str) -> TextMetrics {
        text::prepare(&self.text, &self.state, self.element_rtl, text, None, false)
            .map(|p| p.metrics())
            .unwrap_or_default()
    }

    /// The outlines `fillText` and `strokeText` draw, as a path in the
    /// current user space.
    pub fn text_path(&self, text: &str, x: f64, y: f64, max_width: Option<f64>) -> Option<Path2D> {
        if self.width == 0 || self.height == 0 || !x.is_finite() || !y.is_finite() {
            return None;
        }
        let prepared = text::prepare(
            &self.text,
            &self.state,
            self.element_rtl,
            text,
            max_width,
            true,
        )?;
        Some(prepared.path(x, y))
    }
}

fn css_length_string(len: CssLength) -> String {
    format!("{}{}", font::format_number(len.value), len.unit.as_str())
}

fn alloc_backing(width: u32, height: u32) -> Result<(Vec<u8>, Vec<f32>), CanvasError> {
    let byte_len = validated_rgba_byte_len(width, height)?;
    let mut pixels = Vec::new();
    pixels
        .try_reserve_exact(byte_len)
        .map_err(|_| CanvasError::OutOfMemory)?;
    pixels.resize(byte_len, 0);

    let mut row_cov = Vec::new();
    row_cov
        .try_reserve_exact(width as usize)
        .map_err(|_| CanvasError::OutOfMemory)?;
    row_cov.resize(width as usize, 0.0f32);

    Ok((pixels, row_cov))
}
