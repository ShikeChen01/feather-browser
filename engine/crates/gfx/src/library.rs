//! Fonts loaded from files or bytes instead of installed in Windows.

use std::fmt;
use std::path::Path;
use std::ptr::{self, NonNull};
use std::rc::Rc;

use crate::context::{self, ContextInner};
use crate::error::{Error, ErrorKind, Result, check};
use crate::ffi;

/// The slope of a face, as CSS `font-style` names it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum FontStyle {
    #[default]
    Normal,
    /// The upright design slanted.
    Oblique,
    /// A design of its own for slanted text.
    Italic,
}

impl FontStyle {
    fn to_raw(self) -> u8 {
        match self {
            FontStyle::Normal => ffi::FG_STYLE_NORMAL,
            FontStyle::Oblique => ffi::FG_STYLE_OBLIQUE,
            FontStyle::Italic => ffi::FG_STYLE_ITALIC,
        }
    }

    fn from_raw(raw: u8) -> FontStyle {
        match raw {
            ffi::FG_STYLE_OBLIQUE => FontStyle::Oblique,
            ffi::FG_STYLE_ITALIC => FontStyle::Italic,
            _ => FontStyle::Normal,
        }
    }
}

/// Names one font file in the [`FontLibrary`] it was added to, for
/// [`FontLibrary::remove`]. Never reused within a library.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct FontSourceId(u32);

/// One face that a call to `FontLibrary::add_*` registered: what to ask for
/// in a [`FontDesc`](crate::FontDesc) to get it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoadedFace {
    /// The file the face came from. All faces of one call share it.
    pub source: FontSourceId,
    /// The family name the face is found under.
    pub family: String,
    /// Weight from 1 to 999: 400 is regular, 700 bold.
    pub weight: u16,
    pub style: FontStyle,
    /// `true` if family, weight and style are the font's own, read from the
    /// file; `false` if a [`FaceOverride`] chose them.
    pub own_name: bool,
}

/// Registers a font under a family name, weight and style chosen by the
/// caller instead of the font's own, as a CSS `@font-face` rule does with its
/// `font-family`, `font-weight` and `font-style` descriptors.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct FaceOverride {
    /// The family name to register under. Must not be empty or longer than
    /// 256 bytes.
    pub family: String,
    /// Weight from 1 to 999; values outside are clamped.
    pub weight: u16,
    pub style: FontStyle,
}

impl FaceOverride {
    /// The family name with regular weight and normal style, the initial
    /// values of the `@font-face` descriptors.
    pub fn new(family: impl Into<String>) -> Self {
        Self {
            family: family.into(),
            weight: 400,
            style: FontStyle::Normal,
        }
    }

    /// The same override with another weight.
    pub fn weight(mut self, weight: u16) -> Self {
        self.weight = weight;
        self
    }

    /// The same override with another style.
    pub fn style(mut self, style: FontStyle) -> Self {
        self.style = style;
        self
    }
}

/// A private set of fonts loaded from files or bytes: the Ahem test font, the
/// web fonts of one document.
///
/// [`Font::with_library`](crate::Font::with_library) looks families up here
/// before the installed fonts. Nothing else sees a library's fonts: not
/// [`Font::new`](crate::Font::new), not another library, not other programs.
///
/// Windows reads the files: TrueType and OpenType/CFF fonts, collections of
/// them, and both packed as WOFF or WOFF2. The bytes are copied, so the
/// caller's buffer is free again when the call returns.
///
/// A [`Font`](crate::Font) that got a loaded family keeps the files that were
/// in the library when it was made, all of them and not only its own.
/// Removing a file, or dropping the library, therefore does not disturb fonts
/// that already exist; a file's memory is released when the library no longer
/// has it and the last font made while it did is dropped. Fonts made earlier
/// do not see files added later: make the `Font` again.
///
/// Like everything in this crate a library belongs to the thread that
/// created it.
pub struct FontLibrary {
    raw: NonNull<ffi::FgFontLibrary>,
    // Declared last so that it outlives `raw` while this value is dropped.
    _ctx: Rc<ContextInner>,
}

impl Drop for FontLibrary {
    fn drop(&mut self) {
        // SAFETY: `raw` came from `fg_font_library_create` and is destroyed exactly once, here.
        unsafe { ffi::fg_font_library_destroy(self.raw.as_ptr()) };
    }
}

impl FontLibrary {
    /// Largest font file, in bytes, as given and after unpacking WOFF or
    /// WOFF2. Anything larger fails with [`ErrorKind::TooLarge`].
    pub const MAX_BYTES: usize = 1 << 28;

    /// An empty library.
    pub fn new() -> Result<FontLibrary> {
        let ctx = context::current()?;
        let mut raw = ptr::null_mut();
        // SAFETY: `raw` is a live local for the library pointer to be written to.
        check(unsafe { ffi::fg_font_library_create(ctx.raw(), &mut raw) })?;
        let raw = NonNull::new(raw).ok_or(Error::new(ErrorKind::Internal))?;
        Ok(FontLibrary { raw, _ctx: ctx })
    }

    /// Shares the files added from now on only with libraries of the same
    /// partition, not with every library: give each origin (or each
    /// top-level site) its own, so that what one page loaded cannot be seen
    /// by another through the cache. The default is the empty partition,
    /// shared by all libraries that set none. At most 256 bytes; longer
    /// fails with [`ErrorKind::InvalidArgument`].
    pub fn set_partition(&mut self, partition: &str) -> Result<()> {
        let raw = ffi::FgStr {
            ptr: partition.as_ptr(),
            len: partition.len(),
        };
        // SAFETY: the library is alive and of this thread; `partition` outlives the call.
        check(unsafe { ffi::fg_font_library_set_partition(self.raw.as_ptr(), raw) })
    }

    /// Adds a font file held in memory, every face in it under its own
    /// family name, weight and style.
    ///
    /// Returns the faces that are now available, at least one: a collection
    /// file gives one per font in it, a variable font one per named instance.
    /// Bytes that are not a font fail with [`ErrorKind::BadFont`] and leave
    /// the library as it was.
    pub fn add_bytes(&mut self, bytes: &[u8]) -> Result<Vec<LoadedFace>> {
        self.add(bytes, None)
    }

    /// Adds the first face of a font file held in memory under the family
    /// name, weight and style of `face`, whatever the font calls itself.
    ///
    /// The font is then matched as what it was declared to be: asking for
    /// bold from a family that only has a face declared regular gives that
    /// face emboldened by DirectWrite, as browsers do. Of several faces
    /// registered under the same family, weight and style, the one added
    /// last is used.
    pub fn add_bytes_as(&mut self, bytes: &[u8], face: &FaceOverride) -> Result<Vec<LoadedFace>> {
        self.add(bytes, Some(face))
    }

    /// Reads a font file and adds it as [`FontLibrary::add_bytes`] does. The
    /// file is read into memory and not kept open. A file that cannot be
    /// read fails with [`ErrorKind::Io`].
    pub fn add_file(&mut self, path: impl AsRef<Path>) -> Result<Vec<LoadedFace>> {
        self.add(&read_font(path.as_ref())?, None)
    }

    /// Reads a font file and adds it as [`FontLibrary::add_bytes_as`] does.
    pub fn add_file_as(
        &mut self,
        path: impl AsRef<Path>,
        face: &FaceOverride,
    ) -> Result<Vec<LoadedFace>> {
        self.add(&read_font(path.as_ref())?, Some(face))
    }

    fn add(&mut self, bytes: &[u8], face: Option<&FaceOverride>) -> Result<Vec<LoadedFace>> {
        let raw_override = face.map(|face| ffi::FgFaceOverride {
            family: ffi::FgStr {
                ptr: face.family.as_ptr(),
                len: face.family.len(),
            },
            weight: face.weight,
            style: face.style.to_raw(),
        });
        let override_ptr = raw_override.as_ref().map_or(ptr::null(), ptr::from_ref);
        let (mut source, mut count) = (0u32, 0u32);
        // SAFETY: `bytes` is readable for its length; `override_ptr` is null or points at
        // `raw_override`, whose name borrows from `face`; all of them outlive the call.
        check(unsafe {
            ffi::fg_font_library_add(
                self.raw.as_ptr(),
                bytes.as_ptr(),
                bytes.len(),
                override_ptr,
                &mut source,
                &mut count,
            )
        })?;
        (0..count).map(|index| self.face(source, index)).collect()
    }

    fn face(&self, source: u32, index: u32) -> Result<LoadedFace> {
        let mut info = ffi::FgFaceInfo::default();
        let mut len = 0;
        // SAFETY: a null buffer with capacity 0 asks only for the length of the name.
        check(unsafe {
            ffi::fg_font_library_face(
                self.raw.as_ptr(),
                source,
                index,
                &mut info,
                ptr::null_mut(),
                0,
                &mut len,
            )
        })?;
        let mut name = vec![0u8; len];
        // SAFETY: `name` is writable for the `name.len()` bytes passed as capacity.
        check(unsafe {
            ffi::fg_font_library_face(
                self.raw.as_ptr(),
                source,
                index,
                &mut info,
                name.as_mut_ptr(),
                name.len(),
                &mut len,
            )
        })?;
        Ok(LoadedFace {
            source: FontSourceId(source),
            family: String::from_utf8_lossy(&name).into_owned(),
            weight: info.weight,
            style: FontStyle::from_raw(info.style),
            own_name: info.own_name != 0,
        })
    }

    /// Takes a font file, with all its faces, out of the library. Returns
    /// `false` if it is not in this library (any more).
    ///
    /// Fonts already made keep working; the file's memory is released when
    /// the last font made from this library while it held the file is
    /// dropped.
    pub fn remove(&mut self, source: FontSourceId) -> Result<bool> {
        let mut removed = 0u8;
        // SAFETY: `raw` is a live library and `removed` a live local to write to.
        check(unsafe { ffi::fg_font_library_remove(self.raw.as_ptr(), source.0, &mut removed) })?;
        Ok(removed != 0)
    }

    pub(crate) fn raw(&self) -> *mut ffi::FgFontLibrary {
        self.raw.as_ptr()
    }
}

/// The whole file, unless it is too large to be a font this crate loads.
fn read_font(path: &Path) -> Result<Vec<u8>> {
    let size = std::fs::metadata(path)
        .map_err(|error| Error::io(&error))?
        .len();
    if size > FontLibrary::MAX_BYTES as u64 {
        return Err(Error::new(ErrorKind::TooLarge));
    }
    std::fs::read(path).map_err(|error| Error::io(&error))
}

impl fmt::Debug for FontLibrary {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FontLibrary").finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    //! The parts of the library ABI that the safe wrapper never exercises:
    //! it only asks about faces that exist and only passes styles it has.

    use super::*;

    #[test]
    fn the_abi_rejects_what_the_wrapper_never_passes() {
        let library = FontLibrary::new().unwrap();
        let raw = library.raw.as_ptr();
        let (mut source, mut count) = (7u32, 7u32);

        // A style that is none of the three.
        let name = "Name";
        let bad_style = ffi::FgFaceOverride {
            family: ffi::FgStr {
                ptr: name.as_ptr(),
                len: name.len(),
            },
            weight: 400,
            style: 3,
        };
        let bytes = [0u8; 16];
        // SAFETY: `bytes` is readable for its length; the override and the outputs are live locals.
        let status = unsafe {
            ffi::fg_font_library_add(
                raw,
                bytes.as_ptr(),
                bytes.len(),
                &bad_style,
                &mut source,
                &mut count,
            )
        };
        assert_eq!(status, ffi::FG_ERR_INVALID_ARG);
        assert_eq!(
            (source, count),
            (0, 0),
            "the outputs are cleared on failure"
        );

        // A file and a face that do not exist.
        let mut info = ffi::FgFaceInfo::default();
        let mut len = 7usize;
        for (source, index) in [(0, 0), (1, 0), (u32::MAX, u32::MAX)] {
            // SAFETY: a null buffer with capacity 0 is allowed; the outputs are live locals.
            let status = unsafe {
                ffi::fg_font_library_face(
                    raw,
                    source,
                    index,
                    &mut info,
                    ptr::null_mut(),
                    0,
                    &mut len,
                )
            };
            assert_eq!(status, ffi::FG_ERR_INVALID_ARG);
            assert_eq!(len, 0);
        }

        // Removing a file that was never there is not an error.
        let mut removed = 7u8;
        // SAFETY: `raw` is a live library and `removed` a live local.
        let status = unsafe { ffi::fg_font_library_remove(raw, 12345, &mut removed) };
        assert_eq!((status, removed), (ffi::FG_OK, 0));

        // Null where a pointer is required.
        // SAFETY: the null pointers are what is being tested; the call must refuse them.
        let status = unsafe {
            ffi::fg_font_library_add(
                raw,
                bytes.as_ptr(),
                bytes.len(),
                ptr::null(),
                ptr::null_mut(),
                &mut count,
            )
        };
        assert_eq!(status, ffi::FG_ERR_INVALID_ARG);
        // SAFETY: as above.
        let status = unsafe { ffi::fg_font_library_create(ptr::null_mut(), &mut ptr::null_mut()) };
        assert_eq!(status, ffi::FG_ERR_INVALID_ARG);
        // SAFETY: destroying nothing is allowed.
        unsafe { ffi::fg_font_library_destroy(ptr::null_mut()) };
    }
}
