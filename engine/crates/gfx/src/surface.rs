//! Off-screen drawing surfaces and the display list they draw.

use std::ffi::c_void;
use std::fmt;
use std::mem;
#[cfg(windows)]
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::ptr::{self, NonNull};
use std::rc::Rc;

use crate::context::{self, ContextInner};
use crate::error::{Error, ErrorKind, Result, check};
use crate::ffi;
use crate::filter::{self, FilterOp};
use crate::image::{Image, VecSink, alloc_vec_sink};
use crate::text::Font;

/// Largest number of path commands accepted by [`Surface::push_clip_path`].
pub const MAX_CLIP_CMDS: usize = ffi::FG_MAX_CLIP_CMDS;

/// An sRGB colour with straight (not premultiplied) alpha.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Color {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    /// 0 is fully transparent, 255 fully opaque.
    pub a: u8,
}

impl Color {
    pub const BLACK: Color = Color::rgb(0, 0, 0);
    pub const WHITE: Color = Color::rgb(255, 255, 255);
    pub const TRANSPARENT: Color = Color::rgba(0, 0, 0, 0);

    /// An opaque colour.
    pub const fn rgb(r: u8, g: u8, b: u8) -> Color {
        Color { r, g, b, a: 255 }
    }

    pub const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Color {
        Color { r, g, b, a }
    }
}

/// A rectangle in CSS pixels: top-left corner and size.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl Rect {
    pub const fn new(x: f32, y: f32, width: f32, height: f32) -> Rect {
        Rect {
            x,
            y,
            width,
            height,
        }
    }
}

/// One value for each side of a box, in CSS order.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Sides<T> {
    pub top: T,
    pub right: T,
    pub bottom: T,
    pub left: T,
}

impl<T: Copy> Sides<T> {
    pub const fn new(top: T, right: T, bottom: T, left: T) -> Sides<T> {
        Sides {
            top,
            right,
            bottom,
            left,
        }
    }

    /// The same value on all four sides.
    pub const fn all(value: T) -> Sides<T> {
        Sides {
            top: value,
            right: value,
            bottom: value,
            left: value,
        }
    }

    fn to_array(self) -> [T; 4] {
        [self.top, self.right, self.bottom, self.left]
    }
}

/// One colour stop in a linear or radial gradient.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct GradientStop {
    pub offset: f32,
    pub color: Color,
}

impl GradientStop {
    pub const fn new(offset: f32, color: Color) -> GradientStop {
        GradientStop { offset, color }
    }
}

/// What a surface's opacity groups have cost since it was made
/// ([`Surface::layer_stats`]).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LayerStats {
    /// Opacity groups pushed.
    pub groups: u64,
    /// Groups given a bitmap of their own.
    pub layers: u64,
    /// Groups that ended with one item, drawn directly at their opacity.
    pub single_items: u64,
    /// Groups into which nothing visible was drawn.
    pub empty: u64,
    /// Groups drawn without a bitmap because the budget was spent.
    pub over_budget: u64,
    /// Drawing calls skipped because they lay outside every clip.
    pub culled_items: u64,
    /// Bitmap bytes alive now.
    pub layer_bytes: u64,
    /// The most bitmap bytes alive at once.
    pub peak_layer_bytes: u64,
    /// The largest single group bitmap, in bytes.
    pub largest_layer_bytes: u64,
    /// The cap on `layer_bytes`.
    pub layer_budget: u64,
}

/// One drawing command. A display list is a slice of these, drawn in order by
/// [`Surface::draw`]; each variant does what the `Surface` method of the same
/// name does.
///
/// Items borrow their font, text, image and gradient stops, so a list costs
/// nothing to build from a layout tree that outlives it.
#[derive(Clone, Copy, Debug)]
pub enum DisplayItem<'a> {
    /// [`Surface::clear`]
    Clear(Color),
    /// [`Surface::fill_rect`]
    FillRect { rect: Rect, color: Color },
    /// [`Surface::fill_rounded_rect`]
    FillRoundedRect {
        rect: Rect,
        radii: [f32; 4],
        color: Color,
    },
    /// [`Surface::stroke_rect`]
    StrokeRect {
        rect: Rect,
        width: f32,
        color: Color,
    },
    /// [`Surface::stroke_rounded_rect`]
    StrokeRoundedRect {
        rect: Rect,
        radii: [f32; 4],
        width: f32,
        color: Color,
    },
    /// [`Surface::draw_border`]
    Border {
        rect: Rect,
        widths: Sides<f32>,
        colors: Sides<Color>,
    },
    /// [`Surface::draw_rounded_border`]
    RoundedBorder {
        rect: Rect,
        radii: [f32; 4],
        widths: Sides<f32>,
        colors: Sides<Color>,
    },
    /// [`Surface::draw_text`]
    Text {
        font: &'a Font,
        text: &'a str,
        x: f32,
        baseline: f32,
        color: Color,
    },
    /// [`Surface::draw_image`]
    Image { image: &'a Image, dest: Rect },
    /// [`Surface::push_clip`]
    PushClip(Rect),
    /// [`Surface::pop_clip`]
    PopClip,
    /// [`Surface::push_rounded_clip`]
    PushRoundedClip { rect: Rect, radii: [f32; 4] },
    /// [`Surface::pop_rounded_clip`]
    PopRoundedClip,
    /// [`Surface::push_clip_path`]
    PushClipPath {
        cmds: &'a [PathCmd],
        fill_rule: FillRule,
        bounds: Rect,
    },
    /// [`Surface::pop_clip_path`]
    PopClipPath,
    /// [`Surface::fill_linear_gradient`]
    FillLinearGradient {
        rect: Rect,
        radii: [f32; 4],
        start: (f32, f32),
        end: (f32, f32),
        stops: &'a [GradientStop],
        repeating: bool,
    },
    /// [`Surface::fill_radial_gradient`]
    FillRadialGradient {
        rect: Rect,
        radii: [f32; 4],
        center: (f32, f32),
        radius: (f32, f32),
        stops: &'a [GradientStop],
        repeating: bool,
    },
    /// [`Surface::push_opacity`]
    PushOpacity(f32),
    /// [`Surface::pop_opacity`]
    PopOpacity,
    /// [`Surface::push_filter_layer`]
    PushFilterLayer { bounds: Rect, ops: &'a [FilterOp] },
    /// [`Surface::pop_filter_layer`]
    PopFilterLayer,
    /// [`Surface::push_transform`]
    PushTransform([f32; 6]),
    /// [`Surface::pop_transform`]
    PopTransform,
    /// [`Surface::draw_box_shadow`]
    DrawBoxShadow {
        rect: Rect,
        radii: [f32; 4],
        offset: (f32, f32),
        blur: f32,
        spread: f32,
        color: Color,
        inset: bool,
    },
}

/// How a picture drawn at another size than its own is sampled.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Hash)]
pub enum Sampling {
    /// Bilinear filtering (CSS `image-rendering: auto`).
    #[default]
    Linear,
    /// Each device pixel takes the nearest picture pixel, so enlarged
    /// pixels stay sharp-edged squares (`pixelated`, `crisp-edges`).
    Nearest,
}

/// Image interpolation mode for [`Surface::draw_image_with_interpolation`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Hash)]
pub enum ImageInterpolation {
    /// Bilinear interpolation (`D2D1_BITMAP_INTERPOLATION_MODE_LINEAR`).
    #[default]
    Linear,
    /// Nearest-neighbour interpolation (`D2D1_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR`)
    /// for CSS `image-rendering: pixelated` and `crisp-edges`.
    Nearest,
}

impl From<ImageInterpolation> for Sampling {
    fn from(mode: ImageInterpolation) -> Self {
        match mode {
            ImageInterpolation::Linear => Sampling::Linear,
            ImageInterpolation::Nearest => Sampling::Nearest,
        }
    }
}

impl From<Sampling> for ImageInterpolation {
    fn from(mode: Sampling) -> Self {
        match mode {
            Sampling::Linear => ImageInterpolation::Linear,
            Sampling::Nearest => ImageInterpolation::Nearest,
        }
    }
}

/// One command of an arbitrary clip path passed to [`Surface::push_clip_path`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PathCmd {
    /// Starts a new sub-path at `(x, y)`.
    MoveTo(f32, f32),
    /// Straight line segment to `(x, y)`.
    LineTo(f32, f32),
    /// Cubic Bézier curve with control points `(x1, y1)`, `(x2, y2)` and end point `(x3, y3)`.
    CubicTo(f32, f32, f32, f32, f32, f32),
    /// Quadratic Bézier curve with control point `(x1, y1)` and end point `(x2, y2)`.
    QuadTo(f32, f32, f32, f32),
    /// Closes the current sub-path back to its starting point.
    Close,
}

/// Winding fill rule for [`Surface::push_clip_path`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum FillRule {
    /// Non-zero winding rule (`D2D1_FILL_MODE_WINDING`).
    #[default]
    NonZero,
    /// Even-odd / alternate rule (`D2D1_FILL_MODE_ALTERNATE`).
    EvenOdd,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum LayerKind {
    Clip,
    RoundedClip,
    PathClip,
    Opacity,
    Filter,
}

/// Owned handle to a native `FgSurface`; destroyed once on drop.
struct NativeSurface(NonNull<ffi::FgSurface>);

impl NativeSurface {
    fn as_ptr(&self) -> *mut ffi::FgSurface {
        self.0.as_ptr()
    }
}

impl Drop for NativeSurface {
    fn drop(&mut self) {
        // SAFETY: `self.0` came from `fg_surface_create` and is destroyed
        // exactly once, here, while `Surface::_ctx` is still alive.
        unsafe { ffi::fg_surface_destroy(self.0.as_ptr()) };
    }
}

enum FilterMode {
    Passthrough,
    Culled,
    Offscreen {
        saved_raw: NativeSurface,
        saved_cur_width: u32,
        saved_cur_height: u32,
        saved_origin: (i32, i32),
        local_origin: (i32, i32),
        child_width: u32,
        child_height: u32,
        ops: Vec<FilterOp>,
    },
}

struct FilterFrame {
    mode: FilterMode,
    base_transform_depth: usize,
}

const IDENTITY_MATRIX: [f32; 6] = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];

fn multiply_matrix(child: [f32; 6], parent: [f32; 6]) -> [f32; 6] {
    [
        child[0] * parent[0] + child[1] * parent[2],
        child[0] * parent[1] + child[1] * parent[3],
        child[2] * parent[0] + child[3] * parent[2],
        child[2] * parent[1] + child[3] * parent[3],
        child[4] * parent[0] + child[5] * parent[2] + parent[4],
        child[4] * parent[1] + child[5] * parent[3] + parent[5],
    ]
}

fn origin_step(scale: f32) -> f32 {
    for css in 1..=64 {
        let device = css as f32 * scale;
        let rounded = device.round();
        if (device - rounded).abs() < 1.0e-3 && rounded >= 1.0 {
            return rounded;
        }
    }
    0.0
}

fn rect_is_finite(rect: Rect) -> bool {
    rect.x.is_finite() && rect.y.is_finite() && rect.width.is_finite() && rect.height.is_finite()
}

fn device_bounds_of(rect: Rect, m: [f32; 6], scale: f32) -> (f32, f32, f32, f32) {
    let xs = [rect.x, rect.x + rect.width.max(0.0)];
    let ys = [rect.y, rect.y + rect.height.max(0.0)];
    let (mut x0, mut y0, mut x1, mut y1) = (
        f32::INFINITY,
        f32::INFINITY,
        f32::NEG_INFINITY,
        f32::NEG_INFINITY,
    );
    for x in xs {
        for y in ys {
            let dx = (x * m[0] + y * m[2] + m[4]) * scale;
            let dy = (x * m[1] + y * m[3] + m[5]) * scale;
            x0 = x0.min(dx);
            y0 = y0.min(dy);
            x1 = x1.max(dx);
            y1 = y1.max(dy);
        }
    }
    if !x0.is_finite() || !y0.is_finite() || !x1.is_finite() || !y1.is_finite() {
        (-1.0e30, -1.0e30, 1.0e30, 1.0e30)
    } else {
        (x0, y0, x1, y1)
    }
}

/// An off-screen bitmap to draw on, in system memory.
///
/// Drawing is done by Direct2D's software rasteriser, so the result does not
/// depend on the graphics card. Shapes are anti-aliased; ones whose edges
/// fall on device pixel boundaries come out exact. A `Surface` belongs to the
/// thread that created it.
///
/// A surface can also be without pixels: one made by [`Surface::probe`], or
/// one whose pixels were given back by [`Surface::release_pixels`]. It keeps
/// its size and scale, its clips, layers and transforms work as ever, but
/// drawing on it draws nothing: a picture drawn on it is only marked as
/// wanted ([`Image::take_drawn`]), and a deferred one is not decoded.
pub struct Surface {
    /// The active native surface: root (`width` by `height`, or 1 by 1 when
    /// `pixels` is false), or the innermost offscreen filter surface.
    raw: NativeSurface,
    width: u32,
    height: u32,
    cur_width: u32,
    cur_height: u32,
    cur_origin: (i32, i32),
    scale: f32,
    /// Whether the surface has its pixels.
    pixels: bool,
    layers: Vec<LayerKind>,
    transforms: Vec<([f32; 6], [f32; 6])>,
    current_transform: [f32; 6],
    filter_stack: Vec<FilterFrame>,
    culled_filters: usize,
    // Declared last so that it outlives `raw` and `filter_stack` while dropped.
    _ctx: Rc<ContextInner>,
}

impl Surface {
    /// Largest width or height, in device pixels.
    pub const MAX_SIDE: u32 = 16384;

    /// Creates a surface of `width` by `height` device pixels, transparent.
    ///
    /// Everything drawn on it is positioned in CSS pixels, and `scale` says
    /// how many device pixels one CSS pixel covers, so the drawable area is
    /// `width / scale` by `height / scale`. Pass the window's scale factor
    /// (1.0 at 96 DPI, 1.5 at 144 DPI) for a surface that will be presented,
    /// and 1.0 otherwise.
    pub fn new(width: u32, height: u32, scale: f32) -> Result<Surface> {
        let ctx = context::current()?;
        let raw = Self::create_native(&ctx, width, height, scale)?;
        Ok(Surface {
            raw,
            width,
            height,
            cur_width: width,
            cur_height: height,
            cur_origin: (0, 0),
            scale,
            pixels: true,
            layers: Vec::new(),
            transforms: Vec::new(),
            current_transform: IDENTITY_MATRIX,
            filter_stack: Vec::new(),
            culled_filters: 0,
            _ctx: ctx,
        })
    }

    /// A surface of `width` by `height` device pixels at `scale` without
    /// pixels: drawing a display list on it finds out which pictures would
    /// be drawn in that area ([`Image::take_drawn`]) without drawing,
    /// decoding or holding anything. Sizes are checked as by
    /// [`Surface::new`].
    pub fn probe(width: u32, height: u32, scale: f32) -> Result<Surface> {
        if width == 0
            || height == 0
            || width > Self::MAX_SIDE
            || height > Self::MAX_SIDE
            || !scale.is_finite()
            || scale <= 0.0
        {
            return Err(Error::new(ErrorKind::InvalidArgument));
        }
        let ctx = context::current()?;
        let raw = Self::create_native(&ctx, 1, 1, scale)?;
        Ok(Surface {
            raw,
            width,
            height,
            cur_width: width,
            cur_height: height,
            cur_origin: (0, 0),
            scale,
            pixels: false,
            layers: Vec::new(),
            transforms: Vec::new(),
            current_transform: IDENTITY_MATRIX,
            filter_stack: Vec::new(),
            culled_filters: 0,
            _ctx: ctx,
        })
    }

    fn create_native(
        ctx: &Rc<ContextInner>,
        width: u32,
        height: u32,
        scale: f32,
    ) -> Result<NativeSurface> {
        let mut raw = ptr::null_mut();
        // SAFETY: `raw` is a live local for the surface pointer to be written to.
        check(unsafe { ffi::fg_surface_create(ctx.raw(), width, height, scale, &mut raw) })?;
        NonNull::new(raw)
            .map(NativeSurface)
            .ok_or(Error::new(ErrorKind::Internal))
    }

    fn root_raw(&self) -> *mut ffi::FgSurface {
        for frame in &self.filter_stack {
            if let FilterMode::Offscreen { saved_raw, .. } = &frame.mode {
                return saved_raw.as_ptr();
            }
        }
        self.raw.as_ptr()
    }

    fn drawing_suppressed(&self) -> bool {
        !self.pixels || self.culled_filters > 0
    }

    /// Whether the surface has its pixels (see [`Surface::release_pixels`]).
    pub fn has_pixels(&self) -> bool {
        self.pixels
    }

    /// Gives back the surface's pixels, keeping its size and scale, and
    /// says how many bytes that was: for a window nobody can see. Drawing
    /// draws nothing until [`Surface::restore_pixels`]. Only between
    /// drawings: a surface with clips, layers or transforms pushed keeps
    /// its pixels (0).
    pub fn release_pixels(&mut self) -> usize {
        if !self.pixels || !self.layers.is_empty() || !self.transforms.is_empty() {
            return 0;
        }
        let Ok(small) = Self::create_native(&self._ctx, 1, 1, self.scale) else {
            return 0;
        };
        self.raw = small;
        self.pixels = false;
        self.width as usize * self.height as usize * 4
    }

    /// Makes the surface's pixels again after [`Surface::release_pixels`]
    /// (transparent, to be drawn anew). Does nothing to a surface with
    /// pixels, or while something is pushed on it.
    pub fn restore_pixels(&mut self) -> Result<()> {
        if self.pixels {
            return Ok(());
        }
        if !self.layers.is_empty() || !self.transforms.is_empty() {
            return Err(Error::new(ErrorKind::ClipStack));
        }
        let full = Self::create_native(&self._ctx, self.width, self.height, self.scale)?;
        self.raw = full;
        self.pixels = true;
        Ok(())
    }

    /// Width in device pixels.
    pub fn width(&self) -> u32 {
        self.width
    }

    /// Height in device pixels.
    pub fn height(&self) -> u32 {
        self.height
    }

    /// Device pixels per CSS pixel.
    pub fn scale(&self) -> f32 {
        self.scale
    }

    /// Sets every pixel inside the current clip to `color`, replacing what
    /// was there rather than blending over it.
    pub fn clear(&mut self, color: Color) -> Result<()> {
        if self.drawing_suppressed() {
            return Ok(());
        }
        // SAFETY: `raw` is a live surface owned by `self`.
        check(unsafe { ffi::fg_surface_clear(self.raw.as_ptr(), color) })
    }

    /// Fills a rectangle. A rectangle with no area draws nothing.
    pub fn fill_rect(&mut self, rect: Rect, color: Color) -> Result<()> {
        if self.drawing_suppressed() {
            return Ok(());
        }
        // SAFETY: `raw` is a live surface owned by `self`.
        check(unsafe { ffi::fg_surface_fill_rect(self.raw.as_ptr(), rect, color) })
    }

    /// Fills a rectangle with rounded corners (`[tl, tr, br, bl]`).
    /// Overlapping radii are clamped proportionally per CSS Backgrounds 3 §5.5.
    pub fn fill_rounded_rect(&mut self, rect: Rect, radii: [f32; 4], color: Color) -> Result<()> {
        if self.drawing_suppressed() {
            return Ok(());
        }
        // SAFETY: `raw` is a live surface; `radii` holds four `f32` entries.
        check(unsafe {
            ffi::fg_surface_fill_rounded_rect(self.raw.as_ptr(), rect, radii.as_ptr(), color)
        })
    }

    /// Outlines a rectangle with a solid band `width` wide lying just inside
    /// its edges, like a uniform CSS border.
    pub fn stroke_rect(&mut self, rect: Rect, width: f32, color: Color) -> Result<()> {
        if self.drawing_suppressed() {
            return Ok(());
        }
        // SAFETY: `raw` is a live surface owned by `self`.
        check(unsafe { ffi::fg_surface_stroke_rect(self.raw.as_ptr(), rect, width, color) })
    }

    /// Outlines a rounded rectangle with a solid band `width` wide just inside
    /// its edges.
    pub fn stroke_rounded_rect(
        &mut self,
        rect: Rect,
        radii: [f32; 4],
        width: f32,
        color: Color,
    ) -> Result<()> {
        if self.drawing_suppressed() {
            return Ok(());
        }
        // SAFETY: `raw` is a live surface; `radii` holds four `f32` entries.
        check(unsafe {
            ffi::fg_surface_stroke_rounded_rect(
                self.raw.as_ptr(),
                rect,
                radii.as_ptr(),
                width,
                color,
            )
        })
    }

    /// Draws solid borders just inside the edges of `rect`, each side with its
    /// own width and colour. Where two sides of different colours meet, the
    /// corner is split along its diagonal, as CSS borders are. A side of
    /// width 0 is not drawn.
    pub fn draw_border(
        &mut self,
        rect: Rect,
        widths: Sides<f32>,
        colors: Sides<Color>,
    ) -> Result<()> {
        if self.drawing_suppressed() {
            return Ok(());
        }
        let (widths, colors) = (widths.to_array(), colors.to_array());
        // SAFETY: `raw` is a live surface; both arrays hold the four entries the call reads.
        check(unsafe {
            ffi::fg_surface_draw_border(self.raw.as_ptr(), rect, widths.as_ptr(), colors.as_ptr())
        })
    }

    /// Like [`Surface::draw_border`], with rounded corners (`[tl, tr, br, bl]`).
    pub fn draw_rounded_border(
        &mut self,
        rect: Rect,
        radii: [f32; 4],
        widths: Sides<f32>,
        colors: Sides<Color>,
    ) -> Result<()> {
        if self.drawing_suppressed() {
            return Ok(());
        }
        let (widths, colors) = (widths.to_array(), colors.to_array());
        // SAFETY: `raw` is a live surface; all three arrays hold four entries.
        check(unsafe {
            ffi::fg_surface_draw_rounded_border(
                self.raw.as_ptr(),
                rect,
                radii.as_ptr(),
                widths.as_ptr(),
                colors.as_ptr(),
            )
        })
    }

    /// Draws a run of text with its left edge at `x` and its baseline at
    /// `baseline`, anti-aliased in greyscale.
    ///
    /// The run is shaped exactly as [`Font::measure`] measures it, so it
    /// occupies `x .. x + width` horizontally, and vertically
    /// `baseline - ascent .. baseline + descent` of the [`Font::metrics`]
    /// unless a fallback font is taller. Colour fonts (emoji) keep their own
    /// colours.
    pub fn draw_text(
        &mut self,
        font: &Font,
        text: &str,
        x: f32,
        baseline: f32,
        color: Color,
    ) -> Result<()> {
        if self.drawing_suppressed() {
            return Ok(());
        }
        // SAFETY: `raw` and `font` are live; `text` is readable for `text.len()` bytes.
        check(unsafe {
            ffi::fg_surface_draw_text(
                self.raw.as_ptr(),
                font.raw(),
                text.as_ptr(),
                text.len(),
                x,
                baseline,
                color,
            )
        })
    }

    /// Draws a run of upright text in vertical writing (CSS Writing Modes 3
    /// `text-orientation`), top to bottom from `top`: each character's
    /// glyphs centred on `center_x`, in a cell `advance` long (the glyph's
    /// own advance height when `advance` is not positive). A glyph the face
    /// has a vertical form for (the OpenType `vert` / `vrt2` substitution,
    /// as for the ideographic comma and full stop and brackets) is drawn as
    /// that form; it, and any glyph of a face with vertical metrics
    /// (`vmtx`), is placed by its vertical origin. Any other glyph has its
    /// baseline `baseline` below the top of its cell, where horizontal text
    /// centred in the cell would have it. Fallback is as in
    /// [`Surface::draw_text`]; colour glyphs are drawn in `color`.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_text_upright(
        &mut self,
        font: &Font,
        text: &str,
        center_x: f32,
        top: f32,
        advance: f32,
        baseline: f32,
        color: Color,
    ) -> Result<()> {
        if self.drawing_suppressed() {
            return Ok(());
        }
        // SAFETY: `raw` and `font` are live; `text` is readable for `text.len()` bytes.
        check(unsafe {
            ffi::fg_surface_draw_text_upright(
                self.raw.as_ptr(),
                font.raw(),
                text.as_ptr(),
                text.len(),
                center_x,
                top,
                advance,
                baseline,
                color,
            )
        })
    }

    /// Draws the whole image scaled to fill `dest`, with bilinear filtering.
    ///
    /// A deferred image ([`Image::deferred`]) gets its pixels here; if they
    /// cannot be made, nothing is drawn.
    pub fn draw_image(&mut self, image: &Image, dest: Rect) -> Result<()> {
        self.draw_image_with(image, dest, Sampling::Linear)
    }

    /// Like [`Surface::draw_image`], choosing how the image is sampled when
    /// it is drawn at another size: [`Sampling::Nearest`] for CSS
    /// `image-rendering: pixelated` and `crisp-edges`.
    pub fn draw_image_with(&mut self, image: &Image, dest: Rect, sampling: Sampling) -> Result<()> {
        image.note_drawn();
        if self.drawing_suppressed() {
            return Ok(());
        }
        let Ok(pixels) = image.resolved() else {
            return Ok(());
        };
        let Some(raw) = pixels.raw() else {
            return Ok(());
        };
        let nearest = u8::from(sampling == Sampling::Nearest);
        // SAFETY: `raw` and the surface are live objects of this thread's
        // context; `pixels` keeps the image alive for the call.
        check(unsafe { ffi::fg_surface_draw_image_sampled(self.raw.as_ptr(), raw, dest, nearest) })
    }

    /// Draws `image` scaled to fill `dst` using the chosen [`ImageInterpolation`]
    /// mode (`Linear` or `Nearest`).
    pub fn draw_image_with_interpolation(
        &mut self,
        image: &Image,
        dst: Rect,
        interpolation: ImageInterpolation,
    ) -> Result<()> {
        self.draw_image_with(image, dst, interpolation.into())
    }

    /// Draws `image` scaled to fill `dst` with nearest-neighbour sampling
    /// (CSS `image-rendering: pixelated` / `crisp-edges`).
    pub fn draw_image_nearest(&mut self, image: &Image, dst: Rect) -> Result<()> {
        self.draw_image_with(image, dst, Sampling::Nearest)
    }

    /// Restricts drawing to `rect`, intersected with any clip already in
    /// force, until the matching [`Surface::pop_clip`]. The clip's edges snap
    /// to device pixels.
    pub fn push_clip(&mut self, rect: Rect) -> Result<()> {
        if self.culled_filters > 0 {
            if !rect_is_finite(rect) {
                return Err(Error::new(ErrorKind::InvalidArgument));
            }
            self.layers.push(LayerKind::Clip);
            return Ok(());
        }
        // SAFETY: `raw` is a live surface owned by `self`.
        check(unsafe { ffi::fg_surface_push_clip(self.raw.as_ptr(), rect) })?;
        self.layers.push(LayerKind::Clip);
        Ok(())
    }

    /// Removes the clip most recently pushed. Fails with
    /// [`ErrorKind::ClipStack`] if there is none.
    pub fn pop_clip(&mut self) -> Result<()> {
        if self.layers.last() != Some(&LayerKind::Clip) {
            return Err(Error::new(ErrorKind::ClipStack));
        }
        if self.culled_filters == 0 {
            // SAFETY: `raw` is a live surface owned by `self`.
            check(unsafe { ffi::fg_surface_pop_clip(self.raw.as_ptr()) })?;
        }
        self.layers.pop();
        Ok(())
    }

    /// Restricts drawing to the rounded rectangle `(rect, radii)` until the
    /// matching [`Surface::pop_rounded_clip`].
    pub fn push_rounded_clip(&mut self, rect: Rect, radii: [f32; 4]) -> Result<()> {
        if self.culled_filters > 0 {
            if !rect_is_finite(rect) || !radii.iter().all(|r| r.is_finite()) {
                return Err(Error::new(ErrorKind::InvalidArgument));
            }
            self.layers.push(LayerKind::RoundedClip);
            return Ok(());
        }
        // SAFETY: `raw` is a live surface; `radii` holds four `f32` entries.
        check(unsafe {
            ffi::fg_surface_push_rounded_clip(self.raw.as_ptr(), rect, radii.as_ptr())
        })?;
        self.layers.push(LayerKind::RoundedClip);
        Ok(())
    }

    /// Removes the rounded clip most recently pushed. Fails with
    /// [`ErrorKind::ClipStack`] if the top of the clip/layer stack is not a
    /// rounded clip.
    pub fn pop_rounded_clip(&mut self) -> Result<()> {
        if self.layers.last() != Some(&LayerKind::RoundedClip) {
            return Err(Error::new(ErrorKind::ClipStack));
        }
        if self.culled_filters == 0 {
            // SAFETY: `raw` is a live surface owned by `self`.
            check(unsafe { ffi::fg_surface_pop_rounded_clip(self.raw.as_ptr()) })?;
        }
        self.layers.pop();
        Ok(())
    }

    /// Restricts drawing to an arbitrary vector path mask (`cmds`, `fill_rule`)
    /// bounded by `bounds` until the matching [`Surface::pop_clip_path`].
    ///
    /// Accepts at most [`MAX_CLIP_CMDS`] commands; rejects non-finite
    /// coordinates or bounds with [`ErrorKind::InvalidArgument`] and oversized
    /// command slices with [`ErrorKind::TooLarge`].
    pub fn push_clip_path(
        &mut self,
        cmds: &[PathCmd],
        fill_rule: FillRule,
        bounds: Rect,
    ) -> Result<()> {
        if !rect_is_finite(bounds) {
            return Err(Error::new(ErrorKind::InvalidArgument));
        }
        let (verbs, coords) = encode_clip_path(cmds)?;
        if self.culled_filters > 0 {
            self.layers.push(LayerKind::PathClip);
            return Ok(());
        }
        let rule = match fill_rule {
            FillRule::NonZero => ffi::FG_FILL_NON_ZERO,
            FillRule::EvenOdd => ffi::FG_FILL_EVEN_ODD,
        };
        let verbs_ptr = if verbs.is_empty() {
            ptr::null()
        } else {
            verbs.as_ptr()
        };
        let coords_ptr = if coords.is_empty() {
            ptr::null()
        } else {
            coords.as_ptr()
        };
        // SAFETY: `raw` is live; `verbs_ptr`/`coords_ptr` match their lengths.
        check(unsafe {
            ffi::fg_surface_push_clip_path(
                self.raw.as_ptr(),
                verbs_ptr,
                verbs.len(),
                coords_ptr,
                coords.len(),
                rule,
                bounds,
            )
        })?;
        self.layers.push(LayerKind::PathClip);
        Ok(())
    }

    /// Removes the path clip most recently pushed by [`Surface::push_clip_path`].
    /// Fails with [`ErrorKind::ClipStack`] if the top of the clip/layer stack
    /// is not a path clip.
    pub fn pop_clip_path(&mut self) -> Result<()> {
        if self.layers.last() != Some(&LayerKind::PathClip) {
            return Err(Error::new(ErrorKind::ClipStack));
        }
        if self.culled_filters == 0 {
            // SAFETY: `raw` is a live surface owned by `self`.
            check(unsafe { ffi::fg_surface_pop_clip_path(self.raw.as_ptr()) })?;
        }
        self.layers.pop();
        Ok(())
    }

    /// Fills `(rect, radii)` with a linear gradient from `start` to `end`.
    pub fn fill_linear_gradient(
        &mut self,
        rect: Rect,
        radii: [f32; 4],
        start: (f32, f32),
        end: (f32, f32),
        stops: &[GradientStop],
        repeating: bool,
    ) -> Result<()> {
        if self.drawing_suppressed() {
            return Ok(());
        }
        // SAFETY: `raw` is a live surface; `radii` has four entries; `stops` is readable for `stops.len()` items.
        check(unsafe {
            ffi::fg_surface_fill_linear_gradient(
                self.raw.as_ptr(),
                rect,
                radii.as_ptr(),
                start.0,
                start.1,
                end.0,
                end.1,
                stops.as_ptr(),
                stops.len(),
                u8::from(repeating),
            )
        })
    }

    /// Fills `(rect, radii)` with a radial gradient centred at `center` with
    /// semi-axes `radius`.
    pub fn fill_radial_gradient(
        &mut self,
        rect: Rect,
        radii: [f32; 4],
        center: (f32, f32),
        radius: (f32, f32),
        stops: &[GradientStop],
        repeating: bool,
    ) -> Result<()> {
        if self.drawing_suppressed() {
            return Ok(());
        }
        // SAFETY: `raw` is a live surface; `radii` has four entries; `stops` is readable for `stops.len()` items.
        check(unsafe {
            ffi::fg_surface_fill_radial_gradient(
                self.raw.as_ptr(),
                rect,
                radii.as_ptr(),
                center.0,
                center.1,
                radius.0,
                radius.1,
                stops.as_ptr(),
                stops.len(),
                u8::from(repeating),
            )
        })
    }

    /// Composites subsequent drawing at `opacity` (clamped to `0.0..=1.0`)
    /// until the matching [`Surface::pop_opacity`].
    ///
    /// A group costs nothing until something visible is drawn into it. Then
    /// it gets a bitmap of the part of the surface its clips leave, cut
    /// further by an axis-aligned clip pushed first inside it (its bounds),
    /// which is given back at the pop. A group whose only content is one
    /// drawing call draws it directly at the opacity, with the same result.
    /// A group that would take the live bitmap bytes past
    /// [`LayerStats::layer_budget`] is drawn without a bitmap, its opacity
    /// applied to each item: exact where its items do not overlap, too dark
    /// where they do. See [`Surface::layer_stats`].
    pub fn push_opacity(&mut self, opacity: f32) -> Result<()> {
        if self.culled_filters > 0 {
            if !opacity.is_finite() {
                return Err(Error::new(ErrorKind::InvalidArgument));
            }
            self.layers.push(LayerKind::Opacity);
            return Ok(());
        }
        // SAFETY: `raw` is a live surface owned by `self`.
        check(unsafe { ffi::fg_surface_push_opacity(self.raw.as_ptr(), opacity) })?;
        self.layers.push(LayerKind::Opacity);
        Ok(())
    }

    /// Composites and pops the opacity layer most recently pushed. Fails with
    /// [`ErrorKind::ClipStack`] if the top of the clip/layer stack is not an
    /// opacity layer.
    pub fn pop_opacity(&mut self) -> Result<()> {
        if self.layers.last() != Some(&LayerKind::Opacity) {
            return Err(Error::new(ErrorKind::ClipStack));
        }
        if self.culled_filters == 0 {
            // SAFETY: `raw` is a live surface owned by `self`.
            check(unsafe { ffi::fg_surface_pop_opacity(self.raw.as_ptr()) })?;
        }
        self.layers.pop();
        Ok(())
    }

    /// Begins a CSS filter layer covering `bounds` (in current CSS coordinates)
    /// that will apply `ops` in order when [`Surface::pop_filter_layer`] is
    /// called and composite the filtered result back onto the surface.
    ///
    /// Blur halos and offset drop shadows expand the offscreen buffer
    /// automatically (clamped to the active surface). Rejects non-finite
    /// `bounds` or filter parameters with [`ErrorKind::InvalidArgument`], and
    /// more than [`MAX_FILTER_OPS`](crate::MAX_FILTER_OPS) operations with
    /// [`ErrorKind::TooLarge`].
    pub fn push_filter_layer(&mut self, bounds: Rect, ops: &[FilterOp]) -> Result<()> {
        if !rect_is_finite(bounds) {
            return Err(Error::new(ErrorKind::InvalidArgument));
        }
        filter::validate_ops(ops)?;

        let base_transform_depth = self.transforms.len();
        if ops.is_empty() {
            self.filter_stack.push(FilterFrame {
                mode: FilterMode::Passthrough,
                base_transform_depth,
            });
            self.layers.push(LayerKind::Filter);
            return Ok(());
        }

        if self.drawing_suppressed() || bounds.width <= 0.0 || bounds.height <= 0.0 {
            self.culled_filters += 1;
            self.filter_stack.push(FilterFrame {
                mode: FilterMode::Culled,
                base_transform_depth,
            });
            self.layers.push(LayerKind::Filter);
            return Ok(());
        }

        let (bx0, by0, bx1, by1) = device_bounds_of(bounds, self.current_transform, self.scale);
        let (pad_l, pad_t, pad_r, pad_b) = filter::filter_margins_dev(ops, self.scale);
        let orig_x = self.cur_origin.0 as f32;
        let orig_y = self.cur_origin.1 as f32;
        let x0 = (bx0 - pad_l - orig_x).clamp(0.0, self.cur_width as f32);
        let y0 = (by0 - pad_t - orig_y).clamp(0.0, self.cur_height as f32);
        let x1 = (bx1 + pad_r - orig_x).clamp(0.0, self.cur_width as f32);
        let y1 = (by1 + pad_b - orig_y).clamp(0.0, self.cur_height as f32);

        let step = origin_step(self.scale);
        let ox = if step > 0.0 {
            ((x0 / step).floor() * step).clamp(0.0, self.cur_width as f32) as i32
        } else {
            0
        };
        let oy = if step > 0.0 {
            ((y0 / step).floor() * step).clamp(0.0, self.cur_height as f32) as i32
        } else {
            0
        };
        let rx1 = (x1.ceil() as i32).clamp(ox, self.cur_width as i32);
        let ry1 = (y1.ceil() as i32).clamp(oy, self.cur_height as i32);
        let child_w = (rx1 - ox) as u32;
        let child_h = (ry1 - oy) as u32;

        if child_w == 0 || child_h == 0 {
            self.culled_filters += 1;
            self.filter_stack.push(FilterFrame {
                mode: FilterMode::Culled,
                base_transform_depth,
            });
            self.layers.push(LayerKind::Filter);
            return Ok(());
        }

        let mut owned_ops = Vec::new();
        owned_ops
            .try_reserve_exact(ops.len())
            .map_err(|_| Error::new(ErrorKind::OutOfMemory))?;
        owned_ops.extend_from_slice(ops);

        let child_raw = Self::create_native(&self._ctx, child_w, child_h, self.scale)?;
        let abs_ox = self.cur_origin.0 + ox;
        let abs_oy = self.cur_origin.1 + oy;
        let mut child_tx = self.current_transform;
        child_tx[4] -= abs_ox as f32 / self.scale;
        child_tx[5] -= abs_oy as f32 / self.scale;
        // SAFETY: `child_raw` is a fresh live surface; `child_tx` holds six finite floats.
        check(unsafe { ffi::fg_surface_push_transform(child_raw.as_ptr(), child_tx.as_ptr()) })?;

        let saved_raw = mem::replace(&mut self.raw, child_raw);
        let saved_cur_width = self.cur_width;
        let saved_cur_height = self.cur_height;
        let saved_origin = self.cur_origin;
        self.cur_width = child_w;
        self.cur_height = child_h;
        self.cur_origin = (abs_ox, abs_oy);

        self.filter_stack.push(FilterFrame {
            mode: FilterMode::Offscreen {
                saved_raw,
                saved_cur_width,
                saved_cur_height,
                saved_origin,
                local_origin: (ox, oy),
                child_width: child_w,
                child_height: child_h,
                ops: owned_ops,
            },
            base_transform_depth,
        });
        self.layers.push(LayerKind::Filter);
        Ok(())
    }

    /// Applies the filter operations from the matching [`Surface::push_filter_layer`],
    /// composites the filtered pixels onto the enclosing surface, and pops the
    /// filter layer. Fails with [`ErrorKind::ClipStack`] if the top of the
    /// clip/layer stack is not a filter layer.
    pub fn pop_filter_layer(&mut self) -> Result<()> {
        if self.layers.last() != Some(&LayerKind::Filter) {
            return Err(Error::new(ErrorKind::ClipStack));
        }
        let Some(frame) = self.filter_stack.pop() else {
            return Err(Error::new(ErrorKind::Internal));
        };
        self.layers.pop();

        match frame.mode {
            FilterMode::Passthrough => Ok(()),
            FilterMode::Culled => {
                self.culled_filters = self.culled_filters.saturating_sub(1);
                if self.culled_filters == 0 && self.transforms.len() > frame.base_transform_depth {
                    for &(_, local) in &self.transforms[frame.base_transform_depth..] {
                        // SAFETY: `self.raw` is a live surface; `local` has six entries.
                        check(unsafe {
                            ffi::fg_surface_push_transform(self.raw.as_ptr(), local.as_ptr())
                        })?;
                    }
                }
                Ok(())
            }
            FilterMode::Offscreen {
                saved_raw,
                saved_cur_width,
                saved_cur_height,
                saved_origin,
                local_origin,
                child_width,
                child_height,
                ops,
            } => {
                // Always restore parent state before fallible read/filter/blit
                // so the surface never remains pointed at the dropped child.
                let child = mem::replace(&mut self.raw, saved_raw);
                self.cur_width = saved_cur_width;
                self.cur_height = saved_cur_height;
                self.cur_origin = saved_origin;

                let result = (|| -> Result<()> {
                    let byte_len = (child_width as usize)
                        .checked_mul(child_height as usize)
                        .and_then(|px| px.checked_mul(4))
                        .ok_or(Error::new(ErrorKind::TooLarge))?;
                    let mut rgba = Vec::new();
                    rgba.try_reserve_exact(byte_len)
                        .map_err(|_| Error::new(ErrorKind::OutOfMemory))?;
                    rgba.resize(byte_len, 0);
                    // SAFETY: `child` is live and `rgba` has exact size `child_width * child_height * 4`.
                    check(unsafe {
                        ffi::fg_surface_read_rgba(child.as_ptr(), rgba.as_mut_ptr(), rgba.len())
                    })?;
                    drop(child);

                    let scaled = filter::scale_ops(&ops, self.scale)?;
                    filter::apply_filters_rgba(child_width, child_height, &mut rgba, &scaled)?;

                    let img = Image::from_rgba(child_width, child_height, &rgba)?;
                    let raw_img = img.raw().ok_or(Error::new(ErrorKind::Internal))?;
                    // SAFETY: `self.raw` and `raw_img` are live on this thread's context.
                    check(unsafe {
                        ffi::fg_surface_blit_image_device(
                            self.raw.as_ptr(),
                            raw_img,
                            local_origin.0,
                            local_origin.1,
                        )
                    })
                })();

                // Replay any unpopped inner transforms onto the restored parent
                // so subsequent `pop_transform` calls (e.g. DisplayItem unwind) stay balanced.
                if self.transforms.len() > frame.base_transform_depth {
                    for &(_, local) in &self.transforms[frame.base_transform_depth..] {
                        // SAFETY: `self.raw` is live; `local` has six finite entries.
                        let _ = unsafe {
                            ffi::fg_surface_push_transform(self.raw.as_ptr(), local.as_ptr())
                        };
                    }
                }
                result
            }
        }
    }

    /// What the opacity groups drawn on this surface have cost since it was
    /// made.
    pub fn layer_stats(&self) -> LayerStats {
        let mut stats = LayerStats::default();
        // SAFETY: `root_raw` is a live surface; `stats` is a writable `FgLayerStats`.
        let status = unsafe { ffi::fg_surface_layer_stats(self.root_raw(), &mut stats) };
        if check(status).is_err() {
            return LayerStats::default();
        }
        stats
    }

    /// Sets the cap on the bytes of opacity-group bitmaps alive at once
    /// (default: 64 MiB or twice the surface's own pixels, whichever is
    /// more). Groups beyond it are drawn without a bitmap.
    pub fn set_layer_budget(&mut self, bytes: u64) -> Result<()> {
        // SAFETY: `root_raw` is a live surface owned by `self`.
        check(unsafe { ffi::fg_surface_set_layer_budget(self.root_raw(), bytes) })
    }

    /// Post-multiplies a 2D affine matrix `[a, b, c, d, e, f]` into the
    /// surface's current transform (`x' = a*x + c*y + e`, `y' = b*x + d*y + f`),
    /// restoring the saved matrix on [`Surface::pop_transform`].
    pub fn push_transform(&mut self, matrix: [f32; 6]) -> Result<()> {
        if !matrix.iter().all(|v| v.is_finite()) {
            return Err(Error::new(ErrorKind::InvalidArgument));
        }
        if self.culled_filters == 0 {
            // SAFETY: `raw` is a live surface; `matrix` holds six `f32` entries.
            check(unsafe { ffi::fg_surface_push_transform(self.raw.as_ptr(), matrix.as_ptr()) })?;
        }
        let next = multiply_matrix(matrix, self.current_transform);
        self.transforms.push((self.current_transform, matrix));
        self.current_transform = next;
        Ok(())
    }

    /// Restores the transform saved by the matching [`Surface::push_transform`].
    /// Fails with [`ErrorKind::ClipStack`] if none was pushed.
    pub fn pop_transform(&mut self) -> Result<()> {
        if self.transforms.is_empty() {
            return Err(Error::new(ErrorKind::ClipStack));
        }
        if let Some(frame) = self.filter_stack.last()
            && !matches!(frame.mode, FilterMode::Passthrough)
            && self.transforms.len() <= frame.base_transform_depth
        {
            return Err(Error::new(ErrorKind::ClipStack));
        }
        if self.culled_filters == 0 {
            // SAFETY: `raw` is a live surface owned by `self`.
            check(unsafe { ffi::fg_surface_pop_transform(self.raw.as_ptr()) })?;
        }
        if let Some((saved, _)) = self.transforms.pop() {
            self.current_transform = saved;
        }
        Ok(())
    }

    /// Draws an outer (`inset == false`) or inset (`inset == true`) CSS box
    /// shadow for `(rect, radii)`.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_box_shadow(
        &mut self,
        rect: Rect,
        radii: [f32; 4],
        offset: (f32, f32),
        blur: f32,
        spread: f32,
        color: Color,
        inset: bool,
    ) -> Result<()> {
        if self.drawing_suppressed() {
            return Ok(());
        }
        // SAFETY: `raw` is a live surface; `radii` holds four `f32` entries.
        check(unsafe {
            ffi::fg_surface_draw_box_shadow(
                self.raw.as_ptr(),
                rect,
                radii.as_ptr(),
                offset.0,
                offset.1,
                blur,
                spread,
                color,
                u8::from(inset),
            )
        })
    }

    /// Draws a display list in order.
    ///
    /// Stops at the first item that fails and returns its error. Either way
    /// the clip, layer and transform stacks are left as they were found:
    /// anything the list pushed and did not pop is popped, and a pop that
    /// would remove something pushed before the call fails with
    /// [`ErrorKind::ClipStack`].
    pub fn draw(&mut self, items: &[DisplayItem<'_>]) -> Result<()> {
        let base_layers = self.layers.len();
        let base_transforms = self.transforms.len();
        let drawn = items
            .iter()
            .try_for_each(|item| self.draw_item(item, base_layers, base_transforms));
        let mut restored = Ok(());
        while self.layers.len() > base_layers {
            restored = match self.layers.last().copied() {
                Some(LayerKind::Clip) => self.pop_clip(),
                Some(LayerKind::RoundedClip) => self.pop_rounded_clip(),
                Some(LayerKind::PathClip) => self.pop_clip_path(),
                Some(LayerKind::Opacity) => self.pop_opacity(),
                Some(LayerKind::Filter) => self.pop_filter_layer(),
                None => break,
            };
            if restored.is_err() {
                break;
            }
        }
        while self.transforms.len() > base_transforms {
            let res = self.pop_transform();
            if restored.is_ok() {
                restored = res;
            }
            if res.is_err() {
                break;
            }
        }
        drawn.and(restored)
    }

    fn draw_item(
        &mut self,
        item: &DisplayItem<'_>,
        base_layers: usize,
        base_transforms: usize,
    ) -> Result<()> {
        match *item {
            DisplayItem::Clear(color) => self.clear(color),
            DisplayItem::FillRect { rect, color } => self.fill_rect(rect, color),
            DisplayItem::FillRoundedRect { rect, radii, color } => {
                self.fill_rounded_rect(rect, radii, color)
            }
            DisplayItem::StrokeRect { rect, width, color } => self.stroke_rect(rect, width, color),
            DisplayItem::StrokeRoundedRect {
                rect,
                radii,
                width,
                color,
            } => self.stroke_rounded_rect(rect, radii, width, color),
            DisplayItem::Border {
                rect,
                widths,
                colors,
            } => self.draw_border(rect, widths, colors),
            DisplayItem::RoundedBorder {
                rect,
                radii,
                widths,
                colors,
            } => self.draw_rounded_border(rect, radii, widths, colors),
            DisplayItem::Text {
                font,
                text,
                x,
                baseline,
                color,
            } => self.draw_text(font, text, x, baseline, color),
            DisplayItem::Image { image, dest } => self.draw_image(image, dest),
            DisplayItem::PushClip(rect) => self.push_clip(rect),
            DisplayItem::PopClip
                if self.layers.len() > base_layers
                    && self.layers.last() == Some(&LayerKind::Clip) =>
            {
                self.pop_clip()
            }
            DisplayItem::PopClip => Err(Error::new(ErrorKind::ClipStack)),
            DisplayItem::PushRoundedClip { rect, radii } => self.push_rounded_clip(rect, radii),
            DisplayItem::PopRoundedClip
                if self.layers.len() > base_layers
                    && self.layers.last() == Some(&LayerKind::RoundedClip) =>
            {
                self.pop_rounded_clip()
            }
            DisplayItem::PopRoundedClip => Err(Error::new(ErrorKind::ClipStack)),
            DisplayItem::PushClipPath {
                cmds,
                fill_rule,
                bounds,
            } => self.push_clip_path(cmds, fill_rule, bounds),
            DisplayItem::PopClipPath
                if self.layers.len() > base_layers
                    && self.layers.last() == Some(&LayerKind::PathClip) =>
            {
                self.pop_clip_path()
            }
            DisplayItem::PopClipPath => Err(Error::new(ErrorKind::ClipStack)),
            DisplayItem::FillLinearGradient {
                rect,
                radii,
                start,
                end,
                stops,
                repeating,
            } => self.fill_linear_gradient(rect, radii, start, end, stops, repeating),
            DisplayItem::FillRadialGradient {
                rect,
                radii,
                center,
                radius,
                stops,
                repeating,
            } => self.fill_radial_gradient(rect, radii, center, radius, stops, repeating),
            DisplayItem::PushOpacity(opacity) => self.push_opacity(opacity),
            DisplayItem::PopOpacity
                if self.layers.len() > base_layers
                    && self.layers.last() == Some(&LayerKind::Opacity) =>
            {
                self.pop_opacity()
            }
            DisplayItem::PopOpacity => Err(Error::new(ErrorKind::ClipStack)),
            DisplayItem::PushFilterLayer { bounds, ops } => self.push_filter_layer(bounds, ops),
            DisplayItem::PopFilterLayer
                if self.layers.len() > base_layers
                    && self.layers.last() == Some(&LayerKind::Filter) =>
            {
                self.pop_filter_layer()
            }
            DisplayItem::PopFilterLayer => Err(Error::new(ErrorKind::ClipStack)),
            DisplayItem::PushTransform(matrix) => self.push_transform(matrix),
            DisplayItem::PopTransform if self.transforms.len() > base_transforms => {
                self.pop_transform()
            }
            DisplayItem::PopTransform => Err(Error::new(ErrorKind::ClipStack)),
            DisplayItem::DrawBoxShadow {
                rect,
                radii,
                offset,
                blur,
                spread,
                color,
                inset,
            } => self.draw_box_shadow(rect, radii, offset, blur, spread, color, inset),
        }
    }

    /// The surface as straight-alpha RGBA: `width * height * 4` bytes, rows
    /// top to bottom, so device pixel `(x, y)` starts at
    /// `(y * width + x) * 4`.
    pub fn read_pixels(&self) -> Result<Vec<u8>> {
        if !self.pixels {
            return Err(Error::new(ErrorKind::InvalidArgument));
        }
        let byte_len = (self.width as usize)
            .checked_mul(self.height as usize)
            .and_then(|px| px.checked_mul(4))
            .ok_or(Error::new(ErrorKind::TooLarge))?;
        let mut out = Vec::new();
        out.try_reserve_exact(byte_len)
            .map_err(|_| Error::new(ErrorKind::OutOfMemory))?;
        out.resize(byte_len, 0);
        // SAFETY: `root_raw` is a live surface; `out` is writable for the `out.len()` bytes passed.
        check(unsafe { ffi::fg_surface_read_rgba(self.root_raw(), out.as_mut_ptr(), out.len()) })?;
        Ok(out)
    }

    /// Writes the surface to a PNG file with an alpha channel, replacing the
    /// file if it exists.
    pub fn save_png(&self, path: impl AsRef<Path>) -> Result<()> {
        if !self.pixels {
            return Err(Error::new(ErrorKind::InvalidArgument));
        }
        #[cfg(windows)]
        {
            let mut wide: Vec<u16> = path.as_ref().as_os_str().encode_wide().collect();
            if wide.contains(&0) {
                return Err(Error::new(ErrorKind::InvalidArgument));
            }
            wide.push(0);
            // SAFETY: `root_raw` is a live surface; `wide` is NUL-terminated UTF-16.
            check(unsafe { ffi::fg_surface_save_png(self.root_raw(), wide.as_ptr()) })
        }
        #[cfg(unix)]
        {
            let path_ref = path.as_ref();
            if path_ref.as_os_str().as_encoded_bytes().contains(&0) {
                return Err(Error::new(ErrorKind::InvalidArgument));
            }
            let png = self.encode_png()?;
            std::fs::write(path_ref, png).map_err(|error| Error::io(&error))
        }
    }

    /// Encodes the surface as PNG bytes completely in memory (zero temporary
    /// files on disk, safe inside AppContainer sandboxes).
    pub fn encode_png(&self) -> Result<Vec<u8>> {
        if !self.pixels {
            return Err(Error::new(ErrorKind::InvalidArgument));
        }
        let mut sink = VecSink { buf: Vec::new() };
        let mut out_len = 0usize;
        // SAFETY: `root_raw` is live; `sink` and `out_len` live on the stack for the call.
        check(unsafe {
            ffi::fg_surface_encode_png(
                self.root_raw(),
                alloc_vec_sink,
                (&mut sink as *mut VecSink).cast::<c_void>(),
                &mut out_len,
            )
        })?;
        sink.buf.truncate(out_len);
        Ok(sink.buf)
    }

    /// Encodes the surface as JPEG bytes completely in memory (zero temporary
    /// files on disk, safe inside AppContainer sandboxes).
    ///
    /// `quality` must be finite and is clamped to `0.0..=1.0`.
    pub fn encode_jpeg(&self, quality: f32) -> Result<Vec<u8>> {
        if !self.pixels || !quality.is_finite() {
            return Err(Error::new(ErrorKind::InvalidArgument));
        }
        let mut sink = VecSink { buf: Vec::new() };
        let mut out_len = 0usize;
        // SAFETY: `root_raw` is live; `sink` and `out_len` live on the stack for the call.
        check(unsafe {
            ffi::fg_surface_encode_jpeg(
                self.root_raw(),
                quality.clamp(0.0, 1.0),
                alloc_vec_sink,
                (&mut sink as *mut VecSink).cast::<c_void>(),
                &mut out_len,
            )
        })?;
        sink.buf.truncate(out_len);
        Ok(sink.buf)
    }

    /// Copies the surface, unscaled, into the client area of a window, with
    /// its top-left corner at device pixel `(x, y)` of the client area.
    ///
    /// `hwnd` is the window's `HWND` as an integer. Alpha is ignored, so clear
    /// the surface to an opaque colour first. The window's update region is
    /// not validated: inside `WM_PAINT`, either call `ValidateRect` afterwards
    /// or use [`Surface::present_dc`] with the `HDC` from `BeginPaint`.
    ///
    /// A surface without pixels shows nothing (and is not an error).
    pub fn present(&self, hwnd: isize, x: i32, y: i32) -> Result<()> {
        if !self.pixels {
            return Ok(());
        }
        let hwnd = hwnd as *mut c_void;
        // SAFETY: `root_raw` is a live surface; the native side verifies that `hwnd` is a window.
        check(unsafe { ffi::fg_surface_present(self.root_raw(), hwnd, x, y) })
    }

    /// Like [`Surface::present`], into any GDI device context. `hdc` is the
    /// `HDC` as an integer.
    pub fn present_dc(&self, hdc: isize, x: i32, y: i32) -> Result<()> {
        if !self.pixels {
            return Ok(());
        }
        let hdc = hdc as *mut c_void;
        // SAFETY: `root_raw` is a live surface; the native side verifies that `hdc` is a GDI object.
        check(unsafe { ffi::fg_surface_blit_dc(self.root_raw(), hdc, x, y) })
    }
}

fn encode_clip_path(cmds: &[PathCmd]) -> Result<(Vec<u8>, Vec<f32>)> {
    if cmds.len() > MAX_CLIP_CMDS {
        return Err(Error::new(ErrorKind::TooLarge));
    }
    let mut coord_len = 0usize;
    for &cmd in cmds {
        let (ok, add) = match cmd {
            PathCmd::MoveTo(x, y) | PathCmd::LineTo(x, y) => (x.is_finite() && y.is_finite(), 2),
            PathCmd::QuadTo(x1, y1, x2, y2) => (
                x1.is_finite() && y1.is_finite() && x2.is_finite() && y2.is_finite(),
                4,
            ),
            PathCmd::CubicTo(x1, y1, x2, y2, x3, y3) => (
                x1.is_finite()
                    && y1.is_finite()
                    && x2.is_finite()
                    && y2.is_finite()
                    && x3.is_finite()
                    && y3.is_finite(),
                6,
            ),
            PathCmd::Close => (true, 0),
        };
        if !ok {
            return Err(Error::new(ErrorKind::InvalidArgument));
        }
        coord_len += add;
    }
    let mut verbs = Vec::new();
    verbs
        .try_reserve_exact(cmds.len())
        .map_err(|_| Error::new(ErrorKind::OutOfMemory))?;
    let mut coords = Vec::new();
    coords
        .try_reserve_exact(coord_len)
        .map_err(|_| Error::new(ErrorKind::OutOfMemory))?;
    for &cmd in cmds {
        match cmd {
            PathCmd::MoveTo(x, y) => {
                verbs.push(ffi::FG_PATH_MOVE);
                coords.extend_from_slice(&[x, y]);
            }
            PathCmd::LineTo(x, y) => {
                verbs.push(ffi::FG_PATH_LINE);
                coords.extend_from_slice(&[x, y]);
            }
            PathCmd::QuadTo(x1, y1, x2, y2) => {
                verbs.push(ffi::FG_PATH_QUAD);
                coords.extend_from_slice(&[x1, y1, x2, y2]);
            }
            PathCmd::CubicTo(x1, y1, x2, y2, x3, y3) => {
                verbs.push(ffi::FG_PATH_CUBIC);
                coords.extend_from_slice(&[x1, y1, x2, y2, x3, y3]);
            }
            PathCmd::Close => {
                verbs.push(ffi::FG_PATH_CLOSE);
            }
        }
    }
    Ok((verbs, coords))
}

impl fmt::Debug for Surface {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Surface")
            .field("width", &self.width)
            .field("height", &self.height)
            .field("scale", &self.scale)
            .field("pixels", &self.pixels)
            .finish()
    }
}
