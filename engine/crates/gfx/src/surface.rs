//! Off-screen drawing surfaces and the display list they draw.

use std::ffi::c_void;
use std::fmt;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::ptr::{self, NonNull};
use std::rc::Rc;

use crate::context::{self, ContextInner};
use crate::error::{Error, ErrorKind, Result, check};
use crate::ffi;
use crate::image::Image;
use crate::text::Font;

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

/// One drawing command. A display list is a slice of these, drawn in order by
/// [`Surface::draw`]; each variant does what the `Surface` method of the same
/// name does.
///
/// Items borrow their font, text and image, so a list costs nothing to build
/// from a layout tree that outlives it.
#[derive(Clone, Copy, Debug)]
pub enum DisplayItem<'a> {
    /// [`Surface::clear`]
    Clear(Color),
    /// [`Surface::fill_rect`]
    FillRect { rect: Rect, color: Color },
    /// [`Surface::stroke_rect`]
    StrokeRect {
        rect: Rect,
        width: f32,
        color: Color,
    },
    /// [`Surface::draw_border`]
    Border {
        rect: Rect,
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
}

/// An off-screen bitmap to draw on, in system memory.
///
/// Drawing is done by Direct2D's software rasteriser, so the result does not
/// depend on the graphics card. Shapes are anti-aliased; ones whose edges
/// fall on device pixel boundaries come out exact. A `Surface` belongs to the
/// thread that created it.
pub struct Surface {
    raw: NonNull<ffi::FgSurface>,
    width: u32,
    height: u32,
    scale: f32,
    clip_depth: usize,
    // Declared last so that it outlives `raw` while this value is dropped.
    _ctx: Rc<ContextInner>,
}

impl Drop for Surface {
    fn drop(&mut self) {
        // SAFETY: `raw` came from `fg_surface_create` and is destroyed exactly once, here.
        unsafe { ffi::fg_surface_destroy(self.raw.as_ptr()) };
    }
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
        let mut raw = ptr::null_mut();
        // SAFETY: `raw` is a live local for the surface pointer to be written to.
        check(unsafe { ffi::fg_surface_create(ctx.raw(), width, height, scale, &mut raw) })?;
        let raw = NonNull::new(raw).ok_or(Error::new(ErrorKind::Internal))?;
        Ok(Surface {
            raw,
            width,
            height,
            scale,
            clip_depth: 0,
            _ctx: ctx,
        })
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
        // SAFETY: `raw` is a live surface owned by `self`.
        check(unsafe { ffi::fg_surface_clear(self.raw.as_ptr(), color) })
    }

    /// Fills a rectangle. A rectangle with no area draws nothing.
    pub fn fill_rect(&mut self, rect: Rect, color: Color) -> Result<()> {
        // SAFETY: `raw` is a live surface owned by `self`.
        check(unsafe { ffi::fg_surface_fill_rect(self.raw.as_ptr(), rect, color) })
    }

    /// Outlines a rectangle with a solid band `width` wide lying just inside
    /// its edges, like a uniform CSS border.
    pub fn stroke_rect(&mut self, rect: Rect, width: f32, color: Color) -> Result<()> {
        // SAFETY: `raw` is a live surface owned by `self`.
        check(unsafe { ffi::fg_surface_stroke_rect(self.raw.as_ptr(), rect, width, color) })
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
        let (widths, colors) = (widths.to_array(), colors.to_array());
        // SAFETY: `raw` is a live surface; both arrays hold the four entries the call reads.
        check(unsafe {
            ffi::fg_surface_draw_border(self.raw.as_ptr(), rect, widths.as_ptr(), colors.as_ptr())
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

    /// Draws the whole image scaled to fill `dest`, with bilinear filtering.
    pub fn draw_image(&mut self, image: &Image, dest: Rect) -> Result<()> {
        // SAFETY: `raw` and `image` are live objects of this thread's context.
        check(unsafe { ffi::fg_surface_draw_image(self.raw.as_ptr(), image.raw(), dest) })
    }

    /// Restricts drawing to `rect`, intersected with any clip already in
    /// force, until the matching [`Surface::pop_clip`]. The clip's edges snap
    /// to device pixels.
    pub fn push_clip(&mut self, rect: Rect) -> Result<()> {
        // SAFETY: `raw` is a live surface owned by `self`.
        check(unsafe { ffi::fg_surface_push_clip(self.raw.as_ptr(), rect) })?;
        self.clip_depth += 1;
        Ok(())
    }

    /// Removes the clip most recently pushed. Fails with
    /// [`ErrorKind::ClipStack`] if there is none.
    pub fn pop_clip(&mut self) -> Result<()> {
        // SAFETY: `raw` is a live surface owned by `self`.
        check(unsafe { ffi::fg_surface_pop_clip(self.raw.as_ptr()) })?;
        self.clip_depth -= 1;
        Ok(())
    }

    /// Draws a display list in order.
    ///
    /// Stops at the first item that fails and returns its error. Either way
    /// the clip stack is left as it was found: clips the list pushed and did
    /// not pop are popped, and a `PopClip` that would remove a clip pushed
    /// before the call fails with [`ErrorKind::ClipStack`].
    pub fn draw(&mut self, items: &[DisplayItem<'_>]) -> Result<()> {
        let base = self.clip_depth;
        let drawn = items.iter().try_for_each(|item| self.draw_item(item, base));
        let mut restored = Ok(());
        while self.clip_depth > base {
            restored = self.pop_clip();
            if restored.is_err() {
                break;
            }
        }
        drawn.and(restored)
    }

    fn draw_item(&mut self, item: &DisplayItem<'_>, base_depth: usize) -> Result<()> {
        match *item {
            DisplayItem::Clear(color) => self.clear(color),
            DisplayItem::FillRect { rect, color } => self.fill_rect(rect, color),
            DisplayItem::StrokeRect { rect, width, color } => self.stroke_rect(rect, width, color),
            DisplayItem::Border {
                rect,
                widths,
                colors,
            } => self.draw_border(rect, widths, colors),
            DisplayItem::Text {
                font,
                text,
                x,
                baseline,
                color,
            } => self.draw_text(font, text, x, baseline, color),
            DisplayItem::Image { image, dest } => self.draw_image(image, dest),
            DisplayItem::PushClip(rect) => self.push_clip(rect),
            DisplayItem::PopClip if self.clip_depth > base_depth => self.pop_clip(),
            DisplayItem::PopClip => Err(Error::new(ErrorKind::ClipStack)),
        }
    }

    /// The surface as straight-alpha RGBA: `width * height * 4` bytes, rows
    /// top to bottom, so device pixel `(x, y)` starts at
    /// `(y * width + x) * 4`.
    pub fn read_pixels(&self) -> Result<Vec<u8>> {
        let mut out = vec![0u8; self.width as usize * self.height as usize * 4];
        // SAFETY: `raw` is a live surface; `out` is writable for the `out.len()` bytes passed.
        check(unsafe {
            ffi::fg_surface_read_rgba(self.raw.as_ptr(), out.as_mut_ptr(), out.len())
        })?;
        Ok(out)
    }

    /// Writes the surface to a PNG file with an alpha channel, replacing the
    /// file if it exists.
    pub fn save_png(&self, path: impl AsRef<Path>) -> Result<()> {
        let mut wide: Vec<u16> = path.as_ref().as_os_str().encode_wide().collect();
        if wide.contains(&0) {
            return Err(Error::new(ErrorKind::InvalidArgument));
        }
        wide.push(0);
        // SAFETY: `raw` is a live surface; `wide` is NUL-terminated UTF-16.
        check(unsafe { ffi::fg_surface_save_png(self.raw.as_ptr(), wide.as_ptr()) })
    }

    /// Copies the surface, unscaled, into the client area of a window, with
    /// its top-left corner at device pixel `(x, y)` of the client area.
    ///
    /// `hwnd` is the window's `HWND` as an integer. Alpha is ignored, so clear
    /// the surface to an opaque colour first. The window's update region is
    /// not validated: inside `WM_PAINT`, either call `ValidateRect` afterwards
    /// or use [`Surface::present_dc`] with the `HDC` from `BeginPaint`.
    pub fn present(&self, hwnd: isize, x: i32, y: i32) -> Result<()> {
        let hwnd = hwnd as *mut c_void;
        // SAFETY: `raw` is a live surface; the native side verifies that `hwnd` is a window.
        check(unsafe { ffi::fg_surface_present(self.raw.as_ptr(), hwnd, x, y) })
    }

    /// Like [`Surface::present`], into any GDI device context. `hdc` is the
    /// `HDC` as an integer.
    pub fn present_dc(&self, hdc: isize, x: i32, y: i32) -> Result<()> {
        let hdc = hdc as *mut c_void;
        // SAFETY: `raw` is a live surface; the native side verifies that `hdc` is a GDI object.
        check(unsafe { ffi::fg_surface_blit_dc(self.raw.as_ptr(), hdc, x, y) })
    }
}

impl fmt::Debug for Surface {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Surface")
            .field("width", &self.width)
            .field("height", &self.height)
            .field("scale", &self.scale)
            .finish()
    }
}
