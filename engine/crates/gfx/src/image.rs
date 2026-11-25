//! Decoded images.

use std::fmt;
use std::ptr::{self, NonNull};
use std::rc::Rc;

use crate::context::{self, ContextInner};
use crate::error::{Error, ErrorKind, Result, check};
use crate::ffi;

/// A decoded image, ready to draw.
///
/// The pixels are held once, in the premultiplied format Direct2D draws from
/// directly. Cloning is cheap and gives another handle to the same pixels. An
/// `Image` belongs to the thread that created it.
#[derive(Clone)]
pub struct Image {
    inner: Rc<ImageInner>,
}

struct ImageInner {
    raw: NonNull<ffi::FgImage>,
    width: u32,
    height: u32,
    // Declared last so that it outlives `raw` while this value is dropped.
    _ctx: Rc<ContextInner>,
}

impl Drop for ImageInner {
    fn drop(&mut self) {
        // SAFETY: `raw` came from an `fg_image_*` constructor and is destroyed exactly once, here.
        unsafe { ffi::fg_image_destroy(self.raw.as_ptr()) };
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

    fn wrap(raw: *mut ffi::FgImage, ctx: Rc<ContextInner>) -> Result<Image> {
        let raw = NonNull::new(raw).ok_or(Error::new(ErrorKind::Internal))?;
        // Owned from here on, so the image is released if the query below fails.
        let mut inner = ImageInner {
            raw,
            width: 0,
            height: 0,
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

    /// The pixels as straight-alpha RGBA, rows top to bottom, four bytes per
    /// pixel.
    ///
    /// Opaque pixels come back exactly. Because the image is stored
    /// premultiplied, the colour of a translucent pixel is rounded to what its
    /// alpha can represent, and a fully transparent pixel comes back as
    /// transparent black.
    pub fn to_rgba(&self) -> Result<Vec<u8>> {
        let mut out = vec![0u8; self.inner.width as usize * self.inner.height as usize * 4];
        // SAFETY: `out` is writable for the `out.len()` bytes passed as its length.
        check(unsafe { ffi::fg_image_read_rgba(self.raw(), out.as_mut_ptr(), out.len()) })?;
        Ok(out)
    }

    pub(crate) fn raw(&self) -> *const ffi::FgImage {
        self.inner.raw.as_ptr()
    }
}

impl fmt::Debug for Image {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Image")
            .field("width", &self.inner.width)
            .field("height", &self.inner.height)
            .finish()
    }
}
