//! Error types shared across `feather-media`.

use std::fmt;

#[cfg(windows)]
use crate::ffi;

/// Categorized cause of a failed media operation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ErrorKind {
    /// An argument was invalid (empty input, NaN seek target, embedded NUL, or
    /// URL passed to [`crate::MediaDecoder::open_file`]).
    InvalidArgument,
    /// Memory allocation failed in Rust or Windows.
    OutOfMemory,
    /// COM initialization failed on this thread.
    Com,
    /// A Windows Media Foundation call failed.
    MediaFoundation,
    /// No installed Windows Media Foundation handler/codec recognizes the
    /// container or stream format.
    UnsupportedFormat,
    /// The media container or stream payload is corrupt or truncated.
    BadMedia,
    /// Input length, video dimensions (`> 4096x4096`), audio channel/sample
    /// rate, or decoded buffer exceeded safety bounds.
    TooLarge,
    /// Decoding a video frame or audio packet failed.
    DecodeFailed,
    /// The underlying media stream does not support seeking.
    NotSeekable,
    /// A local file could not be opened or read.
    Io,
    /// A decoder or audio output handle was accessed from a thread other than
    /// the one that created it.
    WrongThread,
    /// No audio output device is available, the audio endpoint was invalidated,
    /// the Windows Audio service is stopped, or audio device access was denied
    /// (for example inside an AppContainer sandbox or headless host).
    AudioUnavailable,
    /// An unexpected internal error occurred in the native layer.
    Internal,
}

/// A failed media call: the categorized [`ErrorKind`] and optional Windows
/// `HRESULT`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Error {
    kind: ErrorKind,
    hresult: i32,
}

impl Error {
    pub(crate) const fn new(kind: ErrorKind) -> Self {
        Self { kind, hresult: 0 }
    }

    pub(crate) fn from_io(err: &std::io::Error) -> Self {
        #[cfg(windows)]
        let hresult = match err.raw_os_error() {
            Some(code @ 1..=0xFFFF) => (0x8007_0000u32 | code as u32) as i32,
            _ => 0,
        };
        #[cfg(not(windows))]
        let hresult = {
            let _ = err;
            0
        };
        Self {
            kind: ErrorKind::Io,
            hresult,
        }
    }

    /// Categorized cause of the failure.
    pub const fn kind(&self) -> ErrorKind {
        self.kind
    }

    /// Underlying Windows `HRESULT`, or `0` if rejected before calling WMF.
    pub const fn hresult(&self) -> i32 {
        self.hresult
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let msg = match self.kind {
            ErrorKind::InvalidArgument => "invalid media argument",
            ErrorKind::OutOfMemory => "out of memory",
            ErrorKind::Com => "COM initialization failed",
            ErrorKind::MediaFoundation => "Windows Media Foundation call failed",
            ErrorKind::UnsupportedFormat => "unsupported media container or codec",
            ErrorKind::BadMedia => "corrupt or truncated media data",
            ErrorKind::TooLarge => "media input or frame exceeds safety limits",
            ErrorKind::DecodeFailed => "media decoding failed",
            ErrorKind::NotSeekable => "media stream is not seekable",
            ErrorKind::Io => "media file I/O failed",
            ErrorKind::WrongThread => "media handle accessed from wrong thread",
            ErrorKind::AudioUnavailable => "audio output device is unavailable",
            ErrorKind::Internal => "internal native media error",
        };
        if self.hresult == 0 {
            f.write_str(msg)
        } else {
            write!(f, "{msg} (HRESULT 0x{:08X})", self.hresult)
        }
    }
}

impl std::error::Error for Error {}

/// Result type for `feather-media`.
pub type Result<T> = std::result::Result<T, Error>;

/// Maps a native status code (other than `FM_OK` / `FM_EOF`) into an [`Error`].
#[cfg(windows)]
pub(crate) fn status_to_error(status: ffi::FmStatus) -> Error {
    let kind = match status {
        ffi::FM_ERR_INVALID_ARG => ErrorKind::InvalidArgument,
        ffi::FM_ERR_OUT_OF_MEMORY => ErrorKind::OutOfMemory,
        ffi::FM_ERR_COM => ErrorKind::Com,
        ffi::FM_ERR_MF => ErrorKind::MediaFoundation,
        ffi::FM_ERR_UNSUPPORTED_FORMAT => ErrorKind::UnsupportedFormat,
        ffi::FM_ERR_BAD_MEDIA => ErrorKind::BadMedia,
        ffi::FM_ERR_TOO_LARGE => ErrorKind::TooLarge,
        ffi::FM_ERR_DECODE => ErrorKind::DecodeFailed,
        ffi::FM_ERR_NOT_SEEKABLE => ErrorKind::NotSeekable,
        ffi::FM_ERR_IO => ErrorKind::Io,
        ffi::FM_ERR_WRONG_THREAD => ErrorKind::WrongThread,
        ffi::FM_ERR_AUDIO_UNAVAILABLE => ErrorKind::AudioUnavailable,
        _ => ErrorKind::Internal,
    };
    Error {
        kind,
        hresult: ffi::fm_last_hresult(),
    }
}

#[cfg(windows)]
pub(crate) fn check(status: ffi::FmStatus) -> Result<()> {
    if status == ffi::FM_OK {
        Ok(())
    } else {
        Err(status_to_error(status))
    }
}
