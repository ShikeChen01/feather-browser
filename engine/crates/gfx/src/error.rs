//! The error type shared by every fallible call.

use std::fmt;

use crate::ffi;

/// What went wrong, in terms a caller can act on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ErrorKind {
    /// An argument was rejected: a non-finite number, a zero-sized surface, a
    /// pixel buffer of the wrong length.
    InvalidArgument,
    /// Windows could not allocate what the call needed.
    OutOfMemory,
    /// COM could not be initialised on this thread.
    Com,
    /// A DirectWrite call failed (fonts and text).
    DirectWrite,
    /// A Direct2D call failed (drawing).
    Direct2D,
    /// A Windows Imaging Component call failed (pixel conversion, encoding).
    Imaging,
    /// No codec installed in Windows recognises the image bytes.
    UnsupportedImage,
    /// A codec recognised the image but its data is corrupt or cut short.
    BadImage,
    /// The bytes are not a font file Windows can use: not a font at all, cut
    /// short, or damaged where DirectWrite reads it.
    BadFont,
    /// A surface, image, font file or text run is over the size limits.
    TooLarge,
    /// A file could not be read or written.
    Io,
    /// Copying a surface to a window or device context failed.
    Gdi,
    /// A clip was popped that this surface, or this display list, did not push.
    ClipStack,
    /// The native layer reported something the wrapper should have prevented.
    Internal,
}

/// A failed call: the [`ErrorKind`] and the Windows `HRESULT` behind it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Error {
    kind: ErrorKind,
    hresult: i32,
}

impl Error {
    pub(crate) fn new(kind: ErrorKind) -> Self {
        Self { kind, hresult: 0 }
    }

    /// A file that could not be read, with the `HRESULT` form of the Windows
    /// error code when there is one.
    pub(crate) fn io(error: &std::io::Error) -> Self {
        let hresult = match error.raw_os_error() {
            // HRESULT_FROM_WIN32: failure, facility 7 (Win32), the code.
            Some(code @ 1..=0xFFFF) => (0x8007_0000u32 | code as u32) as i32,
            _ => 0,
        };
        Self {
            kind: ErrorKind::Io,
            hresult,
        }
    }

    /// What went wrong.
    pub fn kind(&self) -> ErrorKind {
        self.kind
    }

    /// The `HRESULT` Windows returned, or 0 when the call was rejected before
    /// it reached Windows.
    pub fn hresult(&self) -> i32 {
        self.hresult
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let what = match self.kind {
            ErrorKind::InvalidArgument => "invalid argument",
            ErrorKind::OutOfMemory => "out of memory",
            ErrorKind::Com => "COM could not be initialised",
            ErrorKind::DirectWrite => "DirectWrite call failed",
            ErrorKind::Direct2D => "Direct2D call failed",
            ErrorKind::Imaging => "Windows Imaging Component call failed",
            ErrorKind::UnsupportedImage => "no installed codec recognises the image",
            ErrorKind::BadImage => "image data is corrupt",
            ErrorKind::BadFont => "not a usable font file",
            ErrorKind::TooLarge => "over the size limit",
            ErrorKind::Io => "file could not be read or written",
            ErrorKind::Gdi => "copying to the window failed",
            ErrorKind::ClipStack => "clip popped without a matching push",
            ErrorKind::Internal => "internal error in the native layer",
        };
        if self.hresult == 0 {
            f.write_str(what)
        } else {
            write!(f, "{what} (HRESULT 0x{:08X})", self.hresult)
        }
    }
}

impl std::error::Error for Error {}

/// `Result` with this crate's [`Error`].
pub type Result<T> = std::result::Result<T, Error>;

/// Turns a status returned by the native layer into a `Result`.
pub(crate) fn check(status: ffi::FgStatus) -> Result<()> {
    let kind = match status {
        ffi::FG_OK => return Ok(()),
        ffi::FG_ERR_INVALID_ARG => ErrorKind::InvalidArgument,
        ffi::FG_ERR_OUT_OF_MEMORY => ErrorKind::OutOfMemory,
        ffi::FG_ERR_COM => ErrorKind::Com,
        ffi::FG_ERR_DWRITE => ErrorKind::DirectWrite,
        ffi::FG_ERR_D2D => ErrorKind::Direct2D,
        ffi::FG_ERR_WIC => ErrorKind::Imaging,
        ffi::FG_ERR_UNSUPPORTED_IMAGE => ErrorKind::UnsupportedImage,
        ffi::FG_ERR_BAD_IMAGE => ErrorKind::BadImage,
        ffi::FG_ERR_TOO_LARGE => ErrorKind::TooLarge,
        ffi::FG_ERR_IO => ErrorKind::Io,
        ffi::FG_ERR_GDI => ErrorKind::Gdi,
        ffi::FG_ERR_CLIP_STACK => ErrorKind::ClipStack,
        ffi::FG_ERR_BAD_FONT => ErrorKind::BadFont,
        // That leaves FG_ERR_INTERNAL, and FG_ERR_BUSY and FG_ERR_WRONG_THREAD,
        // which cannot happen through this wrapper: its types are not `Send`
        // and each keeps its context alive.
        _ => ErrorKind::Internal,
    };
    Err(Error {
        kind,
        hresult: ffi::fg_last_hresult(),
    })
}
