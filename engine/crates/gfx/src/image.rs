//! Decoded images.

use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::fmt;
use std::ptr::{self, NonNull};
use std::rc::Rc;

use crate::context::{self, ContextInner};
use crate::error::{Error, ErrorKind, Result, check};
use crate::ffi;

/// Largest width or height accepted by [`encode_rgba_png`] and
/// [`encode_rgba_jpeg`], in pixels.
pub const MAX_ENCODE_SIDE: u32 = ffi::FG_MAX_ENCODE_SIDE;

/// Maximum encoded PNG/JPEG byte length allocated by the callback sink.
const MAX_ENCODED_BYTES: usize = 256 << 20;

pub(crate) struct VecSink {
    pub(crate) buf: Vec<u8>,
}

/// Callback for `fg_*_encode_*`: reserves `len` bytes directly inside a Rust
/// `Vec<u8>` using `try_reserve_exact`, avoiding intermediate copies and
/// panics on OOM.
pub(crate) unsafe extern "C" fn alloc_vec_sink(user: *mut c_void, len: usize) -> *mut u8 {
    if user.is_null() || len > MAX_ENCODED_BYTES {
        return ptr::null_mut();
    }
    // SAFETY: `user` points to a live `VecSink` on the caller's stack for the
    // duration of the FFI call.
    let sink = unsafe { &mut *(user as *mut VecSink) };
    sink.buf.clear();
    if sink.buf.try_reserve_exact(len).is_err() {
        return ptr::null_mut();
    }
    sink.buf.resize(len, 0);
    sink.buf.as_mut_ptr()
}

/// A decoded image, ready to draw.
///
/// The pixels are held once, in the premultiplied format Direct2D draws from
/// directly. Cloning is cheap and gives another handle to the same pixels. An
/// `Image` belongs to the thread that created it.
///
/// An image made by [`Image::deferred`] has its size from the start but no
/// pixels until it is first drawn or read. [`Image::release_pixels`] lets go
/// of them again (for every handle), keeping the size, and the next drawing
/// makes them anew.
#[derive(Clone)]
pub struct Image {
    inner: Rc<ImageInner>,
}

/// What makes a deferred image's pixels.
type Source = Box<dyn Fn() -> Result<Image>>;

enum Pixels {
    /// Decoded when the image was made, kept for its whole life.
    Held(NonNull<ffi::FgImage>),
    /// Made by `source` when first needed, in `held` while they are kept.
    Deferred {
        source: Source,
        held: RefCell<Option<Image>>,
    },
}

struct ImageInner {
    pixels: Pixels,
    width: u32,
    height: u32,
    /// Drawn, or asked for by a surface without pixels, since
    /// [`Image::take_drawn`] last looked.
    drawn: Cell<bool>,
    // Declared last so that it outlives the pixels while this value is dropped.
    _ctx: Rc<ContextInner>,
}

impl Drop for ImageInner {
    fn drop(&mut self) {
        if let Pixels::Held(raw) = self.pixels {
            // SAFETY: `raw` came from an `fg_image_*` constructor and is destroyed exactly once, here.
            unsafe { ffi::fg_image_destroy(raw.as_ptr()) };
        }
    }
}

impl Image {
    /// Decodes an encoded image with the codecs installed in Windows: PNG,
    /// JPEG, GIF (first frame), BMP, ICO and TIFF always, WebP and others
    /// when their codec is present.
    ///
    /// Any bytes are accepted. Bytes no codec recognises give
    /// [`ErrorKind::UnsupportedImage`]; a recognised image that is corrupt or
    /// cut short gives [`ErrorKind::BadImage`].
    pub fn decode(bytes: &[u8]) -> Result<Image> {
        let ctx = context::current()?;
        let mut raw = ptr::null_mut();
        // SAFETY: `bytes` is readable for `bytes.len()` bytes and is not kept after the call.
        check(unsafe { ffi::fg_image_decode(ctx.raw(), bytes.as_ptr(), bytes.len(), &mut raw) })?;
        Self::wrap(raw, ctx)
    }

    /// The size in pixels of an encoded image, read from its header. No
    /// pixel is decoded and nothing is kept, so this costs next to nothing
    /// however large the image is. Errors as [`Image::decode`].
    pub fn probe(bytes: &[u8]) -> Result<(u32, u32)> {
        let ctx = context::current()?;
        let (mut width, mut height) = (0u32, 0u32);
        // SAFETY: `bytes` is readable for `bytes.len()` bytes and is not kept
        // after the call; both out-pointers are live locals.
        check(unsafe {
            ffi::fg_image_probe(
                ctx.raw(),
                bytes.as_ptr(),
                bytes.len(),
                &mut width,
                &mut height,
            )
        })?;
        Ok((width, height))
    }

    /// Decodes an encoded image at a reduced size: `width` by `height`
    /// pixels, or the image's own size where that is smaller (an image is
    /// never made larger than its file; drawing enlarges). Neither may be
    /// zero.
    ///
    /// An image shown smaller than it is stored needs only the pixels it is
    /// shown with: a 4000 by 3000 photograph in a 400 by 300 box takes
    /// 0.5 MB this way instead of 48 MB. A JPEG is also decoded faster,
    /// because the decoder leaves out the detail that would be thrown away.
    pub fn decode_scaled(bytes: &[u8], width: u32, height: u32) -> Result<Image> {
        let ctx = context::current()?;
        let mut raw = ptr::null_mut();
        // SAFETY: `bytes` is readable for `bytes.len()` bytes and is not kept after the call.
        check(unsafe {
            ffi::fg_image_decode_scaled(
                ctx.raw(),
                bytes.as_ptr(),
                bytes.len(),
                width,
                height,
                &mut raw,
            )
        })?;
        Self::wrap(raw, ctx)
    }

    /// Makes an image from straight-alpha RGBA pixels, rows top to bottom.
    /// `rgba.len()` must be `width * height * 4`.
    pub fn from_rgba(width: u32, height: u32, rgba: &[u8]) -> Result<Image> {
        let ctx = context::current()?;
        let mut raw = ptr::null_mut();
        // SAFETY: `rgba` is readable for `rgba.len()` bytes; the callee checks that length.
        check(unsafe {
            ffi::fg_image_from_rgba(
                ctx.raw(),
                width,
                height,
                rgba.as_ptr(),
                rgba.len(),
                &mut raw,
            )
        })?;
        Self::wrap(raw, ctx)
    }

    /// An image `width` by `height` pixels whose pixels are made by
    /// `source` only when they are first needed: when it is drawn on a
    /// surface with pixels, read ([`Image::to_rgba`]) or
    /// [`prepared`](Image::prepare). Nothing is decoded here.
    ///
    /// `source` should give an image of the same size (for example
    /// `Image::decode_scaled(&bytes, width, height)` with a size the file
    /// has room for); one of another size is drawn scaled into the same
    /// place, but cannot be read. If `source` fails, the image draws
    /// nothing and is asked again next time. Neither side may be zero.
    pub fn deferred(
        width: u32,
        height: u32,
        source: impl Fn() -> Result<Image> + 'static,
    ) -> Result<Image> {
        if width == 0 || height == 0 {
            return Err(Error::new(ErrorKind::InvalidArgument));
        }
        let ctx = context::current()?;
        Ok(Image {
            inner: Rc::new(ImageInner {
                pixels: Pixels::Deferred {
                    source: Box::new(source),
                    held: RefCell::new(None),
                },
                width,
                height,
                drawn: Cell::new(false),
                _ctx: ctx,
            }),
        })
    }

    fn wrap(raw: *mut ffi::FgImage, ctx: Rc<ContextInner>) -> Result<Image> {
        let raw = NonNull::new(raw).ok_or(Error::new(ErrorKind::Internal))?;
        // Owned from here on, so the image is released if the query below fails.
        let mut inner = ImageInner {
            pixels: Pixels::Held(raw),
            width: 0,
            height: 0,
            drawn: Cell::new(false),
            _ctx: ctx,
        };
        // SAFETY: `raw` is a live image and both out-pointers are live fields.
        check(unsafe { ffi::fg_image_size(raw.as_ptr(), &mut inner.width, &mut inner.height) })?;
        Ok(Image {
            inner: Rc::new(inner),
        })
    }

    /// Width in pixels.
    pub fn width(&self) -> u32 {
        self.inner.width
    }

    /// Height in pixels.
    pub fn height(&self) -> u32 {
        self.inner.height
    }

    /// Whether this image was made by [`Image::deferred`].
    pub fn is_deferred(&self) -> bool {
        matches!(self.inner.pixels, Pixels::Deferred { .. })
    }

    /// Whether the pixels are in memory now. Always true for an image that
    /// is not deferred.
    pub fn has_pixels(&self) -> bool {
        match &self.inner.pixels {
            Pixels::Held(_) => true,
            Pixels::Deferred { held, .. } => held.borrow().is_some(),
        }
    }

    /// Bytes of pixels held now: four per pixel, 0 for a deferred image
    /// without them.
    pub fn pixel_bytes(&self) -> usize {
        let bytes = |image: &Image| image.inner.width as usize * image.inner.height as usize * 4;
        match &self.inner.pixels {
            Pixels::Held(_) => bytes(self),
            Pixels::Deferred { held, .. } => held.borrow().as_ref().map_or(0, bytes),
        }
    }

    /// Makes a deferred image's pixels now if it has none (does nothing to
    /// another image).
    pub fn prepare(&self) -> Result<()> {
        self.resolved().map(|_| ())
    }

    /// Lets go of a deferred image's pixels, for every handle to it, and
    /// says how many bytes that was. They are made again when next needed.
    /// An image that is not deferred keeps its pixels (0).
    pub fn release_pixels(&self) -> usize {
        match &self.inner.pixels {
            Pixels::Held(_) => 0,
            Pixels::Deferred { held, .. } => {
                let taken = held.borrow_mut().take();
                taken.map_or(0, |image| image.pixel_bytes())
            }
        }
    }

    /// Whether the image was drawn, or asked for by a surface without
    /// pixels ([`Surface::probe`](crate::Surface::probe)), since the last
    /// call; and forgets it.
    pub fn take_drawn(&self) -> bool {
        self.inner.drawn.replace(false)
    }

    pub(crate) fn note_drawn(&self) {
        self.inner.drawn.set(true);
    }

    /// The image whose pixels are drawn: this one, or a deferred image's
    /// pixels, made now if need be.
    pub(crate) fn resolved(&self) -> Result<Image> {
        match &self.inner.pixels {
            Pixels::Held(_) => Ok(self.clone()),
            Pixels::Deferred { source, held } => {
                let existing = held.borrow().clone();
                if let Some(image) = existing {
                    return Ok(image);
                }
                // A source that gives another deferred image is followed
                // to its pixels.
                let made = source()?.resolved()?;
                *held.borrow_mut() = Some(made.clone());
                Ok(made)
            }
        }
    }

    /// The pixels as straight-alpha RGBA, rows top to bottom, four bytes per
    /// pixel.
    ///
    /// Opaque pixels come back exactly. Because the image is stored
    /// premultiplied, the colour of a translucent pixel is rounded to what its
    /// alpha can represent, and a fully transparent pixel comes back as
    /// transparent black.
    pub fn to_rgba(&self) -> Result<Vec<u8>> {
        let image = self.resolved()?;
        if (image.width(), image.height()) != (self.width(), self.height()) {
            return Err(Error::new(ErrorKind::Internal));
        }
        let raw = image.raw().ok_or(Error::new(ErrorKind::Internal))?;
        let byte_len = (self.inner.width as usize)
            .checked_mul(self.inner.height as usize)
            .and_then(|px| px.checked_mul(4))
            .ok_or(Error::new(ErrorKind::TooLarge))?;
        let mut out = Vec::new();
        out.try_reserve_exact(byte_len)
            .map_err(|_| Error::new(ErrorKind::OutOfMemory))?;
        out.resize(byte_len, 0);
        // SAFETY: `raw` is a live image; `out` is writable for the `out.len()` bytes passed as its length.
        check(unsafe { ffi::fg_image_read_rgba(raw, out.as_mut_ptr(), out.len()) })?;
        Ok(out)
    }

    /// The native image of one made with its pixels (`None` for a deferred
    /// one: see [`Image::resolved`]).
    pub(crate) fn raw(&self) -> Option<*const ffi::FgImage> {
        match &self.inner.pixels {
            Pixels::Held(raw) => Some(raw.as_ptr()),
            Pixels::Deferred { .. } => None,
        }
    }
}

impl fmt::Debug for Image {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Image")
            .field("width", &self.inner.width)
            .field("height", &self.inner.height)
            .field("deferred", &self.is_deferred())
            .finish()
    }
}

fn validate_encode_rgba(width: u32, height: u32, rgba: &[u8]) -> Result<()> {
    if width == 0 || height == 0 {
        return Err(Error::new(ErrorKind::InvalidArgument));
    }
    if width > MAX_ENCODE_SIDE || height > MAX_ENCODE_SIDE {
        return Err(Error::new(ErrorKind::TooLarge));
    }
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|px| px.checked_mul(4))
        .ok_or(Error::new(ErrorKind::TooLarge))?;
    if rgba.len() != expected {
        return Err(Error::new(ErrorKind::InvalidArgument));
    }
    Ok(())
}

/// Encodes straight-alpha RGBA pixels to a PNG byte vector completely in
/// memory (zero temporary files on disk, safe in AppContainer sandboxes).
///
/// Validates `width > 0`, `height > 0`, `width <= MAX_ENCODE_SIDE`,
/// `height <= MAX_ENCODE_SIDE`, and `rgba.len() == width * height * 4`.
pub fn encode_rgba_png(width: u32, height: u32, rgba: &[u8]) -> Result<Vec<u8>> {
    validate_encode_rgba(width, height, rgba)?;
    let ctx = context::current()?;
    let mut sink = VecSink { buf: Vec::new() };
    let mut out_len = 0usize;
    // SAFETY: `rgba` is readable for `rgba.len()` bytes; `sink` and `out_len`
    // live on the stack for the duration of the call.
    check(unsafe {
        ffi::fg_encode_rgba_png(
            ctx.raw(),
            width,
            height,
            rgba.as_ptr(),
            rgba.len(),
            alloc_vec_sink,
            (&mut sink as *mut VecSink).cast::<c_void>(),
            &mut out_len,
        )
    })?;
    sink.buf.truncate(out_len);
    Ok(sink.buf)
}

/// Encodes straight-alpha RGBA pixels to a JPEG byte vector completely in
/// memory (zero temporary files on disk, safe in AppContainer sandboxes).
///
/// `quality` must be finite and is clamped to `0.0..=1.0`. Translucent pixels
/// are composited over black (matching HTML Canvas JPEG export). Validates
/// `width > 0`, `height > 0`, `width <= MAX_ENCODE_SIDE`,
/// `height <= MAX_ENCODE_SIDE`, and `rgba.len() == width * height * 4`.
pub fn encode_rgba_jpeg(width: u32, height: u32, rgba: &[u8], quality: f32) -> Result<Vec<u8>> {
    validate_encode_rgba(width, height, rgba)?;
    if !quality.is_finite() {
        return Err(Error::new(ErrorKind::InvalidArgument));
    }
    let ctx = context::current()?;
    let mut sink = VecSink { buf: Vec::new() };
    let mut out_len = 0usize;
    // SAFETY: `rgba` is readable for `rgba.len()` bytes; `sink` and `out_len`
    // live on the stack for the duration of the call.
    check(unsafe {
        ffi::fg_encode_rgba_jpeg(
            ctx.raw(),
            width,
            height,
            rgba.as_ptr(),
            rgba.len(),
            quality.clamp(0.0, 1.0),
            alloc_vec_sink,
            (&mut sink as *mut VecSink).cast::<c_void>(),
            &mut out_len,
        )
    })?;
    sink.buf.truncate(out_len);
    Ok(sink.buf)
}
